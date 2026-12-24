//! Native change reconciliation and read-only publication of the Session catalog.
use super::{
    ExecutionTarget, ManagedSessionId, RefreshScope, SessionKind, SessionLifecycle,
    SessionRecoveryStatus, TargetObservation,
};
use polar_station_protocol::SshTransportGenerationV1;
use polar_station_session::{
    InputResolution, PaneView, ResolveInput, SessionReference, SessionView,
};

impl SessionLifecycle {
    /// The one-shot IPC reader has no feed. Join only admitted local work, never
    /// start a refresh or hold an operation gate. The caller bounds this wait.
    pub async fn wait_for_local_catalog(&self) {
        loop {
            let published = self.observation_published.notified();
            tokio::pin!(published);
            published.as_mut().enable();
            let running = matches!(
                self.refreshes
                    .lock()
                    .expect("Session refresh lock")
                    .get("local"),
                Some(super::RefreshAdmission::Running { .. })
            );
            if !running || matches!(self.observation_status("local").await, Some((false, _))) {
                return;
            }
            // Publication precedes monitor setup. An invalidation during setup
            // can require another pass before the catalog accepts references.
            published.await;
        }
    }

    /// Native control clients cannot see detached splits in unlinked windows.
    /// Snapshot reads, redraws and feed callbacks never enter this path.
    pub(in crate::services) async fn sessions_visible(
        &self,
        targets: &crate::target_registry::TargetRegistry,
        ssh: &crate::ssh_connection_manager::SshConnectionManager,
    ) {
        let available: Vec<_> = self
            .observations
            .lock()
            .await
            .iter()
            .filter(|(_, o)| o.available)
            .map(|(id, o)| (id.clone(), o.target_revision, o.transport.clone()))
            .collect();
        for (id, revision, transport) in available {
            let Some(target) = targets.get(&id) else {
                continue;
            };
            if revision != Some(target.configuration_revision())
                || (target.ssh_destination().is_some() && transport.is_none())
                || transport != ssh.transport_generation(&id).await
            {
                continue;
            }
            self.inspect_structure(&id, false);
        }
    }

    pub(in crate::services) fn inspect_structure(&self, target: &str, invalidate: bool) {
        if let Ok(id) = super::ExecutionTargetId::new(target) {
            self.admit_refresh(id, invalidate, RefreshScope::Structure);
        }
    }

    pub(in crate::services) async fn structure_event(
        &self,
        target: &str,
        transport: Option<&SshTransportGenerationV1>,
        server: Option<&str>,
        event: polar_tmux_core::TmuxControlEvent,
    ) {
        use polar_tmux_core::{TmuxControlEvent as Event, TmuxControlLifecycleEvent as Change};
        let observations = self.observations.lock().await;
        let Some(current) = observations.get(target) else {
            return;
        };
        let snapshot = &current.snapshot;
        if current.transport.as_ref() != transport || snapshot.generation.as_deref() != server {
            return;
        }
        let scope = match event {
            Event::Exit | Event::CommandFailed => RefreshScope::Full,
            Event::Lifecycle(
                Change::SessionRenamed {
                    session_id: Some(id),
                    ..
                }
                | Change::SessionWindowChanged { session_id: id, .. },
            ) => RefreshScope::Sessions([id].into()),
            Event::Lifecycle(
                Change::WindowPaneChanged { window_id, .. }
                | Change::WindowClosed { window_id }
                | Change::UnlinkedWindowClosed { window_id },
            ) => snapshot
                .window_sessions
                .get(&window_id)
                .cloned()
                .map_or(RefreshScope::Structure, RefreshScope::Sessions),
            Event::WindowGeometry {
                window_id,
                pane_ids,
                ..
            } => {
                if let Some(ids) = snapshot.window_sessions.get(&window_id) {
                    if ids.iter().all(|id| {
                        snapshot
                            .panes
                            .get(id)
                            .into_iter()
                            .flatten()
                            .filter(|p| p.window_id == window_id)
                            .map(|p| &p.id)
                            .eq(pane_ids.iter())
                    }) {
                        return;
                    }
                    RefreshScope::Sessions(ids.clone())
                } else {
                    RefreshScope::Structure
                }
            }
            Event::Lifecycle(
                Change::SessionsChanged
                | Change::SessionRenamed { .. }
                | Change::UnlinkedWindowAdded { .. }
                | Change::WindowAdded { .. },
            ) => RefreshScope::Structure,
            Event::Lifecycle(Change::ClientChanged { .. }) => RefreshScope::Clients,
            _ => return,
        };
        if let Ok(id) = super::ExecutionTargetId::new(target) {
            self.admit_refresh(id, true, scope);
        }
    }

