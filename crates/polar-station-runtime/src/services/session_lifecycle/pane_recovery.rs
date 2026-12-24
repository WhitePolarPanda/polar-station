//! A terminal may observe an original job, but only an explicit action may run it.
use super::*;
use polar_station_protocol::TerminalRecoveryActionV1 as Action;

#[derive(Debug, Clone)]
pub(crate) enum Recheck {
    Tmux,
    Codex(String),
    Session(String),
}

#[derive(Debug)]
pub(crate) struct Choice {
    pub action: Option<Action>,
    pub message: &'static str,
    pub repair: Option<Box<super::thread_repair::BindingRepair>>,
}
impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}
impl std::error::Error for Choice {}
pub(super) fn choice(action: Action, message: &'static str) -> Choice {
    Choice {
        action: Some(action),
        message,
        repair: None,
    }
}
pub(super) fn check(message: &'static str) -> Choice {
    Choice {
        action: None,
        message,
        repair: None,
    }
}

pub(super) fn shell(cmd: &str) -> bool {
    matches!(cmd, "bash" | "zsh" | "sh" | "ksh" | "dash" | "fish")
}
pub(super) fn running(kind: SessionKind, cmd: &str) -> bool {
    match kind {
        SessionKind::CodexPlane => cmd == "codex" || cmd.starts_with("codex-"),
        SessionKind::ClaudePlane => cmd == "claude" || cmd.starts_with("claude-"),
        _ => false,
    }
}

impl TargetObservation {
    fn running_presentation(
        &self,
        record: &ManagedSessionRecord,
        session: &polar_station_protocol::TmuxSession,
    ) -> bool {
        record.status == SessionRecoveryStatus::Ready
            && self.generation.as_deref() == Some(record.server_generation.as_str())
            && self.markers.get(&session.id).and_then(Option::as_deref)
                == Some(record.id.to_string().as_str())
            && self.foreground.get(&session.id).is_some_and(|(cmd, dead)| {
                matches!(
                    recovery::foreground(
                        SessionKind::from_restore_spec(&record.launch.process),
                        cmd,
                        *dead
                    ),
                    Ok(recovery::Foreground::Running)
                )
            })
    }

    // Resolve uniqueness on the full index first. Only the selected terminal
    // can cross an await for registration or recovery. Never retain the target.
    fn for_pane(&self, session: Option<&polar_station_protocol::TmuxSession>) -> Self {
        let mut selected = Self {
            generation: self.generation.clone(),
            ..Self::default()
        };
        if let Some(session) = session {
            let id = &session.id;
            if let Some(value) = self.foreground.get(id) {
                selected.foreground.insert(id.clone(), value.clone());
            }
            if let Some(panes) = self.panes.get(id) {
                selected.panes.insert(id.clone(), panes.clone());
            }
            selected.index_session(session.clone(), self.markers.get(id).cloned().flatten());
        }
        selected
    }
}

impl SessionLifecycle {
    /// Read the same indexed observation used by desktop attach. A list refresh
    /// must never query a terminal, the app-server or the history database.
    #[cfg(feature = "codex-control")]
    pub(in crate::services) async fn live_codex_presentations(
        &self,
        records: &[ManagedSessionRecord],
    ) -> BTreeMap<(String, String, String), Vec<polar_station_protocol::SessionIdentityV1>> {
        let observations = self.observations.lock().await;
        let mut result = BTreeMap::<_, Vec<_>>::new();
        for record in records {
            if record.status != SessionRecoveryStatus::Ready || record.process_completed {
                continue;
            }
            let Some(key) = codex_key(&record.launch.process) else {
                continue;
            };
            let target = record.execution_target_id.as_str();
            let Some(observed) = observations.get(target).filter(|o| o.available) else {
                continue;
            };
            let snapshot = &observed.snapshot;
            if let Ok(Some(session)) = snapshot.resolve_saved(record) {
                if snapshot.running_presentation(record, session) {
                    result.entry(key).or_default().push(
                        polar_station_protocol::SessionIdentityV1 {
                            execution_target_id: target.to_owned(),
                            tmux_session_id: record.reference(),
                        },
                    );
                }
            }
        }
        result
    }

    pub(super) async fn saved_agent_id(
        &self,
        target: &ExecutionTargetId,
        launch: &SessionLaunchSpec,
    ) -> Result<Option<ManagedSessionId>> {
        let Some(key) = Original::of(&launch.process) else {
            return Ok(None);
        };
        self.saved_original(target.as_str(), key, None).await
    }

