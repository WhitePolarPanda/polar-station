//! Per-lease recovery. A pool has one event source, independent deadlines
//! for browse and detail, and no polling worker while idle.
use super::*;
use polar_connect_recovery::{Action, Failure, Policy, Recovery};
use polar_system_events::{Event, Publisher, SystemEvents};
use tokio::time::Instant;

#[derive(Clone)]
pub(super) struct Environment(Publisher, SystemEvents);
impl Default for Environment {
    fn default() -> Self {
        let (publisher, events) = SystemEvents::channel();
        Self(publisher, events)
    }
}

impl ConnectionPool {
    pub fn network_changed(&self, available: bool) {
        #[cfg(feature = "tunnel-io")]
        if let Some(binding) = &self.managed { binding.invalidate(); }
        self.environment.0.publish(Event::Path { available });
    }
    pub fn foreground_changed(&self, active: bool) {
        self.environment.0.publish(if active {
            Event::Resumed
        } else {
            Event::Suspended
        });
    }
}

pub(super) struct Reconnect {
    policy: Mutex<Recovery>,
    waiter: watch::Sender<Option<usize>>,
}
impl Reconnect {
    pub(super) fn new(role: Option<Role>) -> Self {
        Self {
            policy: Mutex::new(Recovery::new(if role == Some(Role::Browse) {
                Policy::MobileBrowse
            } else {
                Policy::Mobile
            })),
            waiter: watch::channel(None).0,
        }
    }
}

impl Client {
    pub fn recovered(&self) {
        self.reconnect.policy.lock().expect("recovery").progress();
        self.reconnect.waiter.send_replace(None);
    }

    pub fn cancel_recovery(&self, token: usize) {
        self.reconnect.waiter.send_if_modified(|owner| {
            if *owner != Some(token) {
                return false;
            }
            *owner = None;
            true
        });
    }

    pub(super) fn retry_delay(&self) -> std::time::Duration {
        use rand_core::RngCore;
        let mut policy = self.reconnect.policy.lock().expect("recovery");
        let now = Instant::now().into_std();
        policy.failed(Failure::Transient, now);
        let Action::RetryAt(deadline) = policy.action(now) else {
            return std::time::Duration::ZERO;
        };
        let ms = (deadline - now).as_millis() as u64;
        let jitter = u64::from(rand_core::OsRng.next_u32()) % (ms / 4 + 1);
        std::time::Duration::from_millis(ms - jitter)
    }

    // Register synchronously so cancellation cannot overtake a queued task.
    pub fn wait_recovery(
        self: &Arc<Self>,
        token: usize,
    ) -> impl std::future::Future<Output = bool> + Send + 'static {
        let client = self.clone();
        let mut network = self.environment.1.subscribe();
        let initial = network.borrow_and_update().clone();
        let mut cancel = self.cancel.subscribe();
        let mut owner = self.reconnect.waiter.subscribe();
        self.reconnect.waiter.send_replace(Some(token));
        let current = *owner.borrow_and_update() == Some(token);
        let deadline = Instant::now() + self.retry_delay();
        async move {
            if !current || client.closed.load(Ordering::Acquire) {
                return false;
            }
            let mut state = initial.clone();
            loop {
                if state.suspended {
                    return false;
                }
                let changed = initial.path_revision != state.path_revision;
                tokio::select! {
                    biased;
                    _ = cancel.changed() => return false,
                    _ = owner.changed() => return false,
                    event = network.changed() => {
                        if event.is_err() {return false;}
                        state = network.borrow_and_update().clone();
                    }
                    _ = std::future::ready(()), if !state.offline && changed => break,
                    _ = tokio::time::sleep_until(deadline), if !state.offline => break,
                }
            }
            client.cancel_recovery(token);
            !client.closed.load(Ordering::Acquire)
        }
    }

    pub(super) fn environment(&self) -> &SystemEvents {
        &self.environment.1
    }
}


