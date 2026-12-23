use super::*;
use crate::services::session_store::ssh_setup::{SshKeyRotation, SshSetup, Verification};

fn receipt_error(_: anyhow::Error) -> ControlCenterErrorV1 {
    control_error("ssh_receipt_unavailable", "The Host could not read or save the SSH setup receipt.")
}
use crate::services::session_fact_provider::PreparedSessionEnd;
use sha2::{Digest, Sha256};
use polar_station_protocol::{SshApplyStateV1, SshHostConfirmationV1};

fn ssh_identity_needs_review(
    previous: Option<&polar_ssh::SshHostIdentity>,
    current: &polar_ssh::SshHostIdentity,
    confirmation: Option<&SshHostConfirmationV1>,
) -> bool {
    if let Some(SshHostConfirmationV1::Identity { host }) = confirmation {
        return host.server_fingerprint != current.server_fingerprint || host.account != current.account;
    }
    let Some(previous) = previous else { return false };
    let accepted_key = match confirmation {
        Some(SshHostConfirmationV1::ServerKey { fingerprint }) => Some(fingerprint),
        _ => None,
    };
    let changed_key = previous.server_fingerprint.is_some() && previous.server_fingerprint != current.server_fingerprint
        && (accepted_key.is_none() || accepted_key != current.server_fingerprint.as_ref());
    let changed_account = previous.account.as_ref().is_some_and(|old| current.account.as_ref().is_none_or(|new|
        old.username != new.username || old.uid != new.uid
            || old.system.is_some() && old.system != new.system
            || old.system.is_none() && old.hostname.is_some() && old.hostname != new.hostname));
    changed_key || changed_account
}


impl ControlCenterService {
    pub(super) fn requires_private_key_client(&self, command: &ControlCenterCommandV1) -> bool {
        fn private(key: &polar_ssh::DeviceKey) -> bool { key.source.requires_station_ssh() }
        fn private_kind(request: &polar_ssh::HardwareKeyRequest) -> bool {
            request.kind.source().agent_source().requires_station_ssh()
        }
        let saved = |id: &str| self.targets.ssh_targets().into_iter()
            .any(|target| target.target_id == id && target.identity.as_ref().is_some_and(private));
        // Reading the target key bypasses target login, but still logs in to the jump host.
        let private_jump = |routes: &polar_station_protocol::SshRouteProfileV1| {
            routes.0.addresses().iter().filter_map(|route| route.jump_host_id.as_deref()).any(saved)
        };
        match command {
            ControlCenterCommandV1::SessionEditor { request } => match request {
                SessionEditorRequestV1::ApplySshHost { machine, .. } => {
                    machine.identity.as_ref().is_some_and(private) || saved(&machine.id)
                        || machine.route_profile.as_ref().is_some_and(private_jump)
                }
                SessionEditorRequestV1::PrepareHardwareKey { key } | SessionEditorRequestV1::ReadCreatedHardwareKey { key } => private_kind(key),
                SessionEditorRequestV1::PrepareDeviceKey { tpm_key } => tpm_key.as_ref().is_some_and(private_kind),
                SessionEditorRequestV1::SaveFidoHandle { .. } | SessionEditorRequestV1::RestoreFidoHandle => true,
                SessionEditorRequestV1::BeginSshStartup {}
                | SessionEditorRequestV1::ListHardwareKeyTypes { source: polar_ssh::HardwareKeySource::Piv }
                | SessionEditorRequestV1::LockPivCard { .. }
                | SessionEditorRequestV1::ListSshKeys { source: polar_ssh::AgentSource::Piv, .. } => true,
                SessionEditorRequestV1::ReleaseSshKey { identity } => private(identity),
                SessionEditorRequestV1::DiscoverSshHostKey { route_profile, .. } => private_jump(route_profile),
                SessionEditorRequestV1::ProbeSshDestination { identity, route_profile, .. }
                | SessionEditorRequestV1::PrepareSshLogin { identity, route_profile, .. } => {
                    identity.as_ref().is_some_and(private) || route_profile.as_ref().is_some_and(private_jump)
                }
                SessionEditorRequestV1::ListRecoverable { execution_target_id, .. }
                | SessionEditorRequestV1::UpgradeHistory { execution_target_id, .. }
                | SessionEditorRequestV1::ResumeSelected { execution_target_id, .. } => saved(execution_target_id),
                SessionEditorRequestV1::InstallReplacementSshKey { execution_target_id, identity, .. } => private(identity) || saved(execution_target_id),
                SessionEditorRequestV1::RevokePreviousSshKey { execution_target_id, .. } => saved(execution_target_id),
                _ => false,
            },
            ControlCenterCommandV1::SubmitIntent { intent } => match intent {
                ControlCenterIntentV1::UpdateConnection { change, .. } => match change {
                    ConnectionChangeV1::SaveMachine { machine } => machine.identity.as_ref().is_some_and(private) || saved(&machine.id),
                    ConnectionChangeV1::RemoveMachine { id } => saved(id),
                    _ => false,
                },
                ControlCenterIntentV1::CheckConnection { target_id, polar: false }
                | ControlCenterIntentV1::SetSshTarget { target_id, .. } => saved(target_id),
                _ => false,
            },
            _ => false,
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn private_binding_change(
        &self,
        change: &ConnectionChangeV1,
        before: &polar_station_protocol::ConnectionsProjectionV1,
    ) -> Result<Option<(String, Option<polar_ssh::PrivateKeyBinding>)>, ControlCenterErrorV1> {
        let previous_private = |id: &str| before.machines.iter().any(|machine| machine.id == id &&
            machine.identity.as_ref().is_some_and(|key| key.source == polar_ssh::AgentSource::StationPrivate));
        match change {
            ConnectionChangeV1::SaveMachine { machine } => {
                let Some(identity) = machine.identity.as_ref().filter(|key| key.source == polar_ssh::AgentSource::StationPrivate) else {
                    return Ok(previous_private(&machine.id).then(|| (machine.id.clone(), None)));
                };
                if machine.id.is_empty() {
                    return Err(control_error("ssh_private_binding_changed", "Refresh this host before approving its key."));
                }
                let pin = machine.route_profile.as_ref().and_then(|routes| routes.0.managed_host_key())
                    .ok_or_else(|| control_error("ssh_private_binding_missing", "Use Polar SSH and confirm the server key first."))?;
                let (user, _, _) = polar_ssh::destination_parts(&machine.destination);
                if before.machines.iter().any(|old| old.id == machine.id && old.identity.as_ref() == Some(identity)
                    && old.route_profile.as_ref().and_then(|routes| routes.0.managed_host_key()) == Some(pin)
                    && polar_ssh::destination_parts(&old.destination).0 == user) {
                    return Ok(None);
                }
                Ok(Some((machine.id.clone(), Some(polar_ssh::PrivateKeyBinding {
                    user: user.into(), server_fingerprint: pin.into(), identity: identity.clone(),
                }))))
            }
            ConnectionChangeV1::RemoveMachine { id } if previous_private(id) => Ok(Some((id.clone(), None))),
            _ => Ok(None),
        }
    }

    async fn hardware_key_types(source: polar_ssh::HardwareKeySource) -> Result<Vec<polar_ssh::HardwareKeyType>, ControlCenterErrorV1> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return polar_ssh::supported_hardware_key_types(source).await
            .map_err(|error| control_error("ssh_key_types_unavailable", error.to_string()));
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = source;
            Err(control_error("ssh_provider_external", "Open Secretive to manage keys on this device."))
        }
    }

