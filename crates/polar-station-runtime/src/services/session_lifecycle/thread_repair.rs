//! Bind a live terminal to an existing record without restarting it.
use super::pane_recovery::{check, choice, running};
use super::*;
use polar_station_protocol::TerminalRecoveryActionV1 as Action;

#[derive(Debug)]
pub(crate) struct BindingRepair {
    binding: polar_tmux_core::TmuxSessionBinding,
    pane: polar_station_protocol::TmuxPane,
    record: ManagedSessionRecord,
    observed_name: String,
}

impl BindingRepair {
    pub(crate) async fn apply(
        &self,
        lifecycle: &SessionLifecycle,
        client: &TmuxClient,
    ) -> Result<ManagedSessionRecord> {
        let target = self.record.execution_target_id.as_str();
        let current = lifecycle
            .record_for(target, &self.record.reference())
            .await
            .ok_or_else(|| check("The original session was removed"))?;
        if current.launch != self.record.launch || current.status == SessionRecoveryStatus::Ending {
            return Err(check("The original session changed").into());
        }
        let name = &self.observed_name;
        let marker = current.id.to_string();
        let claim = if matches!(current.launch.process, ProcessRestoreSpec::Shell) {
            let latest = TargetObservation::read(client).await?;
            let resolved = latest
                .resolve_saved(&current)?
                .ok_or_else(|| check("The restored Shell disappeared"))?;
            if resolved.id != self.binding.session_id || resolved.name != *name {
                return Err(check("The restored Shell changed before reconnecting").into());
            }
            if current.status == SessionRecoveryStatus::Ready
                && SessionLifecycle::binding_from_snapshot(
                    &latest,
                    Some(&current),
                    &current.reference(),
                )
                .ok()
                .flatten()
                .is_some_and(|b| {
                    b.session_id == self.binding.session_id
                        && b.created_unix_seconds == self.binding.created_unix_seconds
                        && b.server_generation == self.binding.server_generation
                })
            {
                return Ok(current);
            }
            lifecycle
                .check_shell_repair(&current, &self.binding.server_generation)
                .await?;
            client
                .claim_restored_shell(&self.binding, &self.pane, name, &marker)
                .await
        } else {
            if let ProcessRestoreSpec::Claude { session_id } = &current.launch.process {
                if lifecycle
                    .saved_agent_id(&current.execution_target_id, &current.launch)
                    .await?
                    != Some(current.id)
                {
                    return Err(check("The original Claude registration changed").into());
                }
                verify_claude(client, &self.pane, session_id).await?;
            }
            client
                .claim_unmarked_session(&self.binding, &self.pane, name, &marker)
                .await
        };
        if let Err(error) = claim {
            // A second desktop can have repaired precisely the same association.
            let (now, _, _) = client
                .observe_session_pane(&self.binding.session_id, None)
                .await?;
            let mut expected = self.binding.clone();
            expected.managed_marker = Some(marker);
            if now != expected {
                return Err(error.into());
            }
        }
        let mut saved = current;
        saved.launch.session_name.clone_from(name);
        saved.runtime_tmux_session_id = StableTmuxSessionId::new(&self.binding.session_id)?;
        saved
            .server_generation
            .clone_from(&self.binding.server_generation);
        saved.created_unix_seconds = Some(self.binding.created_unix_seconds);
        saved.status = SessionRecoveryStatus::Ready;
        saved.process_completed = false;
        lifecycle.save_session(saved.clone()).await?;
        Ok(saved)
    }
}

/// One attach attempt only. A peer's marker is never written into our recipe.
#[derive(Debug)]
pub(crate) struct Rejoin {
    saved: ManagedSessionRecord,
    binding: TmuxSessionBinding,
    pane_id: String,
    pid: u32,
}

impl Rejoin {
    /// Recheck the published observation after acquiring the target operation gate.
    pub(crate) async fn finish(
        self,
        lifecycle: &SessionLifecycle,
        transport: Option<&polar_station_protocol::SshTransportGenerationV1>,
    ) -> Result<TmuxSessionBinding> {
        let target = self.saved.execution_target_id.as_str();
        let changed = || check("The Codex terminal changed during reconnect");
        if lifecycle
            .record_for(target, &self.saved.reference())
            .await
            .as_ref()
            != Some(&self.saved)
        {
            return Err(changed().into());
        }
        let observations = lifecycle.observations.lock().await;
        let snapshot = &observations
            .get(target)
            .filter(|o| o.available && o.transport.as_ref() == transport)
            .ok_or_else(changed)?
            .snapshot;
        if snapshot.peer_codex(&self.saved)?.as_ref() != Some(&self.binding)
            || !snapshot.active_codex(&self.binding.session_id, &self.pane_id, self.pid)
        {
            return Err(changed().into());
        }
        Ok(self.binding)
    }
}

