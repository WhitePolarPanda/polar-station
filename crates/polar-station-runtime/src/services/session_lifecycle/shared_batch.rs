//! One manual operation per execution target. The UI never supplies launch
//! commands, working directories, endpoint addresses or agent identities.
use super::super::{
    native_claude, pane_recovery::running, restore_command, ExecutionTargetId, OperationAdmission,
    SessionKind, SessionLaunchSpec, SessionLifecycle, SessionRecoveryStatus, StableTmuxSessionId,
    TargetObservation,
};
use super::*;
use crate::{ssh_connection_manager::SshConnectionManager, target_registry::TargetRegistry};
use polar_station_protocol::{
    RecoveryCandidateV1, RecoveryItemResultV1, RecoveryOutcomeV1 as Outcome, RecoverySelectionV1,
    SessionEditorRequestV1 as Request, SessionEditorResultV1 as Reply, SessionIdentityV1,
};
use polar_tmux_core::TmuxCommandRestore;
use std::fmt::Write;

struct Scope<'a> {
    principal: &'a str,
    target: &'a str,
    configuration: u64,
}
impl Scope<'_> {
    // A reference expires on Host restart. A receipt remains readable.
    fn reference(&self, key: &str, version: &str) -> String {
        static SECRET: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let secret = SECRET.get_or_init(revision);
        let payload = serde_json::to_vec(&(
            self.principal,
            self.target,
            self.configuration,
            key,
            version,
        ))
        .expect("scope");
        format!(
            "{key}{:x}",
            Sha256::new()
                .chain_update(secret)
                .chain_update(Sha256::digest(payload))
                .finalize()
        )
    }
    fn operation(&self, id: &str) -> String {
        format!(
            "recovery/{:x}",
            Sha256::digest(
                serde_json::to_vec(&(self.principal, self.target, id)).expect("operation")
            )
        )
    }
    fn current(&self, registry: &TargetRegistry) -> Result<()> {
        ensure!(
            registry
                .get(self.target)
                .is_some_and(|t| t.configuration_revision() == self.configuration),
            "Recovery target changed"
        );
        Ok(())
    }
}

impl Candidate {
    fn row(self, scope: &Scope<'_>, batch: &BatchObservation) -> RecoveryCandidateV1 {
        let snapshot = &batch.snapshot;
        let registration = self.registration;
        let (harness, original, kind) = match registration.work {
            Work::Claude { uuid } => ("Claude", uuid, SessionKind::ClaudePlane),
            Work::Codex { thread, .. } => ("Codex", thread, SessionKind::CodexPlane),
        };
        let marker = registration.terminal.to_string();
        let (state, selectable) = match self.phase.as_str() {
            "claimed" => ("In progress", false),
            "unknown" => ("Outcome unknown", false),
            _ if registration.ended => ("Ended", false),
            _ if snapshot.by_marker.contains_key(&marker) => {
                if batch.live(&marker, kind, &original).is_some() {
                    ("Reconnect", true)
                } else {
                    ("Check terminal", false)
                }
            }
            _ if kind
                .terminal_name(&original)
                .is_none_or(|n| snapshot.by_name.contains_key(&n)) =>
            {
                ("Name conflict", false)
            }
            _ => ("Resume", true),
        };
        RecoveryCandidateV1 {
            selection: RecoverySelectionV1 {
                reference: scope.reference(&self.key, &self.revision),
                revision: self.revision,
            },
            harness: harness.into(),
            original,
            title: registration.title,
            directory: registration.cwd,
            verified_ms: registration.observed_ms,
            state: state.into(),
            selectable,
        }
    }
}

struct BatchObservation {
    snapshot: TargetObservation,
    native: std::collections::BTreeMap<u32, Option<String>>,
}

impl BatchObservation {
    async fn verify<'a>(
        client: &TmuxClient,
        snapshot: TargetObservation,
        registrations: impl Iterator<Item = &'a Registration>,
    ) -> Result<Self> {
        let mut checks = native_claude::Checks::default();
        for registration in registrations {
            let Work::Claude { uuid } = &registration.work else {
                continue;
            };
            let reference = format!("station-session-{}", registration.terminal);
            let Some(session) = snapshot.unique_managed_session(&reference) else {
                continue;
            };
            if let (Some((command, false)), Some(pid)) = (
                snapshot.foreground.get(&session.id),
                snapshot.active_pid(&session.id),
            ) {
                checks.add(pid, command, uuid);
            }
        }
        let native = checks.run(client).await?;
        Ok(Self { snapshot, native })
    }

    fn live(
        &self,
        marker: &str,
        kind: SessionKind,
        original: &str,
    ) -> Option<&polar_station_protocol::TmuxSession> {
        let snapshot = &self.snapshot;
        let session = snapshot.unique_managed_session(&format!("station-session-{marker}"))?;
        let (command, dead) = snapshot.foreground.get(&session.id)?;
        if *dead {
            return None;
        }
        if running(kind, command) {
            return Some(session);
        }
        if !native_claude::candidate(kind, command) {
            return None;
        }
        let pid = snapshot.active_pid(&session.id)?;
        (self.native.get(&pid)?.as_deref() == Some(original)).then_some(session)
    }
}

