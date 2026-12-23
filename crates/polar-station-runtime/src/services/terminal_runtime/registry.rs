use polar_station_protocol::{PaneContentBindingV1, TerminalBindingIdentityV1};

use std::{
    collections::HashMap,
    fmt,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};
use tokio::sync::{oneshot, watch, Mutex};

#[derive(Clone, Default)]
pub struct TerminalConsumerRegistry {
    active: Arc<Mutex<HashMap<String, ActiveTerminalConsumer>>>,
    selections: Arc<Mutex<HashMap<String, (u64, String)>>>,
    pub lifetimes: super::TerminalLifetimes,
}

struct ActiveTerminalConsumer {
    generation: u64,
    binding: Option<PaneContentBindingV1>,
    native_channel_id: Option<String>,
    confirmed_binding: Option<(u64, TerminalBindingIdentityV1)>,
    status_client: std::sync::Weak<polar_tmux_core::TmuxStatusClient>,
    revoke: oneshot::Sender<()>,
    selected: watch::Sender<bool>,
    control_epoch: Arc<AtomicU64>,
    current: Arc<AtomicBool>,
    native_instance: Option<String>,
    native_sequence: u64,
}

#[derive(Debug)]
pub struct TerminalConsumerRegistration {
    revoked: oneshot::Receiver<()>,
    pub(super) selected: watch::Receiver<bool>,
    pub(super) current: Arc<AtomicBool>,
}

impl TerminalConsumerRegistration {
    pub async fn revoked(&mut self) -> bool {
        (&mut self.revoked).await.is_ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalConsumerRegistrationError {
    StaleGeneration,
}

impl fmt::Display for TerminalConsumerRegistrationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleGeneration => formatter
                .write_str("terminal Consumer generation is not newer than the active connection"),
        }
    }
}

impl std::error::Error for TerminalConsumerRegistrationError {}

impl TerminalConsumerRegistry {
    pub(super) async fn is_selected(&self,id:&str)->bool {
        self.active.lock().await.get(id).is_some_and(|item| *item.selected.borrow())
    }

    pub async fn register(
        &self,
        consumer_id: &str,
        generation: u64,
        binding: Option<PaneContentBindingV1>,
    ) -> std::result::Result<TerminalConsumerRegistration, TerminalConsumerRegistrationError> {
        self.register_channel(consumer_id, generation, binding, None).await
    }

    pub(super) async fn register_channel(
        &self,
        consumer_id: &str,
        generation: u64,
        binding: Option<PaneContentBindingV1>,
        native_channel_id: Option<String>,
    ) -> std::result::Result<TerminalConsumerRegistration, TerminalConsumerRegistrationError> {
        let mut active = self.active.lock().await;
        if active
            .get(consumer_id)
            .is_some_and(|entry| entry.generation >= generation)
        {
            return Err(TerminalConsumerRegistrationError::StaleGeneration);
        }
        let (native_instance, native_sequence) = if let Some(previous) = active.remove(consumer_id)
        {
            previous.current.store(false, Ordering::Release);
            previous.control_epoch.fetch_add(1, Ordering::AcqRel);
            let _ = previous.revoke.send(());
            (previous.native_instance, previous.native_sequence)
        } else {
            (None, 0)
        };
        let (revoke, revoked) = oneshot::channel();
        let (selected, selection) = watch::channel(false);
        let current = Arc::new(AtomicBool::new(true));
        active.insert(
            consumer_id.to_owned(),
            ActiveTerminalConsumer {
                generation,
                binding,
                native_channel_id,
                confirmed_binding: None,
                status_client: Default::default(),
                revoke,
                selected,
                control_epoch: Arc::new(AtomicU64::new(1)),
                current: current.clone(),
                native_instance,
                native_sequence,
            },
        );
        Ok(TerminalConsumerRegistration {
            revoked,
            selected: selection,
            current,
        })
    }

    /// Validate native decisions across separate Pane bridges. This registry
    /// never chooses a Pane, stores layouts, or arbitrates external clients.
    pub(super) async fn select(
        &self,
        instance: &str,
        sequence: u64,
        consumer: &str,
        generation: u64,
        focused: bool,
    ) -> Option<polar_tmux_core::TmuxControlEpoch> {
        let mut active = self.active.lock().await;
        let current = active
            .get(consumer)
            .filter(|entry| entry.generation == generation)?;
        // Intent order belongs to each Consumer; selection order spans Panes.
        // A later old-Pane blur may arrive before the new-Pane selection.
        if current.native_instance.as_deref() == Some(instance)
            && current.native_sequence > sequence
        {
            return None;
        }
        let new_intent = current.native_instance.as_deref() != Some(instance)
            || current.native_sequence != sequence;
        let selected = current.selected.clone();
        let epoch = current.control_epoch.clone();
        let mut selections = self.selections.lock().await;
        let previous = selections.get(instance);
        if focused
            && previous.is_some_and(|(old, owner)| {
                *old > sequence || (*old == sequence && owner != consumer)
            })
        {
            return None;
        }
        if let Some((_, old)) = previous.filter(|_| focused) {
            if old != consumer {
                if let Some(entry) = active.get(old) {
                    entry.control_epoch.fetch_add(1, Ordering::AcqRel);
                    entry.selected.send_if_modified(|value| {
                        let changed = *value;
                        *value = false;
                        changed
                    });
                }
            }
        }
        if new_intent {
            epoch.fetch_add(1, Ordering::AcqRel);
        }
        selected.send_if_modified(|value| {
            let changed = *value != focused;
            *value = focused;
            changed
        });
        let entry = active.get_mut(consumer)?;
        if entry.native_instance.as_deref() != Some(instance) {
            entry.native_instance = Some(instance.into());
        }
        entry.native_sequence = sequence;
        if focused {
            selections.insert(instance.into(), (sequence, consumer.into()));
        }
        // A passive viewport update does not own selection, but must reach
        // its own PTY even after a sibling has become the foreground pane.
        Some(polar_tmux_core::TmuxControlEpoch {
            expected: epoch.load(Ordering::Acquire),
            current: epoch,
        })
    }