    /// A narrow read may replace only the exact members of the published server.
    /// A changed server or conflicting identity requires one verified baseline.
    pub(super) async fn read_scope(
        &self,
        client: &polar_tmux_core::TmuxClient,
        target: &str,
        revision: u64,
        transport: Option<&SshTransportGenerationV1>,
        scope: RefreshScope,
        ssh: &crate::ssh_connection_manager::SshConnectionManager,
    ) -> anyhow::Result<Option<TargetObservation>> {
        let full = || async { TargetObservation::read(client).await.map(Some) };
        let valid = |o: &super::ObservedTarget| {
            o.available && o.transport.as_ref() == transport && o.target_revision == Some(revision)
        };
        let mut clients = None;
        let mut membership = None;
        let ids = match scope {
            RefreshScope::Full => return full().await,
            RefreshScope::Sessions(ids) => ids,
            RefreshScope::Clients => {
                clients = Some(client.list_clients().await?);
                Default::default()
            }
            RefreshScope::Structure => {
                let mut check = client.observe_session_structure().await?;
                let changes = self
                    .observations
                    .lock()
                    .await
                    .get(target)
                    .filter(|o| valid(o))
                    .and_then(|o| {
                        let old = &o.snapshot;
                        let ids = old.changed_sessions(&check)?;
                        if old.sessions.len() != check.sessions.len()
                            || check
                                .sessions
                                .iter()
                                .any(|(s, _)| !old.by_id.contains_key(&s.id))
                        {
                            membership = Some(std::mem::take(&mut check.sessions));
                        }
                        Some(ids)
                    });
                let Some(ids) = changes else {
                    return full().await;
                };
                clients = Some(check.clients);
                ids
            }
        };
        if ids.len() > 64 {
            return full().await;
        }
        let patch = if ids.is_empty() {
            None
        } else {
            match client.observe_selected_sessions(&ids).await {
                Ok(batch) => Some(batch),
                Err(error)
                    if matches!(
                        error.kind(),
                        polar_tmux_core::TmuxErrorKind::TargetNotFound
                            | polar_tmux_core::TmuxErrorKind::NoServer
                    ) =>
                {
                    return full().await
                }
                Err(error) => return Err(error.into()),
            }
        };
        anyhow::ensure!(
            ssh.transport_generation(target).await.as_ref() == transport,
            "Session transport changed during check"
        );
        let mut observations = self.observations.lock().await;
        let Some(observed) = observations.get_mut(target).filter(|o| valid(o)) else {
            drop(observations);
            return full().await;
        };
        let previous = &mut observed.snapshot;
        if let Some(members) = membership {
            // The compact listing establishes membership, not writable Pane
            // proofs. Reuse only retained identities and require exact proof
            // for every new or changed Session before publication.
            let mut next = TargetObservation {
                generation: previous.generation.clone(),
                clients: clients.unwrap_or_default(),
                ..Default::default()
            };
            for (session, marker) in members {
                if !ids.contains(&session.id) {
                    next.panes
                        .insert(session.id.clone(), previous.panes[&session.id].clone());
                    next.foreground
                        .insert(session.id.clone(), previous.foreground[&session.id].clone());
                }
                next.index_session(session, marker);
            }
            drop(observations);
            if let Some(batch) = patch {
                if !next.same_identities(&batch) {
                    return full().await;
                }
                next.apply_sessions(batch);
            }
            return Ok(Some(next));
        }
        if let Some(batch) = &patch {
            if !previous.same_identities(batch) {
                drop(observations);
                return full().await;
            }
        }
        if let Some(rows) = &mut clients {
            rows.retain(|c| !c.control_mode);
            if rows
                .iter()
                .eq(previous.clients.iter().filter(|c| !c.control_mode))
            {
                clients = None;
            }
        }
        if ids.is_empty() && clients.is_none() {
            return Ok(None);
        }
        // A pane-only change cannot affect Session rows, recovery or client
        // counts. Replace only the affected vectors under the publication lock.
        if clients.is_none()
            && patch.as_ref().is_some_and(|batch| {
                batch.sessions.iter().all(|(session, _)| {
                    previous
                        .session(&session.id)
                        .is_some_and(|old| old.name == session.name)
                        && previous.foreground.get(&session.id) == batch.foreground.get(&session.id)
                })
            })
        {
            if let Some(batch) = patch {
                previous.apply_sessions(batch);
            }
            return Ok(None);
        }
        let mut next = TargetObservation {
            generation: previous.generation.clone(),
            sessions: previous.sessions.clone(),
            markers: previous.markers.clone(),
            by_id: previous.by_id.clone(),
            by_name: previous.by_name.clone(),
            by_marker: previous.by_marker.clone(),
            window_sessions: previous.window_sessions.clone(),
            clients: clients.unwrap_or_else(|| previous.clients.clone()),
            foreground: previous.foreground.clone(),
            panes: previous.panes.clone(),
        };
        drop(observations);
        if let Some(batch) = patch {
            next.apply_sessions(batch);
        }
        Ok(Some(next))
    }

