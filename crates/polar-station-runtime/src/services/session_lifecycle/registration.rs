//! Resolve a stable terminal locally before a desktop starts using it.
//! Catalog discovery alone never registers an external terminal.
use super::pane_recovery::check;
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Registration {
    Observe,
    StartCodex,
    ResumeBoundShell,
}

impl SessionLifecycle {
    pub(super) async fn register_reference(
        &self,
        client: &TmuxClient,
        target: &str,
        reference: &str,
        snapshot: &TargetObservation,
        mode: Registration,
    ) -> Result<Option<ManagedSessionRecord>> {
        if let Some(record) = self.record_for(target, reference).await {
            return Ok(Some(record));
        }
        let Some(marker) = reference.strip_prefix("station-session-") else {
            return Ok(None);
        };
        let Some(generation) = &snapshot.generation else {
            return Ok(None);
        };
        let id = ManagedSessionId::parse(marker)?;
        // Share the entire first verification through commit across tabs.
        // Never await app-server I/O with the runtime or database locked.
        #[cfg(feature = "codex-control")]
        let _registration =
            if let Some(service) = self.codex.get().and_then(std::sync::Weak::upgrade) {
                use super::super::codex_connections::ConnectionKey;
                let gate = service
                    .connection_attempts
                    .gate(ConnectionKey::Registration(reference.into()))
                    .await;
                let guard = gate.lock_owned().await;
                if let Some(record) = self.record_for(target, reference).await {
                    return Ok(Some(record));
                }
                Some(guard)
            } else {
                None
            };
        let live = snapshot.unique_managed_session(reference);
        let mut binding = None;
        #[cfg(feature = "codex-control")]
        let prior = self.store.pending_codex(target, marker)?;
        #[cfg(not(feature = "codex-control"))]
        let prior: Option<(String, String, String)> = None;
        // A name on a marked Shell alone does not authorize New / Resume
        // to launch an agent there. Require the exact persisted association.
        if mode == Registration::ResumeBoundShell && prior.is_none() {
            return Err(check("Another Session uses this name").into());
        }
        let allow_start = mode == Registration::StartCodex;
        let launch = if let Some(session) = live {
            let expected = Self::binding_from_snapshot(snapshot, None, reference)?
                .ok_or_else(|| check("The terminal identity changed"))?;
            let (seen, pane, _) = client.observe_session_pane(&session.id, None).await?;
            if seen != expected {
                return Err(check("The terminal changed during registration").into());
            }
            binding = Some(seen);
            let mut launch = SessionLaunchSpec::shell(&session.name, Some(&pane.current_path));
            match SessionKind::from_terminal_name(&session.name) {
                Some((SessionKind::ClaudePlane, original)) if prior.is_none() => {
                    if !native_claude::running(
                        client,
                        &pane,
                        SessionKind::ClaudePlane,
                        Some(original),
                    )
                    .await?
                    {
                        return Ok(None);
                    }
                    launch.process = ProcessRestoreSpec::Claude {
                        session_id: original.into(),
                    };
                }
                Some((SessionKind::CodexPlane, thread)) => {
                    if prior.as_ref().is_some_and(|(_, _, id)| id != thread) {
                        return Err(check("The saved and running Codex threads differ").into());
                    }
                    launch = self
                        .verify_original(client, target, thread, prior.as_ref(), allow_start)
                        .await?;
                }
                // The unique marker and live binding identify a Shell even while it runs a program.
                None if prior.is_none() && !pane.dead => {}
                _ if prior.is_some() => {
                    return Err(check(
                        "The terminal no longer identifies its original Codex thread",
                    )
                    .into());
                }
                _ => return Ok(None),
            }
            launch
        } else if let Some((_, _, thread)) = &prior {
            self.verify_original(client, target, thread, prior.as_ref(), allow_start)
                .await?
        } else {
            return Ok(None);
        };
        launch.validate()?;
        let record = ManagedSessionRecord {
            id,
            execution_target_id: ExecutionTargetId::new(target)?,
            launch,
            // A missing terminal has no usable tmux number or creation timestamp.
            runtime_tmux_session_id: StableTmuxSessionId::new(
                binding.as_ref().map_or(reference, |b| &b.session_id),
            )?,
            server_generation: generation.clone(),
            created_unix_seconds: binding.as_ref().map(|b| b.created_unix_seconds),
            status: if binding.is_some() {
                SessionRecoveryStatus::Ready
            } else {
                SessionRecoveryStatus::Manual
            },
            process_completed: false,
        };
        let mut state = self.state.lock().await;
        if let Some(existing) = state.runtime.sessions.iter().find(|r| r.id == id) {
            anyhow::ensure!(
                existing.execution_target_id == record.execution_target_id
                    && existing.launch.process == record.launch.process,
                "The terminal identity changed during registration"
            );
            return Ok(Some(existing.clone()));
        }
        let mut next = state.runtime.clone();
        next.sessions.push(record.clone());
        self.commit_runtime(&mut state, next)?;
        Ok(Some(record))
    }