    async fn hardware_key_setup(key: Option<&polar_ssh::HardwareKeyRequest>) -> Result<SessionEditorResultV1, ControlCenterErrorV1> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(key) = key.filter(|key| key.kind.source().agent_source().requires_station_ssh()) {
            let key = if key.kind.source() == polar_ssh::HardwareKeySource::Piv {
                polar_ssh::create_piv_key(key.clone()).await
            } else if key.kind.source() == polar_ssh::HardwareKeySource::PasswordFido2 {
                polar_ssh::create_password_fido_key(key.clone()).await
            } else if key.kind.source() == polar_ssh::HardwareKeySource::PrivateFido2 {
                polar_ssh::create_private_fido_key(key.clone(), false).await
            } else {
                polar_ssh::create_station_private_key(key.clone()).await
            }
                .map_err(|error| control_error("ssh_key_setup", error.to_string()))?;
            return Ok(SessionEditorResultV1::SshKeys { keys: vec![key] });
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let command = polar_ssh::prepare_hardware_key(key).await
                .map_err(|error| control_error("ssh_key_setup", error.to_string()))?;
            let source = key.map_or(polar_ssh::HardwareKeySource::LOCAL[0], |key| key.kind.source());
            super::super::target_tools::prepare(&polar_tmux_core::TmuxTarget::Local, "local", source.label(), &command)
                .map(|setup| SessionEditorResultV1::ToolsPrepared { setup })
                .map_err(|_| control_error("ssh_key_setup", "Cannot open the local key setup Pane."))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = key;
            Err(control_error("ssh_provider_external", "Open Secretive to manage keys on this device."))
        }
    }

    async fn check_ssh_draft(
        &self,
        machine: MachineConnectionV1,
        saving: bool,
    ) -> Result<(SessionEditorResultV1, Option<polar_ssh::SshConnectionManager>), ControlCenterErrorV1> {
        let profile = machine.route_profile.as_ref().map(crate::target_registry::route_profile_from_protocol)
            .transpose().map_err(|_| control_error("ssh_route_invalid", "Invalid SSH route."))?;
        let identity = machine.identity.as_ref();
        let ssh = self.targets.manager_for_ssh_draft(&self.ssh_connections, identity, profile.as_ref())
            .map_err(|error| control_error(error.code().as_str(), error.sanitized_message()))?;
        let store = self.lifecycle.operation_store();
        let receipt = identity.map(|key| SshSetup::new(&machine.destination, machine.route_profile.as_ref(), key));
        let previous_host_identity = self.targets.saved_ssh_host_identity(&machine.id);
        let deadline = SessionEditorRequestV1::ssh_probe_timeout(identity.map(|k| k.source),
            profile.as_ref().is_some_and(|p| p.uses_jump_hosts()));
        let mut save_grant = None;
        let checked = tokio::time::timeout(deadline, async {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let ssh = if let Some(key) = identity.filter(|key| matches!(key.source, polar_ssh::AgentSource::PasswordFido2 | polar_ssh::AgentSource::Piv)) {
                let pin = profile.as_ref().and_then(|profile| profile.managed_host_key())
                    .ok_or_else(|| control_error("ssh_private_binding_missing", "Confirm the server fingerprint first."))?;
                let probe = if key.source == polar_ssh::AgentSource::Piv {
                    ssh.piv_probe(key, &machine.destination, pin, saving.then_some(machine.id.as_str())).await
                        .inspect(|probe| { if saving { save_grant = Some(probe.clone()); } })
                } else {
                    ssh.password_fido_probe(key.clone(), &machine.destination, pin).await
                }
                    .map_err(|error| control_error("ssh_key_unlock", error.to_string()))?;
                crate::ssh_connection_manager::SshConnectionManager::from_shared(probe)
            } else if let Some(key) = identity.filter(|key| key.source.requires_station_ssh()) {
                if key.wait_for_unlock {
                    ssh.unlock_private_key(key).await
                        .map_err(|error| control_error("ssh_key_unlock", error.to_string()))?;
                }
                crate::ssh_connection_manager::SshConnectionManager::from_shared(ssh.for_private_key_probe())
            } else { ssh };
            Ok::<_, ControlCenterErrorV1>(ssh.check_setup_host(&machine.destination, profile.as_ref()).await)
        }).await.map_err(|_| control_error("ssh_timeout", "SSH connection timed out. Check the address and network, then retry."))??;
        if let Some(change) = checked.as_ref().err().and_then(|error| error.server_key_change()) {
            let mut change = change.clone();
            if let Some(expected) = previous_host_identity.as_ref().and_then(|host| host.server_fingerprint.as_ref())
                .filter(|key| **key != change.presented)
            {
                change.expected.clone_from(expected);
            }
            return Ok((SessionEditorResultV1::SshHostKeyChanged { change }, None));
        }
        if let Some(receipt) = &receipt {
            if let Some(pane) = receipt.pending(store).map_err(receipt_error)? {
                let result = match &checked {
                    Ok(_) => Verification::Verified,
                    Err(error) if error.setup_failure() == Some(polar_ssh::SetupProbeFailure::SelectedKeyRejected) => Verification::Rejected,
                    Err(_) => Verification::Unknown,
                };
                receipt.checked(store, pane, result).map_err(receipt_error)?;
            }
        }
        let (host, used_key_fingerprint) = checked.map_err(|error| control_error(
            error.setup_failure().map_or("ssh_unavailable", polar_ssh::SetupProbeFailure::code),
            error.to_string().chars().take(2000).collect::<String>()
        ))?;
        Ok((SessionEditorResultV1::SshDestinationVerified {
            connected_address: host.address.clone(), used_key_fingerprint,
            host_identity: Some(Box::new(host)), previous_host_identity: previous_host_identity.map(Box::new), machine, apply_state: None,
        }, save_grant))
    }

    

    pub(super) async fn session_editor_as(
        &self,
        principal:&str,
        request: SessionEditorRequestV1,
    ) -> Result<SessionEditorResultV1, ControlCenterErrorV1> {
        match request {
            action @ (SessionEditorRequestV1::ListRecoverable { .. } | SessionEditorRequestV1::ResumeSelected { .. }
                | SessionEditorRequestV1::ReadRecoveryReceipt { .. }) => {
                self.lifecycle.shared_recovery_request(principal,&self.targets,&self.ssh_connections,action).await
                    .map_err(|err|control_error("shared_recovery_failed",err.to_string()))
            }
            SessionEditorRequestV1::InspectTools { execution_target_id } => {
                Ok(SessionEditorResultV1::Tools { tools:self.editor_tool_facts(&execution_target_id, true).await })
            }
            SessionEditorRequestV1::NoteSshSetup { setup_id, phase } => {
                self.lifecycle.operation_store().note_ssh_setup(setup_id, phase).map_err(receipt_error)?;
                Ok(SessionEditorResultV1::SshSetupNoted)
            }
            SessionEditorRequestV1::ListSshSetups => Ok(SessionEditorResultV1::SshSetups {
                machines: self.lifecycle.operation_store().unfinished_ssh_setups().map_err(receipt_error)?
            }),
            SessionEditorRequestV1::ReadCreatedHardwareKey { key } => {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if matches!(key.kind.source(), polar_ssh::HardwareKeySource::PrivateFido2 | polar_ssh::HardwareKeySource::PasswordFido2) {
                    return Err(control_error("ssh_key_setup", "Select the created FIDO2 identity in Choose key."));
                }
                if key.kind.source() == polar_ssh::HardwareKeySource::Piv {
                    return Err(control_error("ssh_key_setup", "Select the created PIV identity in Choose key."));
                }
                if key.kind == polar_ssh::HardwareKeyType::StationPrivateP384 {
                    let keys = polar_ssh::list_keys("", polar_ssh::AgentSource::StationPrivate).await
                        .map_err(|error| control_error("ssh_key_setup", error.to_string()))?;
                    let matching = keys.into_iter().filter(|entry| entry.comment == key.name.trim()
                        && entry.identity.wait_for_unlock == key.require_biometry).collect::<Vec<_>>();
                    return if matching.is_empty() {
                        Err(control_error("ssh_key_setup", "No key was created. Try Create again."))
                    } else {
                        Ok(SessionEditorResultV1::SshKeys { keys: matching })
                    };
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    let key = polar_ssh::created_hardware_key(&key).await
                        .map_err(|error| control_error("ssh_key_setup", error.to_string()))?;
                    Ok(SessionEditorResultV1::SshKeys { keys: vec![key] })
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    let _ = key;
                    Err(control_error("ssh_provider_external", "This Host does not create built-in hardware keys."))
                }
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            action @ (SessionEditorRequestV1::SaveFidoHandle { .. } | SessionEditorRequestV1::RestoreFidoHandle) => {
                let identity = match action {
                    SessionEditorRequestV1::SaveFidoHandle { identity } => Some(identity),
                    _ => None,
                };
                polar_ssh::transfer_password_fido_key(identity).await.map_err(|error| {
                    use std::io::ErrorKind;
                    control_error("ssh_handle_transfer", match error.kind() {
                        ErrorKind::AlreadyExists => "That file or identity already exists. Nothing was overwritten.",
                        ErrorKind::Interrupted => "Cancelled.",
                        ErrorKind::TimedOut => "File selection or password entry timed out.",
                        ErrorKind::PermissionDenied => "Check the key password, file permissions and selected identity.",
                        _ => "Could not transfer the encrypted FIDO2 handle. Check the file and try again.",
                    })
                })?;
                let keys = polar_ssh::list_keys("",polar_ssh::AgentSource::PasswordFido2).await
                    .map_err(|_|control_error("ssh_agent_unavailable","Transfer completed. Recheck to refresh the key list."))?;
                Ok(SessionEditorResultV1::SshKeys {keys})
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            SessionEditorRequestV1::SaveFidoHandle { .. } | SessionEditorRequestV1::RestoreFidoHandle =>
                Err(control_error("ssh_provider_external","FIDO2 handle transfer is unavailable on this Host.")),
            SessionEditorRequestV1::ListSshKeys { destination, source } => {
                let keys = self.ssh_connections.available_keys(&destination, source).await.map_err(|error| {
                    if source == polar_ssh::AgentSource::Piv {
                        control_error("ssh_card_unavailable", error.to_string())
                    } else {
                        control_error("ssh_agent_unavailable","Cannot read the selected SSH agent on this device.")
                    }
                })?;
                Ok(SessionEditorResultV1::SshKeys { keys })
            }
            SessionEditorRequestV1::BeginSshStartup {} => {
                self.key_authorization.start(&self.targets, &self.ssh_connections, &self.state_events);
                Ok(SessionEditorResultV1::SshStartupNoted)
            }
            SessionEditorRequestV1::LockPivCard { identity } => {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    self.ssh_connections.lock_piv(&identity).await
                        .map_err(|error| control_error("ssh_card_release", error.to_string()))?;
                    self.state_events.publish(ApplicationStateApiV1::ControlCenterV1);
                    Ok(SessionEditorResultV1::SshCardLocked)
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    let _ = identity;
                    Err(control_error("ssh_provider_external", "PIV is unavailable on this Host."))
                }
            }
            SessionEditorRequestV1::ReleaseSshKey { identity } => {
                self.key_authorization.release(&self.targets, &self.ssh_connections, identity).await?;
                Ok(SessionEditorResultV1::SshKeyReleased)
            }
            SessionEditorRequestV1::ListTpmKeyTypes => {
                let kinds = Self::hardware_key_types(polar_ssh::HardwareKeySource::Tpm).await?;
                Ok(SessionEditorResultV1::TpmKeyTypes { kinds })
            }
            SessionEditorRequestV1::ListHardwareKeyTypes { source } => {
                let kinds = Self::hardware_key_types(source).await?;
                Ok(SessionEditorResultV1::HardwareKeyTypes { kinds })
            }
            SessionEditorRequestV1::PrepareDeviceKey { tpm_key } => Self::hardware_key_setup(tpm_key.as_ref()).await,
            SessionEditorRequestV1::PrepareHardwareKey { key } => Self::hardware_key_setup(Some(&key)).await,
            SessionEditorRequestV1::SessionsVisible => {
                self.lifecycle.sessions_visible(&self.targets, &self.ssh_connections).await;
                Ok(SessionEditorResultV1::SessionsVisibilityNoted)
            }
            SessionEditorRequestV1::ListSshAliases => Ok(SessionEditorResultV1::SshAliases { aliases: polar_ssh::configured_aliases().await }),
            SessionEditorRequestV1::InspectSshConfiguration { destination } => {
                let summary = polar_ssh::configuration_summary(&destination).await
                    .map_err(|_| control_error("ssh_configuration_unavailable", "OpenSSH could not read the effective configuration for this address."))?;
                Ok(SessionEditorResultV1::SshConfiguration { summary })
            }
            SessionEditorRequestV1::InstallReplacementSshKey { execution_target_id, identity, expected_revision } => {
                let connections = self.targets.connections();
                if connections.revision != expected_revision {
                    return Err(control_error("ssh_rotation_changed", "The saved SSH settings changed. Reopen this host before installing."));
                }
                let machine = connections.machines.iter().find(|m| m.id == execution_target_id)
                    .ok_or_else(|| control_error("ssh_target_missing", "The saved SSH connection no longer exists."))?;
                let previous = machine.identity.as_ref().filter(|key| key.fingerprint != identity.fingerprint)
                    .ok_or_else(|| control_error("ssh_rotation_requires_old_key", "The saved host needs a different working key. Use password sign-in if available."))?;
                let profile = machine.route_profile.as_ref().map(crate::target_registry::route_profile_from_protocol).transpose()
                    .map_err(|_| control_error("ssh_route_invalid", "Invalid SSH route."))?;
                let ssh = self.targets.manager_for_ssh_draft(&self.ssh_connections, Some(previous), profile.as_ref())
                    .map_err(|error| control_error(error.code().as_str(), error.sanitized_message()))?;
                tokio::time::timeout(std::time::Duration::from_secs(85),
                    ssh.install_replacement_key(&machine.id, &machine.destination, profile.as_ref(), &identity),
                ).await.map_err(|_| control_error("ssh_rotation_timeout", "The installation outcome is unknown. Test the new key before retrying."))?
                    .map_err(|error| control_error("ssh_rotation_install_failed", error.to_string()))?;
                Ok(SessionEditorResultV1::SshAuthorizationChanged)
            }
            SessionEditorRequestV1::RevokePreviousSshKey { execution_target_id, fingerprint, expected_revision } => {
                let connections = self.targets.connections();
                if connections.revision != expected_revision {
                    return Err(control_error("ssh_rotation_changed", "The saved SSH settings changed. Reopen this host before removing the key."));
                }
                let store = self.lifecycle.operation_store();
                let rotation = SshKeyRotation::current(store, &connections.machines).map_err(receipt_error)?
                    .into_iter().find(|record| {
                        let summary = record.summary();
                        summary.host_id == execution_target_id && summary.fingerprint == fingerprint
                    })
                    .ok_or_else(|| control_error("ssh_rotation_changed", "The saved SSH rotation changed. Reopen the host to confirm it again."))?;
                let machine = connections.machines.iter().find(|m| m.id == execution_target_id)
                    .ok_or_else(|| control_error("ssh_target_missing", "The saved SSH connection no longer exists."))?;
                if connections.machines.iter().any(|other| other.id != machine.id
                    && other.destination == machine.destination
                    && other.identity.as_ref().is_some_and(|key| key.fingerprint == fingerprint)) {
                    return Err(control_error("ssh_old_key_still_in_use", "Another saved connection to this account still uses the previous key."));
                }
                let profile = machine.route_profile.as_ref().map(crate::target_registry::route_profile_from_protocol).transpose()
                    .map_err(|_| control_error("ssh_route_invalid", "Invalid SSH route."))?;
                let ssh = self.targets.manager_for_ssh_draft(&self.ssh_connections, Some(&rotation.replacement), profile.as_ref())
                    .map_err(|error| control_error(error.code().as_str(), error.sanitized_message()))?;
                tokio::time::timeout(std::time::Duration::from_secs(85),
                    ssh.remove_replaced_key(&machine.id, &machine.destination, profile.as_ref(), &rotation.previous),
                ).await.map_err(|_| control_error("ssh_rotation_timeout", "The removal outcome is unknown. Retry to check the authorization."))?
                    .map_err(|error| control_error("ssh_rotation_removal_failed", error.to_string()))?;
                rotation.removed(store).map_err(receipt_error)?;
                self.schedule_projection_refresh("ssh_previous_key_removed");
                self.state_events.publish(ApplicationStateApiV1::ControlCenterV1);
                Ok(SessionEditorResultV1::SshAuthorizationChanged)
            }
            SessionEditorRequestV1::DiscoverSshHostKey { destination, route_profile } => {
                #[cfg(unix)]
                {
                    let ssh = self.ssh_connections.with_jump_hosts(self.targets.jump_hosts_for_setup().iter().cloned())
                        .map_err(|error| control_error(error.code().as_str(), error.sanitized_message()))?;
                    let observation = tokio::time::timeout(SessionEditorRequestV1::ssh_probe_timeout(None, route_profile.0.uses_jump_hosts()),
                        ssh.discover_server_key(&destination, &route_profile.0)).await
                        .map_err(|_| control_error("ssh_timeout", "Could not read the SSH server fingerprint in time."))?
                        .map_err(|error| control_error(error.code().as_str(), error.sanitized_message()))?;
                    Ok(SessionEditorResultV1::SshHostKeyDiscovered { observation })
                }
                #[cfg(not(unix))]
                { let _ = (destination, route_profile); Err(control_error("ssh_unavailable", "Polar SSH unavailable.")) }
            }
            SessionEditorRequestV1::ProbeSshDestination { destination, route_profile, identity, host_id } => {
                let machine = MachineConnectionV1 {
                    id: host_id.unwrap_or_else(crate::host_identity::random_uuid_v4),
                    display_name: destination.clone(),
                    identity, destination, route_profile, clear_identity: false, clear_address_list: false, auto_connect: None,
                };
                self.check_ssh_draft(machine, false).await.map(|(reply, _)| reply)
            }
            SessionEditorRequestV1::ApplySshHost { machine, expected_revision, confirmation } => {
                let before = self.targets.connections();
                if before.revision != expected_revision {
                    return Err(control_error("target_update_failed", "Connections changed in another window. Reload before saving."));
                }
                if let Some(saved) = before.machines.iter().find(|old| old.id == machine.id) {
                    let old = saved.route_profile.as_ref().and_then(|p| p.0.managed_host_key());
                    let new = machine.route_profile.as_ref().and_then(|p| p.0.managed_host_key());
                    let approved = match &confirmation {
                        Some(SshHostConfirmationV1::ServerKey { fingerprint }) => Some(fingerprint.as_str()),
                        Some(SshHostConfirmationV1::Identity { host }) => host.server_fingerprint.as_deref(),
                        None => None,
                    };
                    if old.is_some() && new.is_some() && old != new && approved != new {
                        return Err(control_error("ssh_key_changed", "Review the changed server fingerprint in Edit SSH."));
                    }
                }
                let (mut result, save_grant) = self.check_ssh_draft(machine, true).await?;
                if let SessionEditorResultV1::SshDestinationVerified {
                    machine, host_identity: Some(host), previous_host_identity, apply_state, ..
                } = &mut result {
                    *apply_state = Some(if ssh_identity_needs_review(previous_host_identity.as_deref(), host, confirmation.as_ref()) {
                        if let Some(SshHostConfirmationV1::Identity { host }) = confirmation {
                            *previous_host_identity = Some(host);
                        }
                        SshApplyStateV1::Review
                    } else {
                        self.save_connection(expected_revision, ConnectionChangeV1::SaveMachine { machine: machine.clone() },
                            before, Some((**host).clone())).await?;
                        #[cfg(any(target_os = "linux", target_os = "macos"))]
                        if let Some(key) = machine.identity.as_ref().filter(|_| save_grant.is_some_and(|probe| probe.retain_saved_piv()))
                        {
                            for target in self.targets.requested_hosts_for_key(key) {
                                if target.target_id == machine.id {
                                    if let Err(error) = target.ensure_supervisor(&self.ssh_connections) {
                                        tracing::warn!(%error, "PIV host saved, connection pending");
                                    }
                                }
                            }
                            self.state_events.publish(ApplicationStateApiV1::ControlCenterV1);
                        }
                        SshApplyStateV1::Saved
                    });
                }
                Ok(result)
            }
            SessionEditorRequestV1::PrepareSshLogin { destination, route_profile, identity, trust_only } => {
                let profile = route_profile.as_ref().map(crate::target_registry::route_profile_from_protocol).transpose().map_err(|_| control_error("ssh_route_invalid", "Invalid SSH route."))?;
                let command = self.ssh_connections.for_key(identity.as_ref()).setup_login_route(&destination, profile.as_ref(), trust_only).await
                    .map_err(|error| control_error("ssh_login_unavailable", error.to_string()))?;
                let setup = super::super::target_tools::prepare(
                    &polar_tmux_core::TmuxTarget::Local, "local", &destination, &command,
                ).map_err(|_| control_error("ssh_login_prepare_failed", "Cannot open the SSH login Pane."))?;
                if let Some(key) = identity.filter(|_| !trust_only) {
                    let receipt = SshSetup::new(&destination,route_profile.as_ref(),&key);
                    if !receipt.prepare(self.lifecycle.operation_store(), &setup.id).map_err(receipt_error)? {
                        return Err(control_error("ssh_verify_previous_install", "A previous installation may already have added this key. Test the connection first."));
                    }
                }
                Ok(SessionEditorResultV1::ToolsPrepared { setup })
            }
            SessionEditorRequestV1::PrepareTools {execution_target_id,tmux,codex,codex_service,claude,claude_login,delivery} => {
                #[cfg(feature="codex-control")]
                if codex_service && self.codex.get().is_none(){return Err(control_error("codex_unavailable","Codex control is unavailable."))}
                let target=self.targets.get(&execution_target_id).ok_or_else(||control_error("target_missing","Selected machine is unavailable."))?;
                let gate=target.operation_gate();let _guard=gate.read().await;
                let lease=target.resource_ssh_lease(&self.ssh_connections).await.map_err(|_|control_error("ssh_unavailable","Check the selected machine SSH connection."))?;
                let client = match &lease {
                    Some(lease) => target.client_for_lease(&self.ssh_connections, lease.clone())
                        .map_err(|e| control_error(e.code().as_str(), e.sanitized_message()))?,
                    None => target.configured_client().clone(),
                };
                #[cfg(not(feature="codex-control"))]
                if codex {return Err(control_error("codex_unsupported","This Host does not support Codex."))}
                if tmux { self.tmux_checks.invalidate(&execution_target_id).await; }
                let script = super::super::target_tools::prepared_script(
                    &client, lease.as_ref().map(|lease| (&self.ssh_connections, lease)),
                    tmux, codex, codex_service, claude, claude_login,
                ).await.map_err(|e| control_error("tools_prepare_failed", format!("Cannot prepare tools: {e}")))?;
                let mut setup = if let Some(lease) = lease {
                    #[cfg(unix)]
                    {
                        self.ssh_connections.validate(&lease).await
                            .map_err(|_| control_error("ssh_changed", "SSH connection changed. Open Setup again."))?;
                        self.remote_setups.prepare(&target, lease, &script)
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = lease;
                        Err(anyhow::anyhow!("Remote setup is unavailable on this platform"))
                    }
                } else {
                    super::super::target_tools::prepare(client.target(), &execution_target_id, &target.descriptor().display_name, &script)
                }.map_err(|e| control_error("tools_prepare_failed", format!("Cannot prepare setup Pane: {e}")))?;
                if claude_login {
                    setup.title = format!("Claude sign-in · {}", target.descriptor().display_name);
                }
                if delivery == polar_station_protocol::ToolSetupDeliveryV1::NativePane {
                    return Ok(SessionEditorResultV1::ToolsPrepared { setup });
                }
                super::super::target_tools::launch(&setup.command).await
                    .map_err(|e| control_error("tools_terminal_failed", format!("Cannot open setup terminal: {e}")))?;
                Ok(SessionEditorResultV1::ToolsLaunched{execution_target_id})
            }

            SessionEditorRequestV1::SetCreationYolo { yolo } => {
                let settings = &self.connection_dependencies.get()
                    .ok_or_else(|| control_error("settings_unavailable", "Desktop settings are unavailable."))?.settings;
                let yolo = settings.set_new_codex_yolo(yolo)
                    .map_err(|_| control_error("settings_save_failed", "YOLO preference could not be saved. Try again."))?;
                Ok(SessionEditorResultV1::CreationYolo { yolo })
            }
            SessionEditorRequestV1::ListCodexTemplates => {
                let dependencies = self.connection_dependencies.get()
                    .ok_or_else(|| control_error("settings_unavailable", "Desktop settings are unavailable."))?;
                let templates = dependencies.settings.load()
                    .map_err(|_| control_error("settings_unavailable", "Could not read Codex templates."))?
                    .unwrap_or_default().session_creation.codex_templates;
                Ok(SessionEditorResultV1::CodexTemplates { templates })
            }
            SessionEditorRequestV1::SaveCodexTemplate { template } => {
                let dependencies = self.connection_dependencies.get()
                    .ok_or_else(|| control_error("settings_unavailable", "Desktop settings are unavailable."))?;
                let templates = dependencies.settings.save_codex_template(template)
                    .map_err(|_| control_error("settings_save_failed", "Could not save the Codex template."))?
                    .ok_or_else(|| control_error("template_name_exists", "This template name is already in use for this App server."))?;
                Ok(SessionEditorResultV1::CodexTemplates { templates })
            }
            SessionEditorRequestV1::CheckEndpoint { execution_target_id, endpoint_id } => {
                #[cfg(feature = "codex-control")]
                {
                    self.codex.get().ok_or_else(|| control_error("codex_unavailable", "Codex is unavailable."))?
                        .check_session_endpoint(&execution_target_id, &endpoint_id).await
                }
                #[cfg(not(feature = "codex-control"))]
                {
                    let _ = (execution_target_id, endpoint_id);
                    Err(control_error("codex_unsupported", "This Host does not support Codex."))
                }
            }
            SessionEditorRequestV1::EnsureLocalCodex { endpoint_id } => {
                #[cfg(feature = "codex-control")]
                {
                    let service = self.codex.get().ok_or_else(|| {
                        control_error("codex_unavailable", "Codex is unavailable on this Host.")
                    })?;
                    match service.prepare_local_codex(&endpoint_id).await {
                        Ok(true) => Ok(SessionEditorResultV1::EndpointReady),
                        Ok(false) => Ok(SessionEditorResultV1::EndpointLoginRequired),
                        Err(code) => Err(control_error(code, match code {
                            "codex_not_installed" => "Codex is not installed on this machine.",
                            "codex_start_timeout" => "The local Codex service took too long to start.",
                            "codex_start_failed" => "The Codex CLI could not start its local service.",
                            "codex_handshake_timeout" => "The local Codex service did not finish connecting in time.",
                            "codex_handshake_failed" => "Codex started, but Polar Station could not connect to it.",
                            "codex_account_check_timeout" => "The local Codex service did not respond to the account check.",
                            "codex_account_check_failed" => "Polar Station could not check the Codex account.",
                            _ => "The local Codex service could not be prepared.",
                        })),
                    }
                }
                #[cfg(not(feature = "codex-control"))]
                {
                    let _ = endpoint_id;
                    Err(control_error("codex_unsupported", "This Host does not support Codex."))
                }
            }
            SessionEditorRequestV1::ReadRunProfiles { execution_target_id, endpoint_id, model_provider, cwd, thread_id } => {
                #[cfg(feature = "codex-control")]
                {
                    self.codex.get().ok_or_else(|| control_error("codex_unavailable", "Codex is unavailable."))?
                        .read_run_profiles(&execution_target_id, &endpoint_id, model_provider, cwd, thread_id).await
                }
                #[cfg(not(feature = "codex-control"))]
                {
                    let _ = (execution_target_id, endpoint_id, model_provider, cwd, thread_id);
                    Err(control_error("codex_unsupported", "This Host does not support Codex."))
                }
            }
            SessionEditorRequestV1::ReadRunCatalog { execution_target_id, endpoint_id, model_provider } => {
                #[cfg(feature = "codex-control")]
                {
                    self.codex.get().ok_or_else(|| control_error("codex_unavailable", "Codex is unavailable."))?
                        .read_run_catalog(&execution_target_id, &endpoint_id, model_provider).await
                }
                #[cfg(not(feature = "codex-control"))]
                {
                    let _ = (execution_target_id, endpoint_id, model_provider);
                    Err(control_error("codex_unsupported", "This Host does not support Codex."))
                }
            }
            SessionEditorRequestV1::UpgradeHistory { execution_target_id, endpoint_id, thread_id, expected_revision } => {
                #[cfg(feature = "codex-control")]
                {
                    let service = self.codex.get().ok_or_else(|| control_error("codex_unavailable", "Codex is unavailable."))?;
                    let result = service.history_detail_entry(&execution_target_id, &endpoint_id, thread_id.clone(), Some(expected_revision.clone())).await?;
                    let SessionEditorResultV1::HistoryDetail { ref detail } = result else { return Ok(result) };
                    if detail.upgrade != Some(polar_station_protocol::HistoryUpgradeV1::Ready) { return Ok(result); }
                    let changed = || control_error("target_changed", "Reopen Resume and check the original Codex account.");
                    if detail.thread.thread_id != thread_id || detail.upgrade_revision.as_deref() != Some(&expected_revision) {
                        return Err(changed());
                    }
                    let intent = super::super::codex_history_upgrade::history_command(&execution_target_id, &detail.thread).ok_or_else(changed)?;
                    let fact = Box::pin(self.apply_intent(principal, &crate::host_identity::random_uuid_v4(), intent)).await?
                        .ok_or_else(|| control_error("command_missing", "Could not open the upgrade Command Pane."))?;
                    Ok(SessionEditorResultV1::HistoryCommandOpened { session: SessionIdentityV1 {
                        execution_target_id: fact.identity.execution_target_id.to_string(),
                        tmux_session_id: fact.identity.tmux_session_id.to_string(),
                    } })
                }
                #[cfg(not(feature = "codex-control"))]
                { let _ = (execution_target_id, endpoint_id, thread_id, expected_revision); Err(control_error("codex_unsupported", "Codex is unavailable.")) }
            }
            SessionEditorRequestV1::HistoryDetail { execution_target_id, endpoint_id, thread_id } => {
                #[cfg(feature = "codex-control")]
                { self.codex.get().ok_or_else(|| control_error("codex_unavailable", "Codex is unavailable."))?
                    .history_detail_entry(&execution_target_id, &endpoint_id, thread_id, None).await }
                #[cfg(not(feature = "codex-control"))]
                { let _ = (execution_target_id, endpoint_id, thread_id); Err(control_error("codex_unsupported", "Codex is unavailable.")) }
            }
            SessionEditorRequestV1::History { execution_target_id, endpoint_id, cursor, search_term, archived, include_subagents } => {
                #[cfg(feature = "codex-control")]
                {
                    let codex = self.codex.get().ok_or_else(|| control_error("codex_unavailable", "Codex control is unavailable."))?;
                    codex.history_entries(&execution_target_id, &endpoint_id, cursor, search_term, archived, include_subagents).await
                }
                #[cfg(not(feature = "codex-control"))]
                {
                    let _ = (execution_target_id, endpoint_id, cursor, search_term, archived, include_subagents);
                    Err(control_error("codex_unsupported", "This Host does not support Codex history."))
                }
            }
            SessionEditorRequestV1::PreviewCodexRestart { execution_target_id, tmux_session_id } => {
                #[cfg(feature = "codex-control")]
                {
                    let codex = self.codex.get().ok_or_else(|| control_error("codex_unavailable", "Codex control is unavailable."))?;
                    let preview = codex.preview_terminal_restart(&session_key(&execution_target_id, &tmux_session_id)?).await?;
                    Ok(SessionEditorResultV1::CodexRestartPreview { preview: Box::new(preview) })
                }
                #[cfg(not(feature = "codex-control"))]
                {
                    let _ = (execution_target_id, tmux_session_id);
                    Err(control_error("codex_unavailable", "Codex control is unavailable."))
                }
            }
            SessionEditorRequestV1::PreviewEndAgent { execution_target_id: _, owner_host_id, endpoint_id, thread_id } => {
                let (preview, _) = self.prepare_agent_end(&owner_host_id, &endpoint_id, &thread_id).await?;
                Ok(SessionEditorResultV1::EndPreview { preview: Box::new(preview) })
            }
            SessionEditorRequestV1::PreviewEnd {
                execution_target_id,
                tmux_session_id,
            } => {
                let prepared = self
                    .prepare_end_preview(session_key(&execution_target_id, &tmux_session_id)?)
                    .await?;
                Ok(SessionEditorResultV1::EndPreview {
                    preview: Box::new(prepared.preview),
                })
            }
            SessionEditorRequestV1::LaunchContext {
                execution_target_id,
                source_session_id,
            } => {
                let directory_future=async {
                let mut notice = None;
                let directory = if let Some(source) = source_session_id {
                    let inherited: anyhow::Result<_> = async {
                        let target = self
                            .targets
                            .get(&execution_target_id)
                            .ok_or_else(|| anyhow::anyhow!("Machine unavailable"))?;
                        let client = target.managed_client(&self.ssh_connections).await?;
                        let original = self
                            .lifecycle
                            .resolve(&client, &execution_target_id, &source)
                            .await?;
                        let generation = client.server_generation().await?;
                        let panes = client.list_panes(&original).await?;
                        anyhow::ensure!(
                            client.server_generation().await? == generation,
                            "Source Session changed"
                        );
                        let path = panes
                            .iter()
                            .find(|p| p.active && !p.dead && !p.current_path.is_empty())
                            .ok_or_else(|| anyhow::anyhow!("No active directory"))?
                            .current_path
                            .clone();
                        Ok(path)
                    }
                    .await;
                    match inherited {
                        Ok(path) => match self
                            .read_directory(&execution_target_id, Some(&path), None, false)
                            .await
                        {
                            Ok(directory) => directory,
                            Err(_) => {
                                notice = Some("The current directory is unavailable; using the target account Home.".into());
                                self.read_directory(&execution_target_id, None, None, false)
                                    .await?
                            }
                        },
                        Err(_) => {
                            notice = Some("The source terminal is unavailable; using the target account Home.".into());
                            self.read_directory(&execution_target_id, None, None, false)
                                .await?
                        }
                    }
                } else {
                    self.read_directory(&execution_target_id, None, None, false)
                        .await?
                };
                Ok::<_,ControlCenterErrorV1>((directory,notice))
                };
                let (directory,tools)=tokio::join!(directory_future,self.editor_tool_facts(&execution_target_id, false));
                let (directory,notice)=directory?;
                let yolo = self.connection_dependencies.get()
                    .ok_or_else(|| control_error("settings_unavailable", "Desktop settings are unavailable."))?.settings
                    .load_or_initialize().map_err(|_| control_error("settings_unavailable", "Desktop settings could not be read."))?.session_creation.yolo;
                {
                    #[cfg(feature="codex-control")]
                    let codex_endpoints=if let Some(c)=self.codex.get(){Some(c.config.read().await.endpoints.clone())}else{None};
                    #[cfg(not(feature="codex-control"))]
                    let codex_endpoints=None;
                    Ok(SessionEditorResultV1::LaunchContext { directory, notice, yolo,tools:Some(tools),codex_endpoints })
                }
            }
            SessionEditorRequestV1::BrowseDirectory {
                execution_target_id,
                path,
                endpoint_id,
            } => {
                let directory = self
                    .read_directory(
                        &execution_target_id,
                        Some(&path),
                        endpoint_id.as_deref(),
                        true,
                    )
                    .await?;
                Ok(SessionEditorResultV1::Directory { directory })
            }
        }
    }

    /// This event observer must never initiate SSH authentication or tool installation.
    pub(crate) async fn observe_tmux(&self,id:&str) {
        let Some(target)=self.targets.get(id) else {return;};
        let lease=target.connected_file_lease(&self.ssh_connections).await;
        let client=match &lease {
            Some(lease)=>match target.client_for_lease(&self.ssh_connections,lease.clone()){
                Ok(client)=>client,
                Err(_)=>return,
            },
            None if target.descriptor().id.is_local()=>target.configured_client().clone(),
            None=>return,
        };
        self.tmux_checks.inspect(&client,id,target.configuration_revision(),lease.as_ref(),true,false).await;
    }

    async fn editor_tool_facts(&self, id: &str, diagnostic: bool) -> Vec<polar_station_protocol::SessionTargetToolsV1> {
        #[cfg(feature = "codex-control")]
        let enabled = self.codex.get().is_some();
        #[cfg(not(feature = "codex-control"))]
        let enabled = false;
        let discover = async {
            #[cfg(feature = "codex-control")]
            if let Some(codex) = self.codex.get() {
                if diagnostic {
                    return codex.default_endpoint_ready(id).await;
                }
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2),
                    codex.check_default_endpoints(id)).await;
            }
            None::<bool>
        };
        let inspect=|id:String| async move {
            let result=tokio::time::timeout(std::time::Duration::from_secs(3),async {
                let target=self.targets.get(&id)?;
                let lease=target.resource_ssh_lease(&self.ssh_connections).await.ok()?;
                let client=if let Some(lease)=&lease {
                    target.client_for_lease(&self.ssh_connections, lease.clone()).ok()?
                } else { target.configured_client().clone() };
                let facts=super::super::target_tools::inspect(&client,&id,enabled,diagnostic,
                    &self.tmux_checks,target.configuration_revision(),lease.as_ref()).await;
                if self.targets.get(&id)?.configuration_revision()!=target.configuration_revision(){return None;}
                if let Some(lease)=&lease{self.ssh_connections.validate(lease).await.ok()?;}
                Some(facts)
            }).await.ok().flatten();
            result.unwrap_or(polar_station_protocol::SessionTargetToolsV1{tmux_setup:None,native_setup:true,execution_target_id:id,tmux:polar_station_protocol::SessionToolStateV1::Unavailable,codex:polar_station_protocol::SessionToolStateV1::Unavailable,codex_control_enabled:enabled,default_local_codex_endpoint:None,claude:Some(polar_station_protocol::SessionToolStateV1::Unavailable), setup_checks: None})
        };
        let inspect_required = async {
            let local = crate::target_registry::LOCAL_TARGET_ID;
            if diagnostic || id == local {
                vec![inspect(id.into()).await]
            } else {
                let (target, local) = tokio::join!(inspect(id.into()), inspect(local.into()));
                vec![target, local]
            }
        };
        #[allow(unused_mut)]
        let aliases = async {
            if diagnostic && id == crate::target_registry::LOCAL_TARGET_ID {
                polar_ssh::configured_aliases().await
            } else {
                Vec::new()
            }
        };
        let (server_ready, mut facts, ssh_aliases) = tokio::join!(discover, inspect_required, aliases);
        #[cfg(feature = "codex-control")]
        if let Some(codex) = self.codex.get() {
            if let Some(local) = facts.iter_mut().find(|target|
                target.execution_target_id == crate::target_registry::LOCAL_TARGET_ID) {
                local.default_local_codex_endpoint = codex.local_account_endpoint_id().await;
            }
        }
        if let Some(checks) = facts.iter_mut().find(|tool| tool.execution_target_id == id)
            .and_then(|tool| tool.setup_checks.as_mut())
        {
            checks.codex_server_ready = server_ready;
            checks.ssh_aliases = ssh_aliases;
        }
        facts
    }

    async fn read_directory(
        &self,
        id: &str,
        path: Option<&str>,
        endpoint: Option<&str>,
        list: bool,
    ) -> Result<SessionDirectoryV1, ControlCenterErrorV1> {
        let target = self.targets.get(id).ok_or_else(|| {
            control_error(
                "target_missing",
                "The selected machine is no longer configured.",
            )
        })?;
        // Resource leases do not require a running tmux server.
        let lease = target
            .resource_ssh_lease(&self.ssh_connections)
            .await
            .map_err(|_| {
                control_error(
                    "ssh_unavailable",
                    "Cannot browse the selected machine. Check its SSH connection.",
                )
            })?;
        let client = if let Some(lease) = &lease {
            target.client_for_lease(&self.ssh_connections, lease.clone())
                .map_err(|error| control_error(error.code().as_str(), error.sanitized_message()))?
        } else {
            target.configured_client().clone()
        };
        let directory =
            super::super::target_directory::read(&client, id, path, list && endpoint.is_none())
                .await
                .map_err(|e| {
                    control_error(
                        "directory_unavailable",
                        format!("Cannot read the target directory: {e}"),
                    )
                })?;
        #[cfg(feature = "codex-control")]
        let directory = if let Some(endpoint) = endpoint {
            let mut directory = directory;
            let codex = self.codex.get().ok_or_else(|| {
                control_error("codex_unavailable", "Codex control is unavailable.")
            })?;
            directory.directories = codex
                .directory_entries(id, endpoint, &directory.path)
                .await?;
            directory
        } else {
            directory
        };
        #[cfg(not(feature = "codex-control"))]
        if endpoint.is_some() {
            return Err(control_error(
                "codex_unsupported",
                "This Host does not support Codex.",
            ));
        }
        if let Some(lease) = &lease {
            self.ssh_connections.validate(lease).await.map_err(|_| {
                control_error("ssh_changed", "The SSH connection changed; browse again.")
            })?;
        }
        super::super::target_directory::check_size(&directory)
            .map_err(|e| control_error("directory_too_large", e.to_string()))?;
        Ok(directory)
    }

    #[cfg(not(feature = "codex-control"))]
    async fn prepare_agent_end(&self, _: &str, _: &str, _: &str)
        -> Result<(SessionEndPreviewV1, Vec<PreparedSessionEnd>), ControlCenterErrorV1> {
        Err(control_error("codex_unavailable", "Codex control is unavailable."))
    }
    #[cfg(not(feature = "codex-control"))]
    pub(super) async fn end_agent_confirmed(&self, _: &str, _: &str, _: &str, _: &str, _: &str, _: &str)
        -> Result<(), ControlCenterErrorV1> {
        Err(control_error("codex_unavailable", "Codex control is unavailable."))
    }

    #[cfg(feature = "codex-control")]
    async fn prepare_agent_end(&self, owner: &str, endpoint: &str, thread: &str)
        -> Result<(SessionEndPreviewV1, Vec<PreparedSessionEnd>), ControlCenterErrorV1>
    {
        let service = self.codex.get().ok_or_else(|| control_error("codex_unavailable", "Codex control is unavailable."))?;
        let state = service.original_end_state(owner, endpoint, thread).await?;
        let mut terminals = Vec::new();
        for identity in service.original_terminals(&state).await {
            terminals.push(self.session_fact_provider.prepare_session_end(session_key(&identity.execution_target_id, &identity.tmux_session_id)?).await
                .map_err(|e| control_error(e.code, e.message))?);
        }
        let bindings: Vec<_> = terminals.iter().map(|t| (&t.preview.session, &t.binding.session_id, &t.binding.server_generation, t.binding.created_unix_seconds, &t.binding.managed_marker)).collect();
        let scope = serde_json::to_vec(&(&state.binding, &state.turn_id, bindings)).expect("typed Agent end scope");
        let name = super::super::codex_session::catalog_title(&state);
        let preview = SessionEndPreviewV1 { session: None, name: name.clone(), target_label: endpoint.into(),
            attached_clients: terminals.iter().map(|t| t.preview.attached_clients).sum(),
            confirmation: ControlConfirmationV1 {
                id: format!("end-agent-{:x}", Sha256::digest(scope)), title: "End Codex Session?".into(),
                message: format!("End “{name}”? Stop its current task, close {} associated terminal sessions, and release Station's subscription. History is kept for Resume. Other clients may keep the conversation loaded.", terminals.len()),
                confirm_label: "End Session".into(), destructive: true,
            }, codex: Some(state) };
        Ok((preview, terminals))
    }

    #[cfg(feature = "codex-control")]
    pub(super) async fn end_agent_confirmed(&self, principal: &str, request: &str, owner: &str, endpoint: &str, thread: &str, confirmation: &str)
        -> Result<(), ControlCenterErrorV1>
    {
        let (preview, terminals) = self.prepare_agent_end(owner, endpoint, thread).await?;
        if preview.confirmation.id != confirmation { return Err(control_error("confirmation_changed", "The conversation or its terminals changed. Refresh and review again.")); }
        let state = preview.codex.expect("Agent end state");
        let service = self.codex.get().expect("prepared Codex owner");
        service.stop_terminal_task(principal, &format!("end-{:x}", Sha256::digest(format!("{principal}/{request}"))), state.clone()).await?;
        for terminal in terminals {
            let identity = terminal.preview.session.expect("terminal end identity");
            self.session_fact_provider.apply_session_operation(SessionOperation::Kill {
                session:session_key(&identity.execution_target_id, &identity.tmux_session_id)?, binding:Some(terminal.binding)
            }).await.map_err(|e| control_error(e.code, e.message))?;
        }
        service.end_rpc(principal, owner, CodexCommandV1::ReleaseThread {
            binding_id:state.binding.binding_id, expected_revision:state.binding.revision, turn_id:state.turn_id,
        }).await?;
        self.state_events.publish(ApplicationStateApiV1::ControlCenterV1);
        Ok(())
    }

    pub async fn prepare_end_preview(
        &self,
        session: SessionKey,
    ) -> Result<PreparedSessionEnd, ControlCenterErrorV1> {
        let mut prepared = self
            .session_fact_provider
            .prepare_session_end(session.clone())
            .await
            .map_err(|e| control_error(e.code, e.message))?;
        #[cfg(feature = "codex-control")]
        if let Some(service) = self.codex.get() {
            prepared.preview.codex = service.terminal_end_state(&session).await?;
        }
        let codex_scope = prepared.preview.codex.as_ref().map(|s| {
            (
                &s.binding.owner_host_id,
                &s.binding.endpoint_id,
                &s.binding.thread_id,
                &s.binding.binding_id,
                s.binding.revision,
                &s.turn_id,
            )
        });
        let binding = &prepared.binding;
        let scope = serde_json::to_vec(&(
            &prepared.preview.session,
            &binding.session_id,
            &binding.server_generation,
            binding.created_unix_seconds,
            &binding.managed_marker,
            codex_scope,
        ))
        .expect("typed end scope");
        prepared.preview.confirmation.id = format!("end-{:x}", Sha256::digest(scope));
        if prepared.preview.codex.is_some() {
            prepared.preview.confirmation.message.push_str(" The current Codex task will also be interrupted; its Thread and history will be kept.");
        }
        Ok(prepared)
    }

    pub(super) async fn end_confirmed(
        &self,
        principal: &str,
        request_id: &str,
        target: String,
        reference: String,
        confirmation: String,
    ) -> Result<Option<SessionFact>, ControlCenterErrorV1> {
        let session = session_key(&target, &reference)?;
        let prepared = self.prepare_end_preview(session.clone()).await?;
        if confirmation != prepared.preview.confirmation.id {
            return Err(control_error(
                "confirmation_changed",
                "The original Session or Codex task changed. Review its current state and confirm again.",
            ));
        }
        self.lifecycle
            .mark_ending(&target, &reference)
            .await
            .map_err(|_| {
                control_error(
                    "end_intent_unavailable",
                    "The end intent could not be saved; no work was stopped.",
                )
            })?;
        self.lifecycle
            .request_refresh(session.execution_target_id.clone());
        self.state_events
            .publish(ApplicationStateApiV1::ControlCenterV1);
        #[cfg(feature = "codex-control")]
        if let Some(state) = prepared.preview.codex {
            let service = self.codex.get().expect("prepared Codex owner");
            let intent_id = format!(
                "end-{:x}",
                Sha256::digest(format!("{principal}/{request_id}"))
            );
            service
                .stop_terminal_task(principal, &intent_id, state)
                .await?;
        }
        #[cfg(not(feature = "codex-control"))]
        let _ = (principal, request_id);
        let result = self
            .session_fact_provider
            .apply_session_operation(SessionOperation::Kill {
                session,
                binding: Some(prepared.binding),
            })
            .await
            .map_err(|e| control_error(e.code, e.message));
        self.state_events
            .publish(ApplicationStateApiV1::ControlCenterV1);
        result
    }
}


