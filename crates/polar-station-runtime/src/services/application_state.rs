use polar_station_protocol::{ApplicationStateApiV1, LocalHostFrame};
use std::collections::BTreeMap;
use tokio::sync::watch::{self, error::RecvError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigurationKind {
    #[cfg(feature = "codex-control")]
    Codex,
    Connectors,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeliveryChannel {
    Telegram,
    Imessage,
    Connector,
}

// A projection is an invalidation, never a queue of work. Keep the last dirty
// revision of every API, even if a different API changes thousands of times.
#[derive(Debug, Default)]
struct Projections {
    revision: u64,
    latest: BTreeMap<ApplicationStateApiV1, u64>,
}

pub struct ProjectionReceiver {
    updates: watch::Receiver<Projections>,
    seen: BTreeMap<ApplicationStateApiV1, u64>,
}

impl ProjectionReceiver {
    fn next_pending(&mut self) -> Option<LocalHostFrame> {
        let updates = self.updates.borrow_and_update();
        let (&api, &state_revision) = updates
            .latest
            .iter()
            .filter(|(api, revision)| self.seen.get(*api) != Some(*revision))
            .min_by_key(|(_, revision)| **revision)?;
        self.seen.insert(api, state_revision);
        Some(LocalHostFrame::ApplicationStateChanged {
            api,
            state_revision,
        })
    }

    pub async fn recv(&mut self) -> Result<LocalHostFrame, RecvError> {
        loop {
            if let Some(frame) = self.next_pending() {
                return Ok(frame);
            }
            self.updates.changed().await?;
        }
    }

    
}

#[cfg(feature = "codex-control")]
pub struct RecoveryAfterMutation<'a>(&'a ApplicationStatePublisher);
#[cfg(feature = "codex-control")]
impl Drop for RecoveryAfterMutation<'_> {
    fn drop(&mut self) {
        self.0.recovery();
    }
}

#[derive(Clone, Debug)]
pub struct ApplicationStatePublisher {
    projections: watch::Sender<Projections>,
    #[cfg(feature = "codex-control")]
    signals: std::sync::Arc<Signals>,
}

impl ApplicationStatePublisher {
    pub fn new() -> Self {
        Self {
            projections: watch::channel(Projections::default()).0,
            #[cfg(feature = "codex-control")]
            signals: Default::default(),
        }
    }

    pub fn subscribe(&self) -> ProjectionReceiver {
        let mut updates = self.projections.subscribe();
        let seen = updates.borrow_and_update().latest.clone();
        ProjectionReceiver { updates, seen }
    }

    pub fn revision(&self) -> u64 {
        self.projections.borrow().revision
    }

    pub fn publish(&self, api: ApplicationStateApiV1) -> u64 {
        let mut revision = 0;
        self.projections.send_modify(|state| {
            state.revision += 1;
            revision = state.revision;
            state.latest.insert(api, revision);
        });
        #[cfg(feature = "codex-control")]
        if api == ApplicationStateApiV1::CodexV1 {
            self.signals.codex_status.send_replace(());
        }
        revision
    }

    pub fn configuration(&self, kind: ConfigurationKind, revision: u64) {
        #[cfg(feature = "codex-control")]
        {
            let sender = match kind {
                ConfigurationKind::Codex => &self.signals.codex,
                ConfigurationKind::Connectors => &self.signals.connectors,
            };
            sender.send_if_modified(|current| {
                if current.is_some_and(|value| value >= revision) {
                    return false;
                }
                *current = Some(revision);
                true
            });
        }
        #[cfg(not(feature = "codex-control"))]
        let _ = (kind, revision);
    }

    pub fn work(&self, channel: DeliveryChannel) {
        #[cfg(feature = "codex-control")]
        self.signals.channel(channel).send_replace(());
        #[cfg(not(feature = "codex-control"))]
        let _ = channel;
    }
}

impl Default for ApplicationStatePublisher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "codex-control")]
#[derive(Debug)]
struct Signals {
    codex: watch::Sender<Option<u64>>,
    connectors: watch::Sender<Option<u64>>,
    telegram: watch::Sender<()>,
    imessage: watch::Sender<()>,
    connector: watch::Sender<()>,
    recovery: watch::Sender<()>,
    codex_status: watch::Sender<()>,
}