    #[cfg(feature = "codex-control")]
    pub(super) async fn verify_original(
        &self,
        client: &TmuxClient,
        target: &str,
        thread: &str,
        prior: Option<&(String, String, String)>,
        allow_start: bool,
    ) -> Result<SessionLaunchSpec> {
        let service = self
            .codex
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| check("Codex control is unavailable"))?;
        let name = SessionKind::CodexPlane
            .terminal_name(thread)
            .ok_or_else(|| check("Invalid original Codex thread"))?;
        let mut endpoints = service.catalog_endpoints().await.into_iter().filter(|ep| {
            ep.owner_host_id == service.owner
                && ep.execution_target_id == target
                && prior.is_none_or(|(owner, endpoint, _)| {
                    owner == &ep.owner_host_id && endpoint == &ep.id
                })
        });
        let ep = endpoints
            .next()
            .ok_or_else(|| check("The original Codex endpoint is unavailable"))?;
        if endpoints.next().is_some() {
            return Err(check("Select the original Codex endpoint in New / Resume").into());
        }
        self.verify_codex(client, target, &ep.id, &ep.socket_path, allow_start)
            .await?;
        let server = service
            .endpoint(&ep.id)
            .await
            .map_err(|_| check("The original Codex endpoint disconnected"))?;
        let reply = server
            .request(
                "thread/read",
                serde_json::json!({"threadId":thread,"includeTurns":false}),
            )
            .await
            .map_err(|_| {
                check("Cannot read the original Codex thread. Retry or select it in New / Resume.")
            })?;
        if reply["thread"]["id"].as_str() != Some(thread)
            || !service.catalog_endpoints().await.contains(&ep)
        {
            return Err(check("The original Codex thread or endpoint changed").into());
        }
        let cwd = reply["thread"]["cwd"]
            .as_str()
            .filter(|p| super::super::codex_session::validate_agent_cwd(p).is_ok())
            .ok_or_else(|| check("The original Codex working directory is unavailable"))?;
        let mut launch = SessionLaunchSpec::shell(name, Some(cwd));
        launch.process = ProcessRestoreSpec::CodexAppServer {
            owner_host_id: ep.owner_host_id,
            endpoint_id: ep.id,
            socket_path: ep.socket_path,
            thread_id: thread.into(),
            tui_workspace: false,
        };
        Ok(launch)
    }

    #[cfg(not(feature = "codex-control"))]
    pub(super) async fn verify_original(
        &self,
        _: &TmuxClient,
        _: &str,
        _: &str,
        _: Option<&(String, String, String)>,
        _: bool,
    ) -> Result<SessionLaunchSpec> {
        Err(check("Codex control is unavailable").into())
    }
}

