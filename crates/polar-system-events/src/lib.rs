//! Shared, level-triggered environmental observations. Events never authorize access.
#[cfg(any(target_os = "macos", test))]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod monitor;
pub mod network;
use network::LocalNetworkSnapshot;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::fd::{FromRawFd, OwnedFd};
use std::{io, sync::Arc};
use tokio::sync::watch;

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub path_revision: u64,
    pub access_revision: u64,
    pub offline: bool,
    pub suspended: bool,
    network: Option<Arc<LocalNetworkSnapshot>>,
}

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Path { available: bool },
    Suspended,
    Resumed,
    AccessAvailable,
}

#[derive(Clone, Debug)]
pub struct Publisher(watch::Sender<Snapshot>);

impl Publisher {
    pub fn publish(&self, event: Event) {
        self.0.send_modify(|state| match event {
            Event::AccessAvailable => state.access_revision = state.access_revision.wrapping_add(1),
            Event::Path { available } => {
                state.offline = !available;
                state.path_revision = state.path_revision.wrapping_add(1);
            }
            Event::Suspended => state.suspended = true,
            Event::Resumed => {
                state.suspended = false;
                state.path_revision = state.path_revision.wrapping_add(1);
                state.access_revision = state.access_revision.wrapping_add(1);
            }
        });
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn refresh(&self) {
        self.refresh_path(false);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn refresh_path(&self, only_if_changed: bool) {
        let network = network::system_local_network_snapshot().ok().map(Arc::new);
        self.0.send_if_modified(|state| {
            if only_if_changed && state.network == network {
                return false;
            }
            state.path_revision = state.path_revision.wrapping_add(1);
            // No IPv4 address alone does not exclude IPv6, a VPN or a proxy.
            state.offline = network.as_ref().is_some_and(|n| !n.has_path);
            state.network = network;
            true
        });
    }
}

#[derive(Clone, Debug)]
pub struct SystemEvents(Arc<watch::Receiver<Snapshot>>);
impl SystemEvents {
    pub fn channel() -> (Publisher, Self) {
        let (tx, rx) = watch::channel(Snapshot::default());
        (Publisher(tx), Self(Arc::new(rx)))
    }
    pub fn subscribe(&self) -> watch::Receiver<Snapshot> {
        self.0.as_ref().clone()
    }
    pub fn snapshot(&self) -> Snapshot {
        self.0.borrow().clone()
    }
    pub fn network_snapshot(&self) -> io::Result<LocalNetworkSnapshot> {
        self.0
            .borrow()
            .network
            .as_deref()
            .cloned()
            .map_or_else(network::system_local_network_snapshot, Ok)
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn system() -> Self {
        use std::sync::{Mutex, Weak};
        static CURRENT: Mutex<Weak<watch::Receiver<Snapshot>>> = Mutex::new(Weak::new());
        let mut current = CURRENT.lock().expect("system event source");
        if let Some(existing) = current.upgrade() {
            return Self(existing);
        }
        let (tx, events) = Self::channel();
        *current = Arc::downgrade(&events.0);
        tx.refresh();
        std::thread::Builder::new()
            .name("polar-events".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("system event runtime");
                runtime.block_on(monitor::run(tx));
            })
            .expect("start platform event monitor");
        events
    }
}