    #[cfg(feature = "codex-control")]
    pub(in crate::services) async fn saved_codex_id(
        &self,
        target: &str,
        owner: &str,
        endpoint: &str,
        thread: &str,
        socket: &str,
    ) -> Result<Option<ManagedSessionId>> {
        self.saved_original(
            target,
            Original::Codex(owner, endpoint, thread),
            Some(socket),
        )
        .await
    }

    async fn saved_original(
        &self,
        target: &str,
        key: Original<'_>,
        socket: Option<&str>,
    ) -> Result<Option<ManagedSessionId>> {
        let state = self.state.lock().await;
        let mut matches = state.runtime.sessions.iter().filter(|r| {
            r.execution_target_id.as_str() == target
                && Original::of(&r.launch.process).as_ref() == Some(&key)
                && !(matches!(key, Original::Codex(..)) && r.status == SessionRecoveryStatus::Ended)
                && r.status != SessionRecoveryStatus::Ending
        });
        let first = matches.next();
        if let (Some(record), Some(socket)) = (first, socket) {
            anyhow::ensure!(
                matches!(&record.launch.process,
                ProcessRestoreSpec::CodexAppServer { socket_path, .. } if socket_path == socket),
                "The original Codex endpoint changed"
            );
        }
        anyhow::ensure!(
            matches.next().is_none(),
            "Multiple registrations match the original conversation"
        );
        Ok(first.map(|record| record.id))
    }

    pub(super) async fn ensure_agent(
        &self,
        client: &TmuxClient,
        session: &str,
        launch: &SessionLaunchSpec,
        id: ManagedSessionId,
        command: Option<&str>,
    ) -> Result<(TmuxSessionBinding, String)> {
        let kind = SessionKind::from_restore_spec(&launch.process);
        let marker = id.to_string();
        let (bound, pane, _) = client.observe_session_pane(session, None).await?;
        if native_claude::running(client, &pane, kind, launch.process.original_agent_id()).await? {
            return Ok((bound, pane.current_command));
        }
        let state = recovery::foreground(kind, &pane.current_command, pane.dead)?;
        if state == recovery::Foreground::IdleShell
            && bound.managed_marker.as_ref().is_none_or(|m| m == &marker)
        {
            anyhow::ensure!(
                SessionKind::from_terminal_name(&launch.session_name)
                    == launch.process.original_agent_id().map(|id| (kind, id)),
                "Unverified shell. The original work was preserved"
            );
            client
                .open_agent_window(
                    &bound,
                    &pane,
                    &launch.session_name,
                    &marker,
                    launch
                        .working_directory
                        .as_deref()
                        .unwrap_or(&pane.current_path),
                    command.context("Missing launch command")?,
                )
                .await?;
        }
        wait_agent(client, session, kind, launch.process.original_agent_id()).await
    }

    pub(crate) fn check_desktop_reference(reference: &str) -> Result<()> {
        let marker = reference.strip_prefix("station-session-").ok_or_else(|| {
            check(
                "This Pane only has an old tmux number. Select the original Session to reconnect.",
            )
        })?;
        ManagedSessionId::parse(marker).map_err(|_| {
            check("Invalid saved Session ID. Select the original Session to reconnect.")
        })?;
        Ok(())
    }

    pub(crate) async fn inspect_pane(
        &self,
        client: &TmuxClient,
        target: &str,
        reference: &str,
        transport: Option<&polar_station_protocol::SshTransportGenerationV1>,
    ) -> Result<Option<super::thread_repair::Rejoin>> {
        Self::check_desktop_reference(reference)?;
        let mut record = self.record_for(target, reference).await;
        if record.is_none() {
            let snapshot = self
                .observations
                .lock()
                .await
                .get(target)
                .filter(|o| o.available && o.transport.as_ref() == transport)
                .map(|o| {
                    o.snapshot
                        .for_pane(o.snapshot.unique_managed_session(reference))
                });
            if let Some(snapshot) = snapshot {
                if snapshot.generation.is_none() {
                    return Err(choice(Action::StartTmux, "tmux server is stopped").into());
                }
                record = self
                    .register_reference(client, target, reference, &snapshot, Registration::Observe)
                    .await?;
            }
        }
        if record.is_none() {
            return Err(check("No terminal registration for this Pane on this host. Select the original Session to reconnect.").into());
        }
        let snapshot = {
            let observations = self.observations.lock().await;
            let Some(o) = observations
                .get(target)
                .filter(|o| o.available && o.transport.as_ref() == transport)
            else {
                return Ok(None);
            };
            let snapshot = &o.snapshot;
            let registered = record.as_ref().expect("checked registration");
            let session = snapshot.resolve_saved(registered)?;
            if let Some(session) = session {
                // A live, owned terminal needs no owned snapshot and no repair I/O.
                if snapshot.running_presentation(registered, session) {
                    return Ok(None);
                }
            }
            // Do not lose marker ambiguity when narrowing to the selected pane.
            if let Some(candidate) = session {
                if let Some(marker) = snapshot
                    .markers
                    .get(&candidate.id)
                    .and_then(Option::as_deref)
                {
                    if snapshot.marker_hits(marker).take(2).count() != 1 {
                        return Err(check("Multiple terminals share this Session marker").into());
                    }
                }
            }
            snapshot.for_pane(session)
        };
        if let Some(record) = &record {
            if let Some(proof) = self.rejoin_codex(client, record, &snapshot).await? {
                return Ok(Some(proof));
            }
        }
        match self
            .recovery_choice(client, target, record.as_ref(), &snapshot, false)
            .await?
        {
            None => Ok(None),
            Some(repair) => {
                // Finish the guarded write outside the observation's read lock.
                let mut reconnect = check("Reconnecting to the original Session");
                reconnect.repair = Some(repair);
                Err(reconnect.into())
            }
        }
    }

