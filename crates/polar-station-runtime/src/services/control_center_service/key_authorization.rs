//! One trusted desktop startup and one pending decision per SSH identity.
//! A grant unlocks the signer. The route still has to prove its own host key.
use super::*;
use polar_ssh::{AgentSource, DeviceKey, SshConnectionStatus};
use std::sync::{OnceLock, Weak};
use tokio::sync::OnceCell;

type Decision = Result<(), ControlCenterErrorV1>;
type Attempt = OnceCell<Decision>;

#[derive(Default)]
pub(super) struct KeyAuthorization {
    started: OnceLock<()>,
    pending: StdMutex<HashMap<polar_ssh::DeviceKeyId, Weak<Attempt>>>,
}

impl KeyAuthorization {
    fn attempt(&self, key: &DeviceKey) -> Arc<Attempt> {
        let mut map = self.pending.lock().expect("pending SSH key prompts");
        map.retain(|_, attempt| attempt.strong_count() > 0);
        let id = key.key_id();
        if let Some(attempt) = map.get(&id).and_then(Weak::upgrade) {
            return attempt;
        }
        let attempt = Arc::new(OnceCell::new());
        map.insert(id, Arc::downgrade(&attempt));
        attempt
    }

    pub(super) fn start(
        self: &Arc<Self>,
        targets: &TargetRegistry,
        ssh: &SshConnectionManager,
        events: &ApplicationStatePublisher,
    ) {
        if self.started.set(()).is_err() {
            return;
        }
        let keys = startup_keys(targets, ssh);
        if keys.is_empty() {
            return;
        }
        let (owner, targets, ssh, events) =
            (self.clone(), targets.clone(), ssh.clone(), events.clone());
        // Only the foreground notification is acknowledged on the control socket.
        // Slow device interactions must not hold up other desktop operations.
        tokio::spawn(async move {
            for key in keys {
                // Refresh only this key's bindings after waiting for earlier devices.
                let saved = bindings(&targets, &key);
                if !saved.iter().any(|host| needs_connection(host, &ssh))
                    || !ssh.waiting_for_key(&key)
                {
                    continue;
                }
                if let Err(error) = owner.unlock(&targets, &ssh, key, saved).await {
                    tracing::info!(code = %error.code, "SSH key still needs manual attention");
                }
                events.publish(ApplicationStateApiV1::ControlCenterV1);
            }
        });
    }

    pub(super) async fn release(
        &self,
        targets: &TargetRegistry,
        ssh: &SshConnectionManager,
        identity: DeviceKey,
    ) -> Decision {
        let saved = bindings(targets, &identity);
        if saved.is_empty() {
            return Err(control_error(
                "ssh_key_changed",
                "No configured host uses this key. Refresh Hosts.",
            ));
        }
        self.unlock(targets, ssh, identity, saved).await
    }

    async fn unlock(
        &self,
        targets: &TargetRegistry,
        ssh: &SshConnectionManager,
        identity: DeviceKey,
        saved: Vec<WorkspaceSshTarget>,
    ) -> Decision {
        let attempt = self.attempt(&identity);
        attempt
            .get_or_init(|| unlock_and_resume(targets, ssh, identity, saved))
            .await
            .clone()
    }
}

fn startup_keys(targets: &TargetRegistry, ssh: &SshConnectionManager) -> Vec<DeviceKey> {
    let candidates = targets
        .ssh_targets()
        .into_iter()
        .filter(|host| needs_connection(host, ssh))
        .filter_map(|host| host.identity);
    unique_prompts(candidates, |key| ssh.waiting_for_key(key))
}

fn needs_connection(host: &WorkspaceSshTarget, ssh: &SshConnectionManager) -> bool {
    host.auto_connect
        && ssh
            .current_status_change(&host.target_id)
            .is_none_or(|s| s.status != SshConnectionStatus::Connected)
}

fn unique_prompts(
    keys: impl Iterator<Item = DeviceKey>,
    waiting: impl Fn(&DeviceKey) -> bool,
) -> Vec<DeviceKey> {
    let mut seen = std::collections::HashSet::new();
    keys.filter(|key| key.prompts_at_startup() && seen.insert(key.key_id()) && waiting(key))
        .collect()
}

fn bindings(targets: &TargetRegistry, identity: &DeviceKey) -> Vec<WorkspaceSshTarget> {
    if identity.source == AgentSource::Piv {
        return targets.requested_hosts_for_key(identity);
    }
    targets
        .ssh_targets()
        .into_iter()
        .filter(|host| host.identity.as_ref() == Some(identity))
        .collect()
}

async fn unlock_and_resume(
    targets: &TargetRegistry,
    ssh: &SshConnectionManager,
    identity: DeviceKey,
    saved: Vec<WorkspaceSshTarget>,
) -> Decision {
    if matches!(
        identity.source,
        AgentSource::PasswordFido2 | AgentSource::Piv
    ) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let approved = saved
                .into_iter()
                .filter_map(|host| {
                    Some((
                        host.target_id,
                        polar_ssh::PrivateKeyBinding {
                            identity: identity.clone(),
                            user: polar_ssh::destination_parts(&host.destination).0.into(),
                            server_fingerprint: host
                                .route_profile
                                .as_ref()?
                                .managed_host_key()?
                                .to_owned(),
                        },
                    ))
                })
                .collect();
            if identity.source == AgentSource::Piv {
                ssh.unlock_piv(identity.clone(), approved).await
            } else {
                ssh.release_password_fido(identity.clone(), approved).await
            }
            .map_err(|e| control_error("ssh_key_unlock", e.to_string()))?;
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        return Err(control_error(
            "ssh_key_unlock",
            "This key source is unavailable on this platform.",
        ));
    } else if identity.source.requires_station_ssh() {
        ssh.unlock_private_key(&identity)
            .await
            .map_err(|error| control_error("ssh_key_unlock", error.to_string()))?;
    } else {
        ssh.release_key(&identity);
    }
    let mut failures = Vec::new();
    // The user may have edited a host while Touch ID was open.
    for host in targets.requested_hosts_for_key(&identity) {
        if let Err(error) = host.ensure_supervisor(ssh) {
            failures.push(error.to_string());
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(control_error("ssh_start_failed", failures.join("\n")))
    }
}