struct Prepared {
    index: usize,
    marker: String,
    command: String,
    launch: SessionLaunchSpec,
    reuse: bool,
}

impl Prepared {
    fn input(&self) -> TmuxCommandRestore<'_> {
        TmuxCommandRestore {
            name: &self.launch.session_name,
            marker: &self.marker,
            directory: self.launch.working_directory.as_deref(),
            command: &self.command,
        }
    }
    fn record(
        &self,
        claim: &ClaimedRecovery,
        target: &str,
        batch: &BatchObservation,
    ) -> Result<ManagedSessionRecord> {
        let kind = SessionKind::from_restore_spec(&self.launch.process);
        let original = self
            .launch
            .process
            .original_agent_id()
            .context("Missing agent identity")?;
        let session = batch
            .live(&self.marker, kind, original)
            .context("Agent not verified")?;
        let mut launch = self.launch.clone();
        launch.session_name = session.name.clone();
        Ok(ManagedSessionRecord {
            id: claim.id(),
            execution_target_id: ExecutionTargetId::new(target)?,
            launch,
            runtime_tmux_session_id: StableTmuxSessionId::new(&session.id)?,
            created_unix_seconds: session.created_unix_seconds,
            server_generation: batch.snapshot.generation.clone().context("No terminal")?,
            status: SessionRecoveryStatus::Ready,
            process_completed: false,
        })
    }
}

impl SessionLifecycle {
    pub(crate) async fn shared_recovery_request(
        &self,
        principal: &str,
        registry: &TargetRegistry,
        ssh: &SshConnectionManager,
        request: Request,
    ) -> Result<Reply> {
        let id = match &request {
            Request::ListRecoverable {
                execution_target_id,
                ..
            }
            | Request::ResumeSelected {
                execution_target_id,
                ..
            }
            | Request::ReadRecoveryReceipt {
                execution_target_id,
                ..
            } => execution_target_id.as_str(),
            _ => anyhow::bail!("Invalid recovery action"),
        };
        let target = registry.get(id).context("Recovery target unavailable")?;
        let scope = Scope {
            principal,
            target: id,
            configuration: target.configuration_revision(),
        };
        match &request {
            Request::ReadRecoveryReceipt { operation_id, .. } => {
                let response = self
                    .store
                    .operation_result(scope.operation(operation_id))?
                    .context("Recovery outcome unknown. Verify the original session.")?;
                Ok(serde_json::from_str(&response)?)
            }
            Request::ListRecoverable { cursor, .. } => {
                let client = target.managed_client(ssh).await?;
                let ((page, next_cursor), snapshot) = tokio::try_join!(
                    list(&client, cursor.as_deref()),
                    TargetObservation::read(&client)
                )?;
                let batch = BatchObservation::verify(
                    &client,
                    snapshot,
                    page.iter()
                        .filter(|r| !r.registration.ended && r.phase == "ready")
                        .map(|r| &r.registration),
                )
                .await?;
                scope.current(registry)?;
                let items = page.into_iter().map(|c| c.row(&scope, &batch)).collect();
                Ok(Reply::RecoverablePage { items, next_cursor })
            }
            Request::ResumeSelected {
                operation_id,
                selections,
                ..
            } => {
                let key = scope.operation(operation_id);
                let fingerprint = format!("{:x}", Sha256::digest(serde_json::to_vec(selections)?));
                match self.begin_operation(key.clone(), fingerprint).await? {
                    OperationAdmission::Completed(reply) => {
                        return Ok(serde_json::from_str(&reply)?)
                    }
                    OperationAdmission::Conflict => {
                        anyhow::bail!("Operation ID already used for another selection")
                    }
                    OperationAdmission::Unknown => {
                        anyhow::bail!("Recovery already submitted. Check its receipt.")
                    }
                    OperationAdmission::Started => {}
                }
                let client = target.managed_client(ssh).await?;
                let items = self
                    .resume_selected(&scope, registry, &client, selections)
                    .await?;
                let reply = Reply::RecoveryReceipt {
                    operation_id: operation_id.clone(),
                    items,
                };
                self.complete_operation(&key, serde_json::to_string(&reply)?)
                    .await?;
                Ok(reply)
            }
            _ => unreachable!(),
        }
    }