    pub(super) async fn recovery_choice(
        &self,
        client: &TmuxClient,
        target: &str,
        record: Option<&ManagedSessionRecord>,
        snapshot: &TargetObservation,
        confirm_thread: bool,
    ) -> Result<Option<Box<super::thread_repair::BindingRepair>>> {
        if snapshot.generation.is_none() {
            return Err(choice(Action::StartTmux, "tmux server is stopped").into());
        }
        let Some(record) = record else {
            return Err(check(
                "Original Session details are missing. Use New / Resume to select it.",
            )
            .into());
        };
        if record.execution_target_id.as_str() != target {
            return Err(check("The Session belongs to a different target").into());
        }
        let launch = &record.launch;
        let kind = SessionKind::from_restore_spec(&launch.process);
        if record.status == SessionRecoveryStatus::Ending {
            return Err(check("Waiting for End Session to finish").into());
        }
        let existing = snapshot.resolve_saved(record)?;
        if let Some(session) = existing {
            let marker = snapshot.markers.get(&session.id).and_then(Option::as_deref);
            let owned = marker == Some(&record.id.to_string());
            if marker.is_none() && matches!(launch.process, ProcessRestoreSpec::Shell) {
                let repair = self
                    .unmarked_shell(client, record, snapshot, session)
                    .await?;
                return Ok(Some(Box::new(repair)));
            }
            let dedicated = SessionKind::from_terminal_name(&session.name)
                .is_some_and(|(k, id)| k == kind && Some(id) == launch.process.original_agent_id());
            if !owned && (marker.is_some() || !dedicated) {
                return Err(check("Another Session uses this name").into());
            }
            let (command, dead) = snapshot
                .foreground
                .get(&session.id)
                .ok_or_else(|| check("Cannot verify the active terminal"))?;
            match recovery::foreground(kind, command, *dead)? {
                recovery::Foreground::Running if owned => return Ok(None),
                recovery::Foreground::VerifyClaude if owned => {
                    let original = launch.process.original_agent_id().context("Missing Claude identity")?;
                    snapshot.verify_native(client, &session.id, command, original).await?;
                    return Ok(None);
                }
                recovery::Foreground::Running | recovery::Foreground::VerifyClaude => {
                    let repair = self
                        .unmarked_thread(client, record, snapshot, session, confirm_thread)
                        .await?;
                    return Ok(Some(Box::new(repair)));
                }
                recovery::Foreground::IdleShell
                    if snapshot.panes.get(&session.id).map_or(0, Vec::len) != 1 =>
                {
                    return Err(check("Another program is using this terminal").into());
                }
                _ => {}
            }
        }
        if matches!(launch.process, ProcessRestoreSpec::CodexForwardedCli { .. }) {
            return Err(check(
                "The temporary SSH forward ended. Reopen the thread in New / Resume.",
            )
            .into());
        }
        if let ProcessRestoreSpec::CodexAppServer {
            endpoint_id,
            socket_path,
            ..
        } = &launch.process
        {
            self.verify_codex(client, target, endpoint_id, socket_path, false)
                .await?;
        }
        let message = match (existing, kind) {
            (None, _) => "tmux Session is missing",
            (_, SessionKind::CodexPlane) => "Codex CLI is not running",
            (_, SessionKind::ClaudePlane) => "Claude CLI is not running",
            _ => "The terminal process has ended",
        };
        Err(choice(Action::Resume, message).into())
    }