// Only explicit user selections can adopt a terminal from the live catalog.
// The observation is a precondition, never an identity stored in a layout.
impl SessionLifecycle {
    pub(crate) async fn annotate_placements(
        &self,
        rows: &mut [polar_station_protocol::SessionRowProjectionV1],
    ) {
        let saved: std::collections::BTreeSet<_> = self
            .state
            .lock()
            .await
            .runtime
            .sessions
            .iter()
            .map(|record| (record.execution_target_id.to_string(), record.reference()))
            .collect();
        let observations = self.observations.lock().await;
        for row in rows {
            let target = &row.identity.execution_target_id;
            let reference = &row.identity.tmux_session_id;
            if saved.contains(&(target.clone(), reference.clone())) {
                continue;
            }
            let Some(observed) = observations.get(target).filter(|o| o.available) else {
                continue;
            };
            if let Ok(Some(binding)) =
                Self::binding_from_snapshot(&observed.snapshot, None, reference)
            {
                row.registration = Some(polar_station_protocol::SessionReplacementV1 {
                    execution_target_id: target.clone(),
                    tmux_session_id: reference.clone(),
                    server_generation: binding.server_generation,
                    created_unix_seconds: binding.created_unix_seconds,
                });
            }
        }
    }

    pub(crate) async fn prepare_placement(
        &self,
        client: &TmuxClient,
        selected: &polar_station_protocol::SessionReplacementV1,
    ) -> Result<ManagedSessionRecord> {
        let snapshot = TargetObservation::read(client).await?;
        self.register_selected(client, selected, &snapshot, true)
            .await
    }

    pub(super) async fn register_selected(
        &self,
        client: &TmuxClient,
        selected: &polar_station_protocol::SessionReplacementV1,
        snapshot: &TargetObservation,
        allow_claim: bool,
    ) -> Result<ManagedSessionRecord> {
        let target = selected.execution_target_id.as_str();
        let reference = selected.tmux_session_id.as_str();
        let binding = Self::binding_from_snapshot(snapshot, None, reference)?
            .context("The selected terminal disappeared. Refresh Sessions.")?;
        anyhow::ensure!(
            binding.server_generation == selected.server_generation
                && binding.created_unix_seconds == selected.created_unix_seconds,
            "The tmux server or terminal changed. Select the Session again."
        );
        if reference.starts_with("station-session-") {
            return self
                .register_reference(client, target, reference, snapshot, Registration::Observe)
                .await?
                .context("The original Session could not be verified.");
        }
        anyhow::ensure!(
            reference == binding.session_id && reference.starts_with('$'),
            "Select a current terminal in Sessions."
        );
        if let Some(marker) = &binding.managed_marker {
            // Only a retry of this exact adoption may reuse a newly claimed id.
            let record = self
                .record_for(target, &format!("station-session-{marker}"))
                .await
                .context("Terminal ownership changed. Refresh Sessions.")?;
            anyhow::ensure!(
                record.server_generation == selected.server_generation
                    && record.runtime_tmux_session_id.as_str() == reference
                    && record.created_unix_seconds == Some(selected.created_unix_seconds)
                    && record.status == SessionRecoveryStatus::Ready
                    && matches!(record.launch.process, ProcessRestoreSpec::Shell),
                "The terminal changed. Refresh Sessions."
            );
            return Ok(record);
        }
        anyhow::ensure!(allow_claim, "The registered replacement has changed.");
        let terminal = snapshot
            .sessions
            .iter()
            .find(|s| s.id == reference)
            .context("Terminal unavailable")?;
        let (seen, pane, _) = client.observe_session_pane(reference, None).await?;
        anyhow::ensure!(
            seen == binding && !pane.dead,
            "The selected terminal changed."
        );
        let launch = SessionLaunchSpec::shell(
            &terminal.name,
            (!pane.current_path.is_empty()).then_some(&pane.current_path),
        );
        launch.validate()?;
        let record = ManagedSessionRecord {
            id: ManagedSessionId::new(),
            execution_target_id: ExecutionTargetId::new(target)?,
            launch,
            runtime_tmux_session_id: StableTmuxSessionId::new(reference)?,
            server_generation: binding.server_generation.clone(),
            created_unix_seconds: Some(binding.created_unix_seconds),
            status: SessionRecoveryStatus::Ready,
            process_completed: false,
        };
        client
            .claim_shell_session(&binding, &pane, &record.id.to_string())
            .await?;
        self.save_session(record.clone()).await?;
        self.publish_registered_terminal(&record, terminal.clone(), None)
            .await;
        self.request_refresh(record.execution_target_id.clone());
        Ok(record)
    }
}