    /// None distinguishes an unverified target from a verified empty server.
    pub async fn published_catalog(
        &self,
        target: &ExecutionTarget,
        revision: u64,
        ssh: &crate::ssh_connection_manager::SshConnectionManager,
        host: &str,
        registry: &super::SessionRegistry,
    ) -> Option<Vec<SessionView>> {
        let transport = ssh.transport_generation(target.as_str()).await;
        let mut rows = self
            .catalog_rows(
                target,
                revision,
                transport.as_ref(),
                host,
                registry.epoch(),
                None,
            )
            .await
            .ok()?;
        registry.fill_catalog_summaries(target, &mut rows).await;
        (transport == ssh.transport_generation(target.as_str()).await).then_some(rows)
    }

    /// Read one authorized target from the existing publication. No gate, client
    /// or refresh is available to this lookup. Never fall back to a directory.
    pub async fn published_input(
        &self,
        input: &ResolveInput,
        revision: u64,
        ssh: &crate::ssh_connection_manager::SshConnectionManager,
        host: &str,
        registry: &super::SessionRegistry,
    ) -> Result<SessionView, InputResolution> {
        let target = ExecutionTarget::new(&input.target_id).map_err(|_| InputResolution::Gone)?;
        let transport = ssh.transport_generation(target.as_str()).await;
        let mut rows = self
            .catalog_rows(
                &target,
                revision,
                transport.as_ref(),
                host,
                registry.epoch(),
                Some(input),
            )
            .await?;
        let mut row = rows.pop().ok_or(InputResolution::Gone)?;
        if row.panes.len() > 1 {
            return Err(InputResolution::Conflict);
        }
        registry
            .fill_catalog_summaries(&target, std::slice::from_mut(&mut row))
            .await;
        if ssh.transport_generation(target.as_str()).await != transport {
            return Err(InputResolution::Pending);
        }
        Ok(row)
    }