    async fn verify_work(
        &self,
        client: &TmuxClient,
        target: &str,
        registration: &Registration,
    ) -> Result<SessionLaunchSpec> {
        match &registration.work {
            Work::Claude { uuid } => {
                let name = SessionKind::ClaudePlane
                    .terminal_name(uuid)
                    .context("Invalid Claude session ID")?;
                let mut launch = SessionLaunchSpec::shell(name, registration.cwd.as_deref());
                launch.process = ProcessRestoreSpec::Claude {
                    session_id: uuid.clone(),
                };
                launch.validate()?;
                Ok(launch)
            }
            #[cfg(feature = "codex-control")]
            Work::Codex { thread, socket } => {
                let service = self
                    .codex
                    .get()
                    .and_then(std::sync::Weak::upgrade)
                    .context("No Codex endpoint")?;
                let mut matching = service.catalog_endpoints().await.into_iter().filter(|e| {
                    e.execution_target_id == target
                        && e.owner_host_id == service.owner
                        && e.socket_path == *socket
                });
                let endpoint = matching.next().context("Missing original endpoint")?;
                ensure!(matching.next().is_none(), "Ambiguous endpoint");
                let origin = (endpoint.owner_host_id, endpoint.id, thread.clone());
                let launch = self
                    .verify_original(client, target, thread, Some(&origin), false)
                    .await?;
                ensure!(
                    Work::from_process(&launch.process).as_ref() == Some(&registration.work),
                    "Original thread changed"
                );
                Ok(launch)
            }
            #[cfg(not(feature = "codex-control"))]
            Work::Codex { .. } => {
                let _ = (client, target);
                anyhow::bail!("Codex unavailable")
            }
        }
    }