impl TargetObservation {
    fn active_codex(&self, session: &str, id: &str, pid: u32) -> bool {
        let mut active = self
            .panes
            .get(session)
            .into_iter()
            .flatten()
            .filter(|pane| pane.window_active && pane.active);
        active
            .next()
            .is_some_and(|pane| !pane.dead && pane.id == id && pane.pid == Some(pid))
            && active.next().is_none()
            && self
                .foreground
                .get(session)
                .is_some_and(|(cmd, dead)| !dead && running(SessionKind::CodexPlane, cmd))
    }

    fn peer_codex(&self, saved: &ManagedSessionRecord) -> Result<Option<TmuxSessionBinding>> {
        let ProcessRestoreSpec::CodexAppServer { thread_id, .. } = &saved.launch.process else {
            return Ok(None);
        };
        if !saved.permits_restart() || self.generation.as_ref() == Some(&saved.server_generation) {
            return Ok(None);
        }
        let Some(session) = self.resolve_saved(saved)? else {
            return Ok(None);
        };
        let Some(marker) = self.markers.get(&session.id).and_then(Option::as_deref) else {
            return Ok(None);
        };
        if marker == saved.id.to_string()
            || SessionKind::from_terminal_name(&session.name)
                != Some((SessionKind::CodexPlane, thread_id.as_str()))
        {
            return Ok(None);
        }
        SessionLifecycle::binding_from_snapshot(self, None, &format!("station-session-{marker}"))
    }
}

impl SessionLifecycle {
    pub(super) async fn rejoin_codex(
        &self,
        client: &TmuxClient,
        saved: &ManagedSessionRecord,
        snapshot: &TargetObservation,
    ) -> Result<Option<Rejoin>> {
        let Some(binding) = snapshot.peer_codex(saved)? else {
            return Ok(None);
        };
        let ProcessRestoreSpec::CodexAppServer {
            thread_id,
            socket_path,
            ..
        } = &saved.launch.process
        else {
            return Ok(None);
        };
        let conflict = || check("Cannot verify the original Codex thread on this terminal");
        let marker = binding.managed_marker.as_deref().ok_or_else(conflict)?;
        let peer_id = ManagedSessionId::parse(marker)?;
        {
            let state = self.state.lock().await;
            if let Some(index) = state.by_id.get(&peer_id) {
                let peer = &state.runtime.sessions[*index];
                if peer.execution_target_id != saved.execution_target_id
                    || peer.status != SessionRecoveryStatus::Ready
                    || peer.server_generation != binding.server_generation
                    || peer.runtime_tmux_session_id.as_str() != binding.session_id
                    || peer.created_unix_seconds != Some(binding.created_unix_seconds)
                    || peer.launch.process != saved.launch.process
                {
                    return Err(conflict().into());
                }
            }
        }
        self.verify_loaded_thread(saved).await?;
        let (seen, pane, _) = client
            .observe_session_pane(&binding.session_id, None)
            .await?;
        let pid = pane.pid.ok_or_else(conflict)?;
        if seen != binding
            || pane.dead
            || !pane.active
            || !running(SessionKind::CodexPlane, &pane.current_command)
            || !snapshot.active_codex(&binding.session_id, &pane.id, pid)
            || foreground_resume(client, &pane.tty, thread_id, Some(socket_path), true).await?
                != b"exact"
        {
            return Err(conflict().into());
        }
        Ok(Some(Rejoin {
            saved: saved.clone(),
            binding,
            pane_id: pane.id,
            pid,
        }))
    }
}

impl SessionLifecycle {
    pub(super) async fn unmarked_shell(
        &self,
        client: &TmuxClient,
        record: &ManagedSessionRecord,
        snapshot: &TargetObservation,
        session: &polar_station_protocol::TmuxSession,
    ) -> Result<BindingRepair> {
        let generation = snapshot
            .generation
            .as_deref()
            .context("Missing tmux server")?;
        self.check_shell_repair(record, generation).await?;
        let (binding, pane, _) = client.observe_session_pane(&session.id, None).await?;
        if binding.managed_marker.is_some()
            || binding.server_generation != generation
            || Some(binding.created_unix_seconds) != session.created_unix_seconds
            || pane.dead
        {
            return Err(check("The restored Shell changed or exited").into());
        }
        Ok(BindingRepair {
            binding,
            pane,
            record: record.clone(),
            observed_name: session.name.clone(),
        })
    }