    pub async fn update_binding(
        &self,
        consumer_id: &str,
        generation: u64,
        binding: Option<PaneContentBindingV1>,
    ) {
        if let Some(active) = self.active.lock().await.get_mut(consumer_id) {
            if active.generation == generation {
                active.binding = binding;
                active.confirmed_binding = None;
                active.status_client = Default::default();
            }
        }
    }

    pub(crate) async fn register_status_client(
        &self,
        consumer: &str,
        generation: u64,
        binding: &PaneContentBindingV1,
        client: &Arc<polar_tmux_core::TmuxStatusClient>,
    ) -> bool {
        let mut active = self.active.lock().await;
        let Some(entry) = active.get_mut(consumer).filter(|entry|
            entry.generation == generation && entry.binding.as_ref() == Some(binding)
        ) else { return false };
        entry.status_client = Arc::downgrade(client);
        true
    }

    pub(crate) async fn status_clients(
        &self,
        target: &str,
        session: &polar_tmux_core::TmuxSessionBinding,
    ) -> Vec<Arc<polar_tmux_core::TmuxStatusClient>> {
        self.active.lock().await.values()
            .filter(|entry| entry.binding.as_ref().is_some_and(|b| b.execution_target.as_str() == target))
            .filter_map(|entry| entry.status_client.upgrade())
            .filter(|client| client.session() == session)
            .collect()
    }

    pub(super) async fn confirm_binding(
        &self,
        consumer_id: &str,
        generation: u64,
        content_revision: u64,
        identity: TerminalBindingIdentityV1,
    ) {
        let mut consumers = self.active.lock().await;
        if let Some(active) = consumers.get_mut(consumer_id).filter(|entry| {
            entry.generation == generation && entry.native_channel_id.is_some()
        }) {
            active.confirmed_binding = Some((content_revision, identity));
        }
    }

    pub async fn attached_session(
        &self,
        channel_id: &str,
        content_revision: u64,
        binding: &PaneContentBindingV1,
    ) -> Option<TerminalBindingIdentityV1> {
        let active = self.active.lock().await;
        let mut matches = active.values().filter(|entry| {
            entry.native_channel_id.as_deref() == Some(channel_id)
        });
        let entry = matches.next()?;
        if matches.next().is_some() || entry.binding.as_ref() != Some(binding) { return None; }
        let (revision, observed) = entry.confirmed_binding.as_ref()?;
        (*revision == content_revision).then(|| observed.clone())
    }

    pub(super) async fn retain_attachment(
        &self,
        consumer_id: &str,
        generation: u64,
        content_revision: u64,
    ) {
        let mut consumers = self.active.lock().await;
        if let Some((revision, _)) = consumers.get_mut(consumer_id)
            .filter(|entry| entry.generation == generation)
            .and_then(|entry| entry.confirmed_binding.as_mut())
        {
            *revision = content_revision;
        }
    }

    pub(super) async fn references_on(&self, target: &str) -> Vec<String> {
        self.active.lock().await.values().filter_map(|entry| {
            let binding = entry.binding.as_ref()?;
            (binding.execution_target.as_str() == target && binding.source.is_none())
                .then(|| binding.tmux_session_id.clone())
        }).collect()
    }

    

    pub async fn unregister(&self, consumer_id: &str, generation: u64) {
        let mut active = self.active.lock().await;
        if active
            .get(consumer_id)
            .is_some_and(|entry| entry.generation == generation)
        {
            let removed = active.remove(consumer_id).expect("current consumer exists");
            removed.current.store(false, Ordering::Release);
            removed.control_epoch.fetch_add(1, Ordering::AcqRel);
            if let Some(instance) = removed.native_instance {
                if !active
                    .values()
                    .any(|entry| entry.native_instance.as_ref() == Some(&instance))
                {
                    self.selections.lock().await.remove(&instance);
                }
            }
        }
    }

    
}