    pub(super) async fn prepare_terminal_profile(&self, process: &ProcessRestoreSpec) -> Result<()> {
        #[cfg(feature = "codex-control")]
        if let ProcessRestoreSpec::CodexAppServer { owner_host_id, endpoint_id, thread_id, .. } = process
        {
            let Some(service) = self.codex.get().and_then(std::sync::Weak::upgrade) else {
                return Ok(());
            };
            service.prepare_profile_terminal(owner_host_id,endpoint_id,thread_id).await
                .map_err(|code| anyhow::anyhow!("Cannot restore the saved Codex Profile for {thread_id} ({code}). Check the original Host configuration and retry."))?;
        }
        #[cfg(not(feature = "codex-control"))]
        let _ = process;
        Ok(())
    }

    #[cfg(feature = "codex-control")]
    pub(super) async fn verify_codex(
        &self,
        client: &TmuxClient,
        target: &str,
        id: &str,
        socket: &str,
        start: bool,
    ) -> Result<()> {
        let service = self
            .codex
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| check("Codex control is unavailable"))?;
        let endpoint = service
            .catalog_endpoints()
            .await
            .into_iter()
            .find(|ep| {
                ep.id == id
                    && ep.execution_target_id == target
                    && ep.socket_path == socket
                    && ep.owner_host_id == service.owner
            })
            .ok_or_else(|| check("The original Codex endpoint is unavailable"))?;
        if service.endpoint(&endpoint.id).await.is_ok() {
            return Ok(());
        }
        if service.discover_account_endpoint(target).await.as_deref() != Some(id) {
            return Err(check("The configured Codex app-server is unreachable").into());
        }
        if !start {
            let probe = format!(
                "if test -S {}; then printf present; else printf absent; fi",
                shell_quote(socket)
            );
            let output = super::super::target_directory::client_output(client, &probe).await?;
            if output != b"absent" {
                return Err(check("Codex app-server did not complete its handshake").into());
            }
            return Err(choice(Action::StartCodex, "Codex app-server is stopped").into());
        }
        if target == "local" {
            service
                .connect_or_start_local(id)
                .await
                .map_err(|_| check("Codex app-server startup failed"))?;
        } else {
            let script = format!(
                "{}\n{}\nstation_start_codex_daemon",
                super::super::target_tools::CODEX_RESOLVE,
                super::super::target_tools::START_CODEX_DAEMON
            );
            super::super::target_directory::client_output(client, &script).await?;
            service
                .endpoint(id)
                .await
                .map_err(|_| check("Codex app-server did not connect after startup"))?;
        }
        Ok(())
    }
    #[cfg(not(feature = "codex-control"))]
    pub(super) async fn verify_codex(
        &self,
        _: &TmuxClient,
        _: &str,
        _: &str,
        _: &str,
        _: bool,
    ) -> Result<()> {
        Err(check("Codex control is unavailable").into())
    }

    pub(crate) async fn recover_pane(
        &self,
        client: &TmuxClient,
        target: &str,
        reference: &str,
        action: Action,
    ) -> Result<()> {
        let observed = TargetObservation::read(client).await?;
        let record = if let Some(existing) = self.record_for(target, reference).await {
            Some(existing)
        } else {
            let registered = self
                .register_reference(
                    client,
                    target,
                    reference,
                    &observed,
                    if action == Action::StartCodex {
                        Registration::StartCodex
                    } else {
                        Registration::Observe
                    },
                )
                .await?;
            if action == Action::StartCodex
                && registered.as_ref().is_some_and(|r| {
                    matches!(r.launch.process, ProcessRestoreSpec::CodexAppServer { .. })
                })
            {
                return Ok(());
            }
            registered
        };
        // A concurrent recovery on another Host may have won since the prompt.
        // Attach will reverify the live foreground. Never launch or claim it here.
        if let (Action::Resume, Some(saved)) = (action, &record) {
            if self.rejoin_codex(client, saved, &observed).await?.is_some() {
                return Ok(());
            }
        }
        match self
            .recovery_choice(
                client,
                target,
                record.as_ref(),
                &observed,
                action == Action::ConfirmThread,
            )
            .await
        {
            Ok(None) => return Ok(()),
            Ok(Some(repair)) => return repair.apply(self, client).await.map(|_| ()),
            Err(error) if error.downcast_ref::<Choice>().and_then(|c| c.action) == Some(action) => {
            }
            Err(error) => return Err(error),
        }
        match action {
            Action::ConfirmThread => return Err(check("Cannot confirm this Codex thread").into()),
            Action::StartTmux => client.start_empty_server().await?,
            Action::StartCodex => {
                let record = record.context("missing session")?;
                if let ProcessRestoreSpec::CodexAppServer {
                    endpoint_id,
                    socket_path,
                    ..
                } = &record.launch.process
                {
                    self.verify_codex(client, target, endpoint_id, socket_path, true)
                        .await?;
                }
            }
            Action::Resume => {
                let mut record = record.context("missing recipe")?;
                record.launch.validate()?;
                self.prepare_terminal_profile(&record.launch.process)
                    .await?;
                let claim =
                    super::shared_recovery::ClaimedRecovery::for_record(client, &record).await?;
                let launch = &record.launch;
                let command = restore_command(&launch.process);
                let kind = SessionKind::from_restore_spec(&launch.process);
                let marker = record.id.to_string();
                let existing = observed.resolve_saved(&record)?;
                if let Some(session) = existing {
                    let (binding, pane, _) = client.observe_session_pane(&session.id, None).await?;
                    anyhow::ensure!(
                        binding.server_generation
                            == observed.generation.as_deref().unwrap_or_default()
                            && session.created_unix_seconds == Some(binding.created_unix_seconds)
                            && binding.managed_marker
                                == observed.markers.get(&session.id).cloned().flatten(),
                        "Session changed"
                    );
                    let dir = launch
                        .working_directory
                        .as_deref()
                        .unwrap_or(&pane.current_path);
                    if pane.dead {
                        anyhow::ensure!(
                            binding.managed_marker.as_deref() == Some(&marker),
                            "Unknown dead terminal"
                        );
                        client
                            .respawn_bound_pane(
                                &binding,
                                &pane,
                                dir,
                                command.as_deref().unwrap_or("exec \"$SHELL\""),
                            )
                            .await?;
                    } else {
                        client
                            .open_agent_window(
                                &binding,
                                &pane,
                                &session.name,
                                &marker,
                                dir,
                                command.as_deref().context("agent command missing")?,
                            )
                            .await?;
                    }
                    record.runtime_tmux_session_id = StableTmuxSessionId::new(&session.id)?;
                    record.created_unix_seconds = session.created_unix_seconds;
                } else {
                    if let Some(command) = command.as_deref().filter(|_| claim.is_some()) {
                        let input = polar_tmux_core::TmuxCommandRestore {
                            name: &launch.session_name,
                            directory: launch.working_directory.as_deref(),
                            command,
                            marker: &marker,
                        };
                        let binding = client
                            .restore_agents(&[input], observed.generation.as_deref())
                            .await?
                            .pop()
                            .context("No Agent acknowledgement")?;
                        record.runtime_tmux_session_id =
                            StableTmuxSessionId::new(binding.session_id)?;
                        record.created_unix_seconds = Some(binding.created_unix_seconds);
                    } else {
                        let session = client
                            .create_managed_session(
                                &launch.session_name,
                                launch.working_directory.as_deref(),
                                command.as_deref(),
                                &marker,
                            )
                            .await?;
                        record.runtime_tmux_session_id = StableTmuxSessionId::new(session.id)?;
                        record.created_unix_seconds = session.created_unix_seconds;
                    }
                }
                let id = record.runtime_tmux_session_id.as_str();
                record.server_generation = observed.generation.context("Server stopped")?;
                record.status = SessionRecoveryStatus::Ready;
                record.process_completed = false;
                if launch.process.original_agent_id().is_some() {
                    wait_agent(client, id, kind, launch.process.original_agent_id()).await?;
                }
                let (binding, pane, _) = client.observe_session_pane(id, None).await?;
                anyhow::ensure!(
                    !pane.dead
                        && binding.server_generation == record.server_generation
                        && binding.managed_marker.as_deref() == Some(&marker)
                        && Some(binding.created_unix_seconds) == record.created_unix_seconds,
                    "Original session changed"
                );
                if let Some(claim) = claim {
                    claim.finish(client, &record).await?;
                }
                self.save_session(record.clone()).await?;
            }
        }
        Ok(())
    }
}

pub(super) const START_FAILED: &str =
    "The agent CLI did not start. Check its installation and working directory.";

pub(super) async fn wait_agent(
    client: &TmuxClient,
    session: &str,
    kind: SessionKind,
    original: Option<&str>,
) -> Result<(TmuxSessionBinding, String)> {
    for delay in [0, 40, 80, 160, 320, 640, 1000] {
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        let (binding, pane, _) = client.observe_session_pane(session, None).await?;
        if pane.dead {
            break;
        }
        if native_claude::running(client, &pane, kind, original).await? {
            return Ok((binding, pane.current_command));
        }
    }
    Err(check(START_FAILED).into())
}