    fn current_observation<'a>(
        &self,
        target: &str,
        revision: u64,
        transport: Option<&SshTransportGenerationV1>,
        observation: Option<&'a super::ObservedTarget>,
    ) -> Result<&'a super::ObservedTarget, InputResolution> {
        if self
            .refreshes
            .lock()
            .expect("Session refresh lock")
            .contains_key(target)
        {
            return Err(InputResolution::Pending);
        }
        let published = observation.ok_or(InputResolution::Pending)?;
        if !published.available {
            return Err(InputResolution::Gone);
        }
        if published.target_revision != Some(revision) || published.transport.as_ref() != transport
        {
            return Err(InputResolution::Pending);
        }
        Ok(published)
    }

    /// Compact projections retain offline facts but cannot make an old
    /// observation actionable. Read the generation once for the entire target.
    pub async fn confirm_publication(
        &self,
        target: &str,
        revision: u64,
        ssh: &crate::ssh_connection_manager::SshConnectionManager,
        rows: &mut [super::PublishedSession],
    ) {
        let generation = ssh.transport_generation(target).await;
        let current = {
            let observations = self.observations.lock().await;
            self.current_observation(target, revision, generation.as_ref(), observations.get(target))
                .is_ok()
        } && generation == ssh.transport_generation(target).await;
        for row in rows {
            row.available &= current && row.transport == generation && row.binding.is_some();
        }
    }

    async fn catalog_rows(
        &self,
        target: &ExecutionTarget,
        revision: u64,
        transport: Option<&SshTransportGenerationV1>,
        host: &str,
        epoch: &str,
        selection: Option<&ResolveInput>,
    ) -> Result<Vec<SessionView>, InputResolution> {
        let target = target.as_str();
        let records = self.state.lock().await;
        let observations = self.observations.lock().await;
        let published = self.current_observation(
            target, revision, transport, observations.get(target),
        )?;
        let snapshot = &published.snapshot;
        let sessions = match selection {
            None => snapshot.sessions.as_slice(),
            Some(input) => {
                let id = &input.session_id;
                let session = if let Some(marker) = id.strip_prefix("station-session-") {
                    let mut hits = snapshot.marker_hits(marker);
                    let hit = hits.next().ok_or(InputResolution::Gone)?;
                    if hits.next().is_some() {
                        return Err(InputResolution::Conflict);
                    }
                    records
                        .by_marker(target, marker)
                        .ok_or(InputResolution::Gone)?;
                    hit
                } else {
                    snapshot.session(id).ok_or(InputResolution::Gone)?
                };
                std::slice::from_ref(session)
            }
        };
        if sessions.is_empty() {
            return Ok(Vec::new());
        }
        let generation = snapshot
            .generation
            .as_deref()
            .ok_or(InputResolution::Pending)?;
        let server = SessionReference::server_fingerprint(generation);
        let mut rows = Vec::with_capacity(sessions.len());
        for session in sessions {
            let marker = snapshot
                .markers
                .get(&session.id)
                .ok_or(InputResolution::Pending)?
                .as_ref();
            let mut managed_reference = None;
            if let Some(marker) = marker {
                if snapshot.marker_hits(marker).take(2).count() != 1
                    || ManagedSessionId::parse(marker).is_err()
                {
                    if selection.is_some() {
                        return Err(InputResolution::Conflict);
                    }
                    continue;
                }
                if let Some(record) = records.by_marker(target, marker) {
                    if record.status != SessionRecoveryStatus::Ready
                        || record.server_generation != generation
                        || record.runtime_tmux_session_id.as_str() != session.id
                        || record.created_unix_seconds != session.created_unix_seconds
                    {
                        if selection.is_some() {
                            return Err(InputResolution::Conflict);
                        }
                        continue;
                    }
                    managed_reference = Some(record.reference());
                }
            }
            let session_created = session
                .created_unix_seconds
                .ok_or(InputResolution::Pending)?;
            let panes = snapshot
                .panes
                .get(&session.id)
                .ok_or(InputResolution::Pending)?
                .iter()
                .filter(|pane| {
                    pane.window_active
                        && selection.is_none_or(|input| {
                            input
                                .pane_id
                                .as_ref()
                                .map_or(pane.active, |id| *id == pane.id)
                        })
                })
                .map(|pane| PaneView {
                    active: pane.active,
                    reference: SessionReference {
                        source_host_id: host.into(),
                        host_epoch: epoch.into(),
                        target_id: target.into(),
                        target_revision: revision,
                        server_generation: server.clone(),
                        session_id: session.id.clone(),
                        session_created,
                        pane_id: pane.id.clone(),
                        pane_incarnation: SessionReference::input_fingerprint(
                            &pane.id,
                            pane.pid,
                            &pane.input_generation,
                            pane.active,
                            marker.map(String::as_str),
                        ),
                    },
                    working_directory: pane.current_path.clone(),
                    available: !pane.dead && pane.pid.is_some_and(|pid| pid > 0),
                })
                .collect();
            let (kind, original_agent_id) = SessionKind::from_terminal_name(&session.name)
                .map(|(kind, id)| (kind, Some(id.to_owned())))
                .unwrap_or_default();
            rows.push(SessionView {
                agent: None,
                target_id: target.into(),
                managed_reference,
                session_id: session.id.clone(),
                name: session.name.clone(),
                kind: serde_json::to_value(kind)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .ok_or(InputResolution::Conflict)?,
                original_agent_id,
                summary: Vec::new(),
                panes,
            });
        }
        Ok(rows)
    }

    /// Advance only the exact proof that tmux just compared and wrote.
    pub async fn confirm_pane_input(
        &self,
        reference: &SessionReference,
        binding: &polar_tmux_core::TmuxSessionBinding,
        pane: &polar_station_protocol::TmuxPane,
        previous: &str,
    ) {
        let mut observations = self.observations.lock().await;
        let Some(target) = observations
            .get_mut(&reference.target_id)
            .filter(|t| t.available && t.target_revision == Some(reference.target_revision))
        else {
            return;
        };
        let snapshot = &mut target.snapshot;
        if binding.session_id != reference.session_id
            || pane.id != reference.pane_id
            || snapshot
                .session(&binding.session_id)
                .and_then(|s| s.created_unix_seconds)
                != Some(binding.created_unix_seconds)
            || snapshot.generation.as_deref() != Some(&binding.server_generation)
            || snapshot.markers.get(&binding.session_id) != Some(&binding.managed_marker)
        {
            return;
        }
        let Some(proof) = snapshot
            .panes
            .get_mut(&binding.session_id)
            .and_then(|panes| panes.iter_mut().find(|p| p.id == pane.id))
            .filter(|p| p.pid == pane.pid && p.input_generation == previous && !p.dead)
        else {
            return;
        };
        if let Ok(next) = polar_tmux_core::next_input_generation(previous) {
            proof.input_generation = next.to_string();
        }
    }
}