#[cfg(feature = "codex-control")]
impl Default for Signals {
    fn default() -> Self {
        Self {
            codex: watch::channel(None).0,
            connectors: watch::channel(None).0,
            telegram: watch::channel(()).0,
            imessage: watch::channel(()).0,
            connector: watch::channel(()).0,
            recovery: watch::channel(()).0,
            codex_status: watch::channel(()).0,
        }
    }
}

#[cfg(feature = "codex-control")]
impl Signals {
    fn channel(&self, channel: DeliveryChannel) -> &watch::Sender<()> {
        match channel {
            DeliveryChannel::Telegram => &self.telegram,
            DeliveryChannel::Imessage => &self.imessage,
            DeliveryChannel::Connector => &self.connector,
        }
    }
}

// A subscriber watches only its own durable work and the configuration that
// drives it. Each signal remains dirty until observed, including during I/O.
#[cfg(feature = "codex-control")]
pub(super) struct ObserverReceiver {
    configuration: ConfigurationReceiver,
    recovery: watch::Receiver<()>,
}

#[cfg(feature = "codex-control")]
pub(super) struct WorkReceiver {
    pub(super) configuration: ConfigurationReceiver,
    work: watch::Receiver<()>,
}

#[cfg(feature = "codex-control")]
pub(super) struct ConfigurationReceiver {
    codex: watch::Receiver<Option<u64>>,
    connectors: watch::Receiver<Option<u64>>,
}

#[cfg(feature = "codex-control")]
impl ApplicationStatePublisher {
    pub(super) fn subscribe_codex_status(&self) -> watch::Receiver<()> {
        self.signals.codex_status.subscribe()
    }

    pub(super) fn subscribe_configuration(&self) -> ConfigurationReceiver {
        ConfigurationReceiver {
            codex: self.signals.codex.subscribe(),
            connectors: self.signals.connectors.subscribe(),
        }
    }

    pub(super) fn subscribe_work(&self, channel: DeliveryChannel) -> WorkReceiver {
        WorkReceiver {
            configuration: self.subscribe_configuration(),
            work: self.signals.channel(channel).subscribe(),
        }
    }

    pub(super) fn subscribe_observer(&self) -> ObserverReceiver {
        ObserverReceiver {
            configuration: self.subscribe_configuration(),
            recovery: self.signals.recovery.subscribe(),
        }
    }

    pub fn recovery_after_mutation(&self) -> RecoveryAfterMutation<'_> {
        RecoveryAfterMutation(self)
    }
    pub fn recovery(&self) {
        self.signals.recovery.send_replace(());
    }
}

#[cfg(feature = "codex-control")]
#[derive(Debug)]
pub(super) enum HostChange {
    Configuration {
        kind: ConfigurationKind,
        revision: u64,
    },
    Recovery,
}

#[cfg(feature = "codex-control")]
impl ConfigurationReceiver {
    pub(super) async fn changed(&mut self) -> Result<(ConfigurationKind, u64), RecvError> {
        tokio::select! {
            result = self.codex.changed() => {
                result?;
                Ok((ConfigurationKind::Codex, self.codex.borrow_and_update().expect("published revision")))
            }
            result = self.connectors.changed() => {
                result?;
                Ok((ConfigurationKind::Connectors, self.connectors.borrow_and_update().expect("published revision")))
            }
        }
    }
}

#[cfg(feature = "codex-control")]
pub(super) async fn wait_observer_change(
    receiver: &mut ObserverReceiver,
) -> Result<HostChange, RecvError> {
    tokio::select! {
        result = receiver.configuration.changed() => {
            let (kind, revision) = result?;
            Ok(HostChange::Configuration { kind, revision })
        }
        result = receiver.recovery.changed() => {
            result?;
            Ok(HostChange::Recovery)
        }
    }
}

#[cfg(feature = "codex-control")]
pub(super) async fn wait_for_work(receiver: &mut WorkReceiver) -> Result<(), RecvError> {
    tokio::select! {
        result = receiver.configuration.changed() => result.map(|_| ()),
        result = receiver.work.changed() => result,
    }
}