    async fn resume_selected(
        &self,
        scope: &Scope<'_>,
        registry: &TargetRegistry,
        client: &TmuxClient,
        selections: &[RecoverySelectionV1],
    ) -> Result<Vec<RecoveryItemResultV1>> {
        let mut results = Vec::with_capacity(selections.len());
        let mut reads = String::new();
        for selection in selections {
            let key = selection.reference.get(..64).context("Invalid selection")?;
            ensure!(
                key.bytes().all(|c| c.is_ascii_hexdigit())
                    && selection.reference == scope.reference(key, &selection.revision),
                "Expired selection. Refresh before acting."
            );
            writeln!(reads, "read {key} {ZERO} {ZERO} 00")?;
            results.push(RecoveryItemResultV1 {
                reference: selection.reference.clone(),
                outcome: Outcome::Stale,
                session: None,
            });
        }
        let records = exchange(client, &reads).await?;
        ensure!(
            records.lines().count() == selections.len(),
            "Incomplete registration page"
        );
        let mut planned = Vec::new();
        for (index, (line, selection)) in records.lines().zip(selections).enumerate() {
            let Ok(row) = candidate(line) else { continue };
            if row.key != selection.reference[..64]
                || row.revision != selection.revision
                || row.registration.ended
            {
                continue;
            }
            results[index].outcome = match row.phase.as_str() {
                "claimed" => Outcome::InProgress,
                "unknown" => Outcome::Unknown,
                _ => Outcome::Unavailable,
            };
            if row.phase != "ready" {
                continue;
            }
            // Verification is read-only. Never auto-start an app server here.
            let Ok(launch) = self
                .verify_work(client, scope.target, &row.registration)
                .await
            else {
                continue;
            };
            // Explicitly selected recovery only. Prepare before taking the tmux
            // write gate so a slow remote Profile never blocks other terminals.
            if self
                .prepare_terminal_profile(&launch.process)
                .await
                .is_err()
            {
                results[index].outcome = Outcome::Unavailable;
                continue;
            }
            let Some(command) = restore_command(&launch.process) else {
                continue;
            };
            let marker = row.registration.terminal.to_string();
            let item = Prepared {
                index,
                launch,
                marker,
                command,
                reuse: false,
            };
            if item.input().fits_restore_queue() {
                planned.push((item, row, revision()));
            }
        }
        if planned.is_empty() {
            return Ok(results);
        }
        let target = registry
            .get(scope.target)
            .context("Recovery target unavailable")?;
        let gate = target.operation_gate();
        let _lock = gate.write().await;
        scope.current(registry)?;
        let before = BatchObservation::verify(
            client,
            TargetObservation::read(client).await?,
            planned.iter().map(|(_, row, _)| &row.registration),
        )
        .await?;
        let mut takes = String::new();
        let mut names = std::collections::BTreeSet::new();
        let mut markers = std::collections::BTreeSet::new();
        planned.sort_by(|a, b| a.1.key.cmp(&b.1.key));
        planned.retain_mut(|(item, row, token)| {
            let kind = SessionKind::from_restore_spec(&item.launch.process);
            item.reuse = item
                .launch
                .process
                .original_agent_id()
                .is_some_and(|id| before.live(&item.marker, kind, id).is_some());
            if !markers.insert(item.marker.clone())
                || !names.insert(item.launch.session_name.clone())
                || (!item.reuse
                    && (before.snapshot.by_marker.contains_key(&item.marker)
                        || before
                            .snapshot
                            .by_name
                            .contains_key(&item.launch.session_name)))
            {
                results[item.index].outcome = Outcome::Conflict;
                return false;
            }
            writeln!(takes, "take {} {} {} 00", row.key, row.revision, token).expect("string");
            true
        });
        if planned.is_empty() {
            return Ok(results);
        }
        let decisions = exchange(client, &takes).await?;
        ensure!(
            decisions.lines().count() == planned.len(),
            "Incomplete recovery decision"
        );
        // A proposal is not an execution right. Only a fresh positive reply
        // from the target can yield the move-only claim consumed at commit.
        let mut admitted = Vec::new();
        for ((item, row, token), line) in planned.into_iter().zip(decisions.lines()) {
            let (key, decision) = line.split_once(' ').context("Invalid recovery decision")?;
            ensure!(key == row.key, "Unexpected recovery decision");
            results[item.index].outcome = match decision {
                "busy" => Outcome::InProgress,
                "stale" => Outcome::Stale,
                _ => Outcome::Unknown,
            };
            if decision == "execute" {
                admitted.push((
                    item,
                    ClaimedRecovery {
                        key: row.key,
                        revision: row.revision,
                        registration: row.registration,
                        token,
                    },
                ));
            }
        }
        if admitted.is_empty() {
            return Ok(results);
        }
        let commands: Vec<_> = admitted
            .iter()
            .filter(|(p, _)| !p.reuse)
            .map(|(p, _)| p.input())
            .collect();
        let mut after = if commands.is_empty() {
            before
        } else {
            scope.current(registry)?;
            // A failed queue can still have run a prefix. Reconcile every marker.
            let _attempt = client
                .restore_agents(&commands, before.snapshot.generation.as_deref())
                .await;
            BatchObservation::verify(
                client,
                TargetObservation::read(client).await?,
                admitted.iter().map(|(_, claim)| &claim.registration),
            )
            .await?
        };
        // Only a bounded launch check, never an idle scan. All items share it.
        for ms in [50, 150, 300, 500] {
            if admitted
                .iter()
                .all(|(p, claim)| p.reuse || p.record(claim, scope.target, &after).is_ok())
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            after = BatchObservation::verify(
                client,
                TargetObservation::read(client).await?,
                admitted.iter().map(|(_, claim)| &claim.registration),
            )
            .await?;
        }
        scope.current(registry)?;
        let mut commits = String::new();
        let mut verified = Vec::new();
        for (item, claim) in admitted {
            let Ok(record) = item.record(&claim, scope.target, &after) else {
                continue;
            };
            let (key, line) = claim.commit(&record)?;
            commits.push_str(&line);
            verified.push((item.index, item.reuse, key, record));
        }
        if !verified.is_empty() {
            let replies = exchange(client, &commits).await?;
            let mut saved = Vec::new();
            for (line, (index, reuse, key, record)) in replies.lines().zip(verified) {
                if line != format!("{key} finished") {
                    continue;
                }
                results[index].outcome = if reuse {
                    Outcome::Reused
                } else {
                    Outcome::Restored
                };
                results[index].session = Some(SessionIdentityV1 {
                    execution_target_id: scope.target.into(),
                    tmux_session_id: record.reference(),
                });
                saved.push(record);
            }
            if !saved.is_empty() {
                self.save_sessions(saved).await?;
            }
        }
        self.request_refresh(ExecutionTargetId::new(scope.target)?);
        Ok(results)
    }
}