impl TargetObservation {
    fn apply_sessions(&mut self, mut batch: polar_tmux_core::TmuxSessionObservation) {
        for (session, _) in batch.sessions {
            let id = &session.id;
            let idx = self.by_id[id];
            for pane in self.panes.get(id).into_iter().flatten() {
                if let Some(owners) = self.window_sessions.get_mut(&pane.window_id) {
                    owners.remove(id);
                    if owners.is_empty() {
                        self.window_sessions.remove(&pane.window_id);
                    }
                }
            }
            let panes = batch.panes.remove(id).expect("validated selected Session");
            for pane in &panes {
                self.window_sessions
                    .entry(pane.window_id.clone())
                    .or_default()
                    .insert(id.clone());
            }
            self.panes.insert(id.clone(), panes);
            self.foreground.insert(
                id.clone(),
                batch.foreground.remove(id).expect("verified foreground"),
            );
            self.replace_session(idx, session);
        }
    }

    fn same_identities(&self, check: &polar_tmux_core::TmuxSessionObservation) -> bool {
        self.generation == check.generation
            && check.sessions.iter().all(|(s, marker)| {
                self.session(&s.id)
                    .is_some_and(|old| old.created_unix_seconds == s.created_unix_seconds)
                    && self.markers.get(&s.id) == Some(marker)
            })
    }

    fn changed_sessions(
        &self,
        check: &polar_tmux_core::TmuxSessionObservation,
    ) -> Option<std::collections::BTreeSet<String>> {
        if self.generation != check.generation
            || check.sessions.iter().any(|(s, marker)| {
                self.session(&s.id).is_some_and(|old| {
                    old.created_unix_seconds != s.created_unix_seconds
                        || self.markers.get(&s.id) != Some(marker)
                })
            })
        {
            return None;
        }
        Some(
            check
                .sessions
                .iter()
                .filter_map(|(session, _)| {
                    let Some(old) = self.session(&session.id) else {
                        return Some(session.id.clone());
                    };
                    let shape = |p: &polar_tmux_core::TmuxObservedPane| {
                        (p.window_active, p.active, p.dead, p.pid)
                    };
                    let unchanged = old.name == session.name
                        && old.window_count == session.window_count
                        && self.foreground.contains_key(&session.id)
                        && self.panes.get(&session.id).is_some_and(|before| {
                            let after = &check.panes[&session.id];
                            before.len() == after.len()
                                && before.iter().zip(after).all(|(a, b)| {
                                    a.id == b.id
                                        && a.window_id == b.window_id
                                        && shape(a) == shape(b)
                                })
                        });
                    (!unchanged).then(|| session.id.clone())
                })
                .collect(),
        )
    }
}