    pub(super) async fn unmarked_thread(
        &self,
        client: &TmuxClient,
        record: &ManagedSessionRecord,
        snapshot: &TargetObservation,
        session: &polar_station_protocol::TmuxSession,
        confirmed: bool,
    ) -> Result<BindingRepair> {
        let kind = SessionKind::from_restore_spec(&record.launch.process);
        let thread_id = record
            .launch
            .process
            .original_agent_id()
            .context("Missing conversation ID")?;
        let name = &session.name;
        if matches!(
            record.status,
            SessionRecoveryStatus::Ending | SessionRecoveryStatus::Ended
        ) || SessionKind::from_terminal_name(name) != Some((kind, thread_id))
            || snapshot
                .markers
                .values()
                .any(|m| m.as_deref() == Some(&record.id.to_string()))
            || snapshot.panes.get(&session.id).map_or(0, Vec::len) != 1
        {
            return Err(check("Cannot identify a unique terminal for this conversation").into());
        }
        let (binding, pane, _) = client.observe_session_pane(&session.id, None).await?;
        if binding.managed_marker.is_some()
            || Some(binding.server_generation.as_str()) != snapshot.generation.as_deref()
            || Some(binding.created_unix_seconds) != session.created_unix_seconds
            || pane.dead
            || !(running(kind, &pane.current_command)
                || native_claude::candidate(kind, &pane.current_command))
        {
            return Err(check("The original terminal changed").into());
        }
        match &record.launch.process {
            ProcessRestoreSpec::Claude { .. } => {
                verify_claude(client, &pane, thread_id).await?;
            }
            ProcessRestoreSpec::CodexAppServer { socket_path, .. } => {
                self.verify_loaded_thread(record).await?;
                let evidence =
                    foreground_resume(client, &pane.tty, thread_id, Some(socket_path), false)
                        .await?;
                match evidence.as_slice() {
                    b"exact" => (),
                    b"last" if confirmed => (),
                    b"last" => {
                        return Err(choice(
                            Action::ConfirmThread,
                            "Codex used --last. Is this the open thread?",
                        )
                        .into())
                    }
                    b"different" => {
                        return Err(check(
                            "This terminal was started with another Codex thread or endpoint",
                        )
                        .into())
                    }
                    _ => return Err(check("Cannot verify which Codex thread is running").into()),
                }
            }
            _ => return Err(check("The original Codex endpoint is unavailable").into()),
        }
        Ok(BindingRepair {
            binding,
            pane,
            record: record.clone(),
            observed_name: session.name.clone(),
        })
    }

    #[cfg(feature = "codex-control")]
    async fn verify_loaded_thread(&self, record: &ManagedSessionRecord) -> Result<()> {
        let ProcessRestoreSpec::CodexAppServer {
            endpoint_id,
            owner_host_id,
            thread_id,
            socket_path,
            ..
        } = &record.launch.process
        else {
            anyhow::bail!("Not a Codex endpoint")
        };
        let service = self
            .codex
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| check("Codex control is unavailable"))?;
        if &service.owner != owner_host_id
            || !service.catalog_endpoints().await.iter().any(|ep| {
                &ep.id == endpoint_id
                    && &ep.owner_host_id == owner_host_id
                    && &ep.socket_path == socket_path
                    && ep.execution_target_id == record.execution_target_id.as_str()
            })
        {
            return Err(check("The original Codex endpoint changed").into());
        }
        let server = service
            .endpoint(endpoint_id)
            .await
            .map_err(|_| check("The original Codex app-server is unavailable"))?;
        let loaded =
            crate::services::codex_control::CodexControlService::is_loaded(&server, thread_id)
                .await
                .map_err(|_| check("Cannot check the original Codex thread"))?;
        if !loaded {
            return Err(check("The original thread is not loaded on this Codex app-server").into());
        }
        Ok(())
    }
    #[cfg(not(feature = "codex-control"))]
    async fn verify_loaded_thread(&self, _: &ManagedSessionRecord) -> Result<()> {
        Err(check("Codex control is unavailable").into())
    }
}

async fn verify_claude(
    client: &TmuxClient,
    pane: &polar_station_protocol::TmuxPane,
    original: &str,
) -> Result<()> {
    if native_claude::candidate(SessionKind::ClaudePlane, &pane.current_command) {
        return native_claude::verify(client, pane.pid, &pane.current_command, original).await;
    }
    match foreground_resume(client, &pane.tty, original, None, false)
        .await?
        .as_slice()
    {
        b"exact" => Ok(()),
        b"different" => {
            Err(check("This terminal was started with another Claude Session ID").into())
        }
        _ => Err(check("Cannot verify the original Claude Session ID").into()),
    }
}

/// Check only this terminal's foreground process group. Do not transmit argv
/// (which can include prompts or credentials) over SSH or put it in logs.
async fn foreground_resume(
    client: &TmuxClient,
    tty: &str,
    thread: &str,
    socket: Option<&str>,
    exact_remote: bool,
) -> Result<Vec<u8>> {
    anyhow::ensure!(
        tty.starts_with("/dev/") && tty.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'/'),
        "invalid tty"
    );
    let agent = if socket.is_some() { "codex" } else { "claude" };
    let socket = socket.unwrap_or_default();
    let script = format!("export station_agent={agent} station_exact_remote={exact_remote} station_native=''; station_thread={}; station_socket={}; station_tty={}; export station_thread station_socket\n{}",
        shell_quote(thread),shell_quote(&format!("unix://{socket}")),shell_quote(tty),include_str!("foreground_thread.sh"));
    crate::services::target_directory::client_output(client, &script)
        .await
        .map_err(|_| check("Cannot check the foreground conversation process").into())
}
