//! Views own distinct control channels. Only the first materializes the
//! terminal backend. A binding is a request, never authorization to attach:
//! every attachment and reattachment still passes the Host's identity checks.
use super::*;
use polar_station_protocol::{PaneContentBindingV1, PaneContentCommandV1 as Command};
use std::collections::BTreeMap;

type Channel = DesktopTerminalChannel;

#[derive(Default)]
pub(super) struct Views {
    entries: BTreeMap<Channel, View>,
}

struct View {
    owner: Channel,
    binding: PaneContentBindingV1,
    token: u64,
    retired: bool,
}

pub struct TerminalView {
    direct: Arc<DirectContentPorts>,
    channel: Channel,
    token: u64,
}

impl TerminalView {
    #[must_use]
    pub fn token(&self) -> u64 {
        self.token
    }
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        let mut views = self.direct.views.lock().unwrap_or_else(|e| e.into_inner());
        if views
            .entries
            .get(&self.channel)
            .is_some_and(|v| v.token == self.token)
        {
            views.entries.remove(&self.channel);
        }
    }
}

impl DesktopClient {
    /// Called synchronously on the application's Surface thread. No IPC.
    pub fn attach_terminal_view(&self, config: DesktopTerminalConfig) -> Result<TerminalView> {
        let backend = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        anyhow::ensure!(
            !backend.switching && !backend.transitioning,
            "Host is changing"
        );
        let channel = config.channel.context("missing terminal view channel")?;
        config.binding.validate()?;
        let token = self
            .direct
            .views
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acquire(channel.clone(), config.binding)?;
        Ok(TerminalView {
            direct: self.direct.clone(),
            channel,
            token,
        })
    }
}

impl Views {
    fn acquire(&mut self, channel: Channel, binding: PaneContentBindingV1) -> Result<u64> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        anyhow::ensure!(
            !self.entries.contains_key(&channel),
            "duplicate view channel"
        );
        let (owner, token) = self
            .entries
            .values()
            .find(|v| !v.retired && v.binding == binding)
            .map_or_else(
                || (channel.clone(), NEXT.fetch_add(1, Ordering::Relaxed)),
                |v| (v.owner.clone(), v.token),
            );
        self.entries.insert(
            channel,
            View {
                owner,
                binding,
                token,
                retired: false,
            },
        );
        Ok(token)
    }

    pub(super) fn owner(&self, key: &Channel) -> Channel {
        self.entries
            .get(key)
            .map_or_else(|| key.clone(), |v| v.owner.clone())
    }

    /// Retiring a placement must not retire the live Consumer. Serialize
    /// the last-user decision before any async wait on the terminal port.
    pub(super) fn route(&mut self, key: &Channel, command: &Command) -> Result<Option<Channel>> {
        let Some(view) = self.entries.get(key) else {
            // A native Surface may be freed before its queued Retire runs.
            // Never let the old placement tear down a surviving view's port.
            if self.entries.values().any(|v| !v.retired && v.owner == *key) {
                anyhow::ensure!(matches!(command, Command::Retire), "released terminal view");
                return Ok(None);
            }
            return Ok(Some(key.clone()));
        };
        let token = view.token;
        let owner = view.owner.clone();
        let shared = self
            .entries
            .iter()
            .any(|(k, v)| k != key && !v.retired && v.token == token);
        anyhow::ensure!(
            !view.retired || matches!(command, Command::Retire),
            "retired terminal view"
        );
        let view = self.entries.get_mut(key).expect("view checked under lock");
        match command {
            Command::Retire => {
                view.retired = true;
                if shared {
                    return Ok(None);
                }
            }
            Command::Reconnect { binding } | Command::Bind { binding } => {
                anyhow::ensure!(!shared, "cannot rebind a shared terminal");
                view.binding = binding.clone();
            }
            Command::Detach => anyhow::ensure!(!shared, "cannot detach a shared terminal"),
            _ => {}
        }
        Ok(Some(owner))
    }
}


