//! Durable Session identity and recovery facts. Native layout is not stored here.
pub mod runtime;
mod automatic;
mod catalog;
mod input;
mod native_claude;
pub use input::validate_pane_reference;
mod pane_access;
pub use pane_access::PaneAccess;
pub use polar_tmux_core::TmuxSessionBinding;
mod status_bar;
pub(crate) mod pane_recovery;
mod registration;
use registration::Registration;
mod recovery;
pub(crate) mod shared_recovery;
use recovery::Original;

pub(crate) mod thread_repair;
use super::session_registry::{DiscoveredSession, SessionRegistry};
use anyhow::{Context, Result};
use polar_tmux_core::{TmuxClient, TmuxErrorKind};
use polar_station_protocol::{ExecutionTarget, SessionLifecycleV1};
use polar_station_workspace::{
    decide_recovery, SessionFact, SessionKey, SessionRecoveryDecision, SessionSection, SessionKind,
    TransportStatus,
};
use polar_station_workspace::{
    ExecutionTargetId, ManagedSessionId, ManagedSessionRecord, ProcessRestoreSpec,
    SessionLaunchSpec, SessionRecoveryStatus, SessionRuntimeState,
    StableTmuxSessionId,
};
use std::collections::BTreeMap;
use std::sync::Mutex as StdMutex;
use tokio::sync::Mutex;
use tracing::Instrument;

use super::session_store::SessionStore;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOperation {
    QuickCreate {
        execution_target_id: ExecutionTargetId,
        source_session_id: Option<String>,
        kind: polar_station_protocol::QuickSessionKindV1,
    },
    Create {
        execution_target_id: ExecutionTargetId,
        name: String,
        working_directory: Option<String>,
        command: Option<String>,
        auto_restart: bool,
    },
    CreateClaude {
        execution_target_id: ExecutionTargetId,
        name: String,
        working_directory: Option<String>,
        resume_id: Option<String>,
    },
    UseExisting {
        session: SessionKey,
        replacement: polar_station_protocol::SessionReplacementV1,
        retire: bool,
    },
    Restart {
        session: SessionKey,
    },
    Rename {
        session: SessionKey,
        name: String,
    },
    Kill {
        session: SessionKey,
        binding: Option<polar_tmux_core::TmuxSessionBinding>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOperationError {
    pub code: &'static str,
    pub message: &'static str,
}

impl SessionOperationError {
    

    pub(super) fn target_not_found() -> Self {
        Self {
            code: "control_session_target_not_found",
            message: "The selected execution target is not configured.",
        }
    }

    pub(super) fn failed() -> Self {
        Self {
            code: "control_session_operation_failed",
            message: "The tmux Session operation failed.",
        }
    }

    pub(super) fn from_tmux(error: &polar_tmux_core::TmuxError) -> Self {
        Self::from_tmux_kind(error.kind())
    }

    pub(super) fn from_tmux_kind(kind: TmuxErrorKind) -> Self {
        if kind == TmuxErrorKind::SessionAlreadyExists {
            Self {
                code: "control_session_already_exists",
                message: "A Session with this name already exists. Choose another name, or cancel and add the existing Session from Sessions.",
            }
        } else {
            Self::failed()
        }
    }

    pub(super) fn missing() -> Self {
        Self {
            code: "control_session_missing",
            message: "The tmux Session no longer exists.",
        }
    }
}

#[derive(Clone)]
pub enum SessionRefreshRequest {
    Observe(ExecutionTargetId),
}

pub enum RefreshOutcome {
    Unchanged,
    Published { monitor: Option<String> },
}

enum RefreshAdmission {
    Queued(RefreshScope),
    Running { current: RefreshScope, pending: Option<RefreshScope>, narrow: bool },
}

impl RefreshAdmission {
    fn running(current: RefreshScope) -> Self {
        let narrow = matches!(current, RefreshScope::Sessions(_) | RefreshScope::Clients);
        Self::Running { current, pending: None, narrow }
    }
}

enum RefreshScope {
    Clients,
    Sessions(std::collections::BTreeSet<String>),
    Structure,
    Full,
}

impl RefreshScope {
    fn merge(&mut self, other: Self) {
        use RefreshScope::*;
        match (&mut *self, other) {
            (Full, _) => {}
            (_, Full) => *self = Full,
            (Structure, _) => {}
            (_, Structure) => *self = Structure,
            (Clients, Clients) => {}
            (Clients, Sessions(_)) | (Sessions(_), Clients) => *self = Structure,
            (Sessions(ids), Sessions(more)) => {
                ids.extend(more);
                if ids.len() > 64 { *self = Structure; }
            }
        }
    }
}

/// The validated runtime owns unique managed IDs. Replace the index only after a durable save.
struct IndexedRuntime {
    runtime: SessionRuntimeState,
    by_id: BTreeMap<ManagedSessionId, usize>,
}

impl IndexedRuntime {
    fn new(runtime: SessionRuntimeState) -> Self {
        let by_id = runtime.sessions.iter().enumerate().map(|(i, row)| (row.id, i)).collect();
        Self { runtime, by_id }
    }

    fn by_marker(&self, target: &str, marker: &str) -> Option<&ManagedSessionRecord> {
        let id = ManagedSessionId::parse(marker).ok()?;
        let record = self.runtime.sessions.get(*self.by_id.get(&id)?)?;
        (record.execution_target_id.as_str() == target && record.id.to_string() == marker)
            .then_some(record)
    }
}

pub struct SessionLifecycle {
    store: SessionStore,
    settings: polar_station_store_sqlite::SettingsRepository,
    pub(super) status_edits: tokio::sync::RwLock<()>,
    state: Mutex<IndexedRuntime>,
    observations: Mutex<BTreeMap<String, ObservedTarget>>,
    observation_published: tokio::sync::Notify,
    catalog_change: tokio::sync::watch::Sender<u64>,
    #[cfg(feature = "codex-control")]
    pub(super) codex: std::sync::OnceLock<std::sync::Weak<super::codex_control::CodexControlService>>,
    pub(crate) recovery_events: tokio::sync::broadcast::Sender<(String, pane_recovery::Recheck)>,
    refreshes: StdMutex<BTreeMap<String, RefreshAdmission>>,
    remote_refreshes: tokio::sync::Semaphore,
    refresh_requests: tokio::sync::broadcast::Sender<SessionRefreshRequest>,
    
}

pub enum OperationAdmission {
    Started,
    Completed(String),
    Unknown,
    Conflict,
}

/// One complete generation-verified observation, shared by recovery and projection.
// No Clone: consumers must resolve an individual proof. Only catalog.rs
// constructs the next target publication during an incremental update.
#[derive(Default)]
struct TargetObservation {
    generation: Option<String>,
    sessions: Vec<polar_station_protocol::TmuxSession>,
    markers: BTreeMap<String, Option<String>>,
    by_id: BTreeMap<String, usize>,
    by_name: BTreeMap<String, Vec<usize>>,
    window_sessions: BTreeMap<String, std::collections::BTreeSet<String>>,
    by_marker: BTreeMap<String, Vec<usize>>,
    clients: Vec<polar_station_protocol::TmuxClientInfo>,
    foreground: BTreeMap<String, (String, bool)>,
    panes: BTreeMap<String, Vec<polar_tmux_core::TmuxObservedPane>>,
}

struct ObservedTarget {
    facts: Vec<SessionFact>,
    // A duplicate reference must stay ambiguous instead of selecting the last row.
    by_reference: BTreeMap<String, Option<usize>>,
    available: bool,
    failure_kind: Option<polar_tmux_core::TmuxErrorKind>,
    snapshot: TargetObservation,
    transport: Option<polar_station_protocol::SshTransportGenerationV1>,
    target_revision: Option<u64>,
}

impl ObservedTarget {
    fn index_facts(facts: &[SessionFact]) -> BTreeMap<String, Option<usize>> {
        let mut index = BTreeMap::new();
        for (i, fact) in facts.iter().enumerate() {
            index.entry(fact.identity.tmux_session_id.to_string())
                .and_modify(|hit| *hit = None)
                .or_insert(Some(i));
        }
        index
    }

    fn fact_index(&self, reference: &str) -> Option<usize> {
        self.by_reference.get(reference).copied().flatten()
    }
}

/// The existing Session fact and verified identity from one published observation.
pub struct PublishedSession {
    pub fact: SessionFact,
    pub binding: Option<polar_tmux_core::TmuxSessionBinding>,
    pub available: bool,
    transport: Option<polar_station_protocol::SshTransportGenerationV1>,
}

pub(super) fn saved_session_fact(record: &ManagedSessionRecord) -> SessionFact {
    SessionFact {
        identity: SessionKey::new(
            record.execution_target_id.clone(),
            StableTmuxSessionId::new(record.reference()).expect("managed reference"),
        ),
        session_kind: SessionKind::from_restore_spec(&record.launch.process),
        original_agent_id: record.launch.process.original_agent_id().map(str::to_owned),
        display_name: record.launch.session_name.clone(),
        target_label: record.execution_target_id.to_string(),
        section: if record.execution_target_id == ExecutionTargetId::local() {
            SessionSection::Local
        } else {
            SessionSection::Remote
        },
        attached_clients: 0,
        transport_status: TransportStatus::Offline,
        recovery_status: None,
        replacement: None,
    }
}

impl TargetObservation {
    fn index_session(&mut self, session: polar_station_protocol::TmuxSession, marker: Option<String>) {
        let i = self.sessions.len();
        self.by_id.insert(session.id.clone(), i);
        self.by_name.entry(session.name.clone()).or_default().push(i);
        for pane in self.panes.get(&session.id).into_iter().flatten() {
            self.window_sessions.entry(pane.window_id.clone()).or_default().insert(session.id.clone());
        }
        if let Some(value) = &marker {
            self.by_marker.entry(value.clone()).or_default().push(i);
        }
        self.markers.insert(session.id.clone(), marker);
        self.sessions.push(session);
    }

    fn replace_session(&mut self, i: usize, session: polar_station_protocol::TmuxSession) {
        let previous = &self.sessions[i].name;
        if previous != &session.name {
            if let Some(indices) = self.by_name.get_mut(previous) {
                indices.retain(|&idx| idx != i);
                if indices.is_empty() { self.by_name.remove(previous); }
            }
            self.by_name.entry(session.name.clone()).or_default().push(i);
        }
        self.sessions[i] = session;
    }

    fn session(&self, id: &str) -> Option<&polar_station_protocol::TmuxSession> {
        self.sessions.get(*self.by_id.get(id)?)
    }

    fn unique_managed_session(&self, reference: &str) -> Option<&polar_station_protocol::TmuxSession> {
        let marker = reference.strip_prefix("station-session-")?;
        ManagedSessionId::parse(marker).ok()?;
        let mut matches = self.marker_hits(marker);
        let session = matches.next()?;
        matches.next().is_none().then_some(session)
    }

    fn decision(&self, record: &ManagedSessionRecord) -> SessionRecoveryDecision {
        let same_server = self.generation.as_deref() == Some(record.server_generation.as_str());
        let marker = record.id.to_string();
        let matches = self.by_marker.get(&marker).map_or(0, Vec::len);
        let current = self.session(record.runtime_tmux_session_id.as_str());
        let occupied = if record.status == SessionRecoveryStatus::Ending {
            same_server && current.is_some_and(|s| s.created_unix_seconds == record.created_unix_seconds)
        } else {
            self.by_name.contains_key(&record.launch.session_name) || (same_server && current.is_some())
        };
        decide_recovery(record, same_server, matches, occupied)
    }

    async fn read(client: &TmuxClient) -> Result<Self> {
        tracing::info!(target: "polar_station_operation", component="Sessions", event="session_observation_execute");
        let observed = client.observe_sessions().await?;
        let mut snapshot = Self {
            generation: observed.generation,
            sessions: Vec::with_capacity(observed.sessions.len()),
            clients: observed.clients,
            foreground: observed.foreground,
            panes: observed.panes,
            ..Self::default()
        };
        for (session, marker) in observed.sessions {
            anyhow::ensure!(!snapshot.by_id.contains_key(&session.id), "duplicate Session in observation");
            snapshot.index_session(session, marker);
        }
        Ok(snapshot)
    }
}



impl SessionLifecycle {
    /// Resolve the actual source Session directory through the existing target
    /// client. Native OSC7 state is not authoritative across tmux attachment.
    pub async fn source_directory(
        &self,
        client: &TmuxClient,
        target: &str,
        reference: &str,
    ) -> Result<String> {
        let generation = client.server_generation().await?;
        let source = self.resolve(client, target, reference).await?;
        let panes = client.list_panes(&source).await?;
        let pane = panes.iter().find(|pane| pane.active && !pane.dead)
            .context("source Session has no live active Pane")?;
        anyhow::ensure!(std::path::Path::new(&pane.current_path).is_absolute(),
            "source directory is unavailable");
        anyhow::ensure!(client.server_generation().await? == generation, "source server changed");
        Ok(pane.current_path.clone())
    }

    pub async fn apply_operation(
        &self,
        operation: SessionOperation,
        targets: &crate::target_registry::TargetRegistry,
        ssh: &crate::ssh_connection_manager::SshConnectionManager,
    ) -> Result<Option<SessionFact>, SessionOperationError> {
        let target_id = match &operation {
            SessionOperation::QuickCreate {
                execution_target_id,
                ..
            } => execution_target_id,
            SessionOperation::Create {
                execution_target_id,
                ..
            } => execution_target_id,
            SessionOperation::CreateClaude { execution_target_id, .. } => execution_target_id,
            SessionOperation::UseExisting { session, .. }
            | SessionOperation::Restart { session }
            | SessionOperation::Rename { session, .. }
            | SessionOperation::Kill { session, .. } => &session.execution_target_id,
        }
        .clone();
        let target = targets
            .get(target_id.as_str())
            .ok_or_else(SessionOperationError::target_not_found)?;
        let gate = target.operation_gate();
        let _operation = gate.write().await;
        let replacing = matches!(&operation, SessionOperation::UseExisting { .. });
        let result: Result<Option<SessionFact>> = async {
            let client = target.managed_client(ssh).await?;
            match operation {
                SessionOperation::QuickCreate {
                    source_session_id,
                    kind,
                    ..
                } => {
                    let directory = if let Some(source) = source_session_id {
                        Some(self.source_directory(&client, target_id.as_str(), &source).await?)
                    } else {
                        anyhow::ensure!(
                            target_id == ExecutionTargetId::local(),
                            "empty Tab requires local target"
                        );
                        None
                    };
                    let prefix = match kind {
                        polar_station_protocol::QuickSessionKindV1::Shell => "shell",
                        polar_station_protocol::QuickSessionKindV1::Codex => "codex",
                    };
                    anyhow::ensure!(kind != polar_station_protocol::QuickSessionKindV1::Codex, "Codex creation requires an app-server endpoint");
                    let launch = SessionLaunchSpec::shell(
                        format!("{prefix}-{}", ManagedSessionId::new()),
                        directory.as_deref(),
                    );
                    let created = self.create(&client, target_id.clone(), launch).await?;
                    return Ok(Some(
                        self.created_fact(
                            &created,
                            &target.descriptor().display_name,
                            ssh.transport_generation(target_id.as_str()).await,
                        )
                        .await,
                    ));
                }
                SessionOperation::Create {
                    name,
                    working_directory,
                    command,
                    auto_restart,
                    ..
                } => {
                    let mut launch = SessionLaunchSpec::shell(name, working_directory.as_deref());
                    if let Some(command) = command {
                        launch.process = ProcessRestoreSpec::Command {
                            command,
                            auto_restart,
                        };
                    }
                    let created = self.create(&client, target_id.clone(), launch).await?;
                    return Ok(Some(
                        self.created_fact(
                            &created,
                            &target.descriptor().display_name,
                            ssh.transport_generation(target_id.as_str()).await,
                        )
                        .await,
                    ));
                }
                SessionOperation::CreateClaude { name: _, working_directory, resume_id, .. } => {
                    let new = resume_id.is_none();
                    let session_id = resume_id.unwrap_or_else(crate::host_identity::random_uuid_v4);
                    let name = SessionKind::ClaudePlane.terminal_name(&session_id).context("Invalid Claude Session ID")?;
                    if let Some(fact) = self.existing_public_session(&client, target_id.as_str(), &name).await? { return Ok(Some(fact)); }
                    // Refuse to create a fake durable session when the CLI is missing.
                    ensure_cli_launcher(&client, working_directory.as_deref(), "claude").await?;
                    let mut launch = SessionLaunchSpec::shell(name, working_directory.as_deref());
                    launch.process = ProcessRestoreSpec::Claude { session_id: session_id.clone() };
                    let initial = new.then(||claude_initial_command(&session_id));
                    let created = self.create_with_public_name(&client, target_id.clone(), launch, initial, true).await?;
                    return Ok(Some(self.created_fact(&created, &target.descriptor().display_name,
                        ssh.transport_generation(target_id.as_str()).await).await));
                }
                SessionOperation::UseExisting {
                    session,
                    replacement,
                    retire,
                } => {
                    let replacement = self.use_existing_session(&client, &session, &replacement, retire).await?;
                    if !retire {
                        return Ok(Some(self.created_fact(
                            &replacement,
                            &target.descriptor().display_name,
                            ssh.transport_generation(target_id.as_str()).await,
                        ).await));
                    }
                }
                SessionOperation::Restart { session } => {
                    self.restart(
                        &client,
                        target_id.as_str(),
                        session.tmux_session_id.as_str(),
                    )
                    .await?
                }
                SessionOperation::Rename { session, name } => {
                    self.rename_session(
                        &client,
                        target_id.as_str(),
                        session.tmux_session_id.as_str(),
                        name,
                    )
                    .await?
                }
                SessionOperation::Kill { session, binding } => {
                    self.end_session_bound(&client, &target_id, session.tmux_session_id.as_str(), binding.as_ref()).await?
                }
            }
            Ok(None)
        }
        .await;
        // Recheck even after an uncertain side effect; never replay the operation.
        self.request_refresh(target_id);
        result.map_err(|error| {
            if replacing {
                return SessionOperationError { code: "control_session_replacement_changed", message: "The Session replacement could not be verified. Refresh Sessions and confirm the current Session again." };
            }
            if error.to_string() == "Codex launcher or working directory is unavailable on the selected target" {
                return SessionOperationError { code: "codex_launcher_unavailable", message: "Codex is not installed or available on the selected target." };
            }
            if error.to_string() == "Claude launcher is unavailable on the selected target" {
                return SessionOperationError { code: "claude_launcher_unavailable", message: "Claude is not installed on the selected Host." };
            }
            if error.to_string() == "Working directory is unavailable on the selected target" {
                return SessionOperationError { code: "working_directory_unavailable", message: "The working directory is unavailable on the selected Host." };
            }
            if let Some(choice) = error.downcast_ref::<pane_recovery::Choice>() {
                if matches!(choice.message, pane_recovery::START_FAILED | native_claude::UNVERIFIED | native_claude::DIFFERENT) {
                    return SessionOperationError { message: choice.message, ..SessionOperationError::failed() };
                }
            }
            error
                .downcast_ref::<polar_tmux_core::TmuxError>()
                .map_or_else(
                    SessionOperationError::failed,
                    SessionOperationError::from_tmux,
                )
        })
    }

    pub fn request_refresh(&self, target: ExecutionTargetId) {
        self.admit_refresh(target, true, RefreshScope::Full);
    }

    /// Missing readers share queued or running work without invalidating it.
    pub fn request_refresh_if_idle(&self, target: ExecutionTargetId) {
        self.admit_refresh(target, false, RefreshScope::Full);
    }

    fn admit_refresh(&self, target: ExecutionTargetId, invalidate: bool, scope: RefreshScope) {
        let reason = if invalidate {
            "invalidation"
        } else {
            "idle_demand"
        };
        tracing::info!(target: "polar_station_operation", component="Sessions", event="refresh_requested", target_id=target.as_str(), reason);
        let mut refreshes = self.refreshes.lock().expect("Session refresh lock");
        match refreshes.get_mut(target.as_str()) {
            Some(RefreshAdmission::Running { pending, narrow, .. }) => {
                if invalidate || (*narrow && matches!(scope, RefreshScope::Structure)) {
                    if let Some(next) = pending { next.merge(scope); } else { *pending = Some(scope); }
                }
                tracing::info!(target: "polar_station_operation", component="Sessions", event="refresh_coalesced", target_id=target.as_str(), reason);
            }
            Some(RefreshAdmission::Queued(current)) => {
                current.merge(scope);
                tracing::info!(target: "polar_station_operation", component="Sessions", event="refresh_coalesced", target_id=target.as_str(), reason);
            }
            None => {
                refreshes.insert(target.to_string(), RefreshAdmission::Queued(scope));
                let _ = self
                    .refresh_requests
                    .send(SessionRefreshRequest::Observe(target));
            }
        }
    }

    pub fn begin_refresh(&self, target: &str) -> bool {
        self.claim_refresh(target, false)
    }

    pub fn begin_queued_refresh(&self, target: &str) -> bool {
        self.claim_refresh(target, true)
    }

    fn claim_refresh(&self, target: &str, queued_only: bool) -> bool {
        let mut refreshes = self.refreshes.lock().expect("Session refresh lock");
        if matches!(refreshes.get(target), Some(RefreshAdmission::Running { .. })) {
            return false;
        }
        let current = match refreshes.remove(target) {
            Some(RefreshAdmission::Queued(scope)) if queued_only => scope,
            None if queued_only => return false,
            _ => RefreshScope::Full,
        };
        refreshes.insert(target.to_owned(), RefreshAdmission::running(current));
        tracing::info!(target: "polar_station_operation", component="Sessions", event="refresh_worker_started", target_id=target);
        true
    }

    pub fn finish_refresh(&self, target: &str) -> bool {
        let mut refreshes = self.refreshes.lock().expect("Session refresh lock");
        if let Some(RefreshAdmission::Running { pending: Some(next), .. }) = refreshes.remove(target) {
            refreshes.insert(target.to_owned(), RefreshAdmission::running(next));
            tracing::info!(target: "polar_station_operation", component="Sessions", event="refresh_followup", target_id=target);
            true
        } else {
            drop(refreshes);
            if target == "local" {
                self.observation_published.notify_waiters();
            }
            tracing::info!(target: "polar_station_operation", component="Sessions", event="refresh_worker_finished", target_id=target);
            false
        }
    }

    /// Share the exact same guarded cleanup between event reconciliation and Resume.
    /// Restrict explicit Resume to its selected terminal; unrelated work is untouched.
    async fn retire_dead_panes(
        &self,
        client: &TmuxClient,
        target: &str,
        observation: &TargetObservation,
        selected_session: Option<&str>,
    ) -> Result<bool> {
        // Both refresh and explicit Resume hold the target write gate.
        // Completion is saved before removing the final pane, preventing replay
        // if that removal also terminates the tmux server.
        let dead: Vec<_> = observation.panes.iter()
            .filter(|(session, _)| selected_session.is_none_or(|id| id == session.as_str()))
            .flat_map(|(session, panes)| panes.iter().filter(|pane| pane.dead)
                .map(move |pane| (session, &pane.id)))
            .collect();
        for &(session_id, pane_id) in &dead {
            let Some(session) = observation.session(session_id) else { continue };
            let Some(created) = session.created_unix_seconds else { continue };
            let Some(generation) = observation.generation.clone() else { continue };
            let marker = observation.markers.get(session_id).cloned().flatten();
            if observation.panes[session_id].iter().all(|pane| pane.dead) {
                for mut record in self.snapshot().await.sessions {
                    if record.execution_target_id.as_str() == target && record.server_generation == generation
                        && record.runtime_tmux_session_id.as_str() == session_id
                        && marker.as_deref() == Some(record.id.to_string().as_str()) {
                        record.process_completed = true;
                        self.save_session(record).await?;
                    }
                }
            }
            let binding = polar_tmux_core::TmuxSessionBinding { session_id: session_id.clone(), server_generation: generation,
                created_unix_seconds: created, managed_marker: marker };
            client.kill_bound_dead_pane(&binding, pane_id).await?;
        }
        Ok(!dead.is_empty())
    }

    pub async fn list_sessions(&self, target: &str) -> (Vec<SessionFact>, bool) {
        self.observed_session_facts(target).await.unwrap_or_default()
    }

    pub(super) async fn observed_session_facts(&self, target: &str) -> Option<(Vec<SessionFact>, bool)> {
        self.observations
            .lock()
            .await
            .get(target)
            .map(|observed| (observed.facts.clone(), observed.available))
    }

    /// Select only facts of this original thread from one online target generation.
    #[cfg(feature = "codex-control")]
    pub(super) async fn thread_terminals(&self, target: &str, revision: u64, thread: &str) -> Option<Vec<PublishedSession>> {
        let records = self.state.lock().await;
        let observations = self.observations.lock().await;
        let observed = observations.get(target).filter(|o| o.available && o.target_revision == Some(revision))?;
        Some(observed.facts.iter().filter(|f| f.session_kind == SessionKind::CodexPlane
            && f.original_agent_id.as_deref() == Some(thread)).filter_map(|fact| {
                let record = fact.recovery_status.and_then(|_| fact.identity.tmux_session_id.as_str().strip_prefix("station-session-")
                    .and_then(|marker| records.by_marker(target, marker)));
                Self::published_fact(observed, fact, record)
            }).filter(|p| p.available && p.binding.is_some()).collect())
    }

    /// Resolve a selected fact from the existing observation, without a target operation.
    pub async fn published_session(
        &self, target: &str, revision: u64, reference: &str,
    ) -> Option<PublishedSession> {
        let record = self.record_for(target, reference).await;
        let observations = self.observations.lock().await;
        let observed = observations.get(target).filter(|o| o.target_revision == Some(revision))?;
        let fact = &observed.facts[observed.fact_index(reference)?];
        Self::published_fact(observed, fact, record.as_ref())
    }

    /// A native origin may still carry the runtime tmux ID. Resolve its
    /// published marker without projecting every Session on this target.
    pub(super) async fn published_origin(
        &self, target: &str, revision: u64, id: &str,
    ) -> Option<PublishedSession> {
        if id.starts_with("station-session-") {
            return self.published_session(target, revision, id).await;
        }
        let reference = {
            let observations = self.observations.lock().await;
            let observed = observations.get(target).filter(|o| o.target_revision == Some(revision))?;
            let managed = observed.snapshot.markers.get(id).and_then(Option::as_ref)
                .map(|marker| format!("station-session-{marker}"));
            let direct = observed.by_reference.get(id);
            let alias = managed.as_deref().and_then(|key| observed.by_reference.get(key));
            let index = match (direct, alias) {
                (Some(Some(index)), None) | (None, Some(Some(index))) => *index,
                _ => return None,
            };
            observed.facts[index].identity.tmux_session_id.to_string()
        };
        self.published_session(target, revision, &reference).await
            .filter(|entry| entry.binding.as_ref().is_some_and(|binding| binding.session_id == id))
    }

    fn published_fact(observed: &ObservedTarget, fact: &SessionFact, record: Option<&ManagedSessionRecord>) -> Option<PublishedSession> {
        let reference = fact.identity.tmux_session_id.as_str();
        if fact.recovery_status.is_some()
            && record.is_none_or(|record| record.status == SessionRecoveryStatus::Ended)
        {
            return None;
        }
        let binding = Self::binding_from_snapshot(&observed.snapshot, record, reference)
            .ok()
            .flatten()
            .filter(|binding| {
                record.is_some() || reference.starts_with("station-session-") || binding.session_id == reference
            });
        Some(PublishedSession {
            transport: observed.transport.clone(),
            available: observed.available && fact.transport_status == TransportStatus::Online,
            fact: fact.clone(),
            binding,
        })
    }

    /// Catalog reads use the published desktop facts, even when the target's
    /// operation gate is held or its last refresh failed.
    pub async fn published_sessions(
        &self,
        target: &str,
        target_revision: u64,
    ) -> Vec<PublishedSession> {
        let records: BTreeMap<_, _> = self
            .state
            .lock()
            .await
            .runtime
            .sessions
            .iter()
            .filter(|record| record.execution_target_id.as_str() == target)
            .map(|record| (record.reference(), record.clone()))
            .collect();
        let observations = self.observations.lock().await;
        let mut sessions = Vec::new();
        if let Some(observed) = observations
            .get(target)
            .filter(|observed| observed.target_revision == Some(target_revision))
        {
            sessions.extend(observed.facts.iter().filter_map(|fact| {
                let reference = fact.identity.tmux_session_id.as_str();
                let record = fact.recovery_status.and_then(|_| records.get(reference));
                Self::published_fact(observed, fact, record)
            }));
        }
        drop(observations);
        for record in records.values().filter(|record| record.status != SessionRecoveryStatus::Ended) {
            let mut fact = saved_session_fact(record);
            if !sessions.iter().any(|session| session.fact.identity == fact.identity) {
                fact.recovery_status = Some(record.status);
                sessions.push(PublishedSession {
                    fact,
                    binding: None,
                    available: false,
                    transport: None,
                });
            }
        }
        // The browse projection is about usable Sessions. Keep recovery records
        // intact, but suppress a conflicted alias only when this target has
        // the verified live presentation of the same original conversation.
        let original = |session: &PublishedSession| {
            records.get(session.fact.identity.tmux_session_id.as_str())
                .and_then(|record| Original::of(&record.launch.process))
        };
        let live_originals = sessions.iter()
            .filter(|session| session.available && session.binding.is_some())
            .filter_map(original)
            .collect::<std::collections::BTreeSet<_>>();
        sessions.retain(|session| {
            session.fact.recovery_status != Some(SessionRecoveryStatus::Conflict)
                || original(session).is_none_or(|key| !live_originals.contains(&key))
        });
        sessions
    }

    pub fn catalog_revision(&self) -> u64 {
        *self.catalog_change.borrow()
    }

    pub fn subscribe_catalog(&self) -> tokio::sync::watch::Receiver<u64> {
        self.catalog_change.subscribe()
    }

    pub async fn mark_unavailable(&self, target: &str) {
        let mut observations = self.observations.lock().await;
        let Some(observed) = observations.get_mut(target) else {
            return;
        };
        let changed = observed.available;
        observed.available = false;
        for fact in &mut observed.facts {
            fact.transport_status = TransportStatus::Offline;
            fact.replacement = None;
        }
        if changed { self.catalog_change.send_modify(|revision| *revision = revision.wrapping_add(1)); }
    }

    pub async fn observation_status(&self, target: &str) -> Option<(bool, Option<TmuxErrorKind>)> {
        self.observations.lock().await.get(target).map(|o| (o.available, o.failure_kind))
    }

    pub(super) async fn target_presentation(
        &self, target: &str, has_rows: bool,
    ) -> polar_station_protocol::SessionTargetStateV1 {
        use polar_station_protocol::SessionTargetStateV1 as State;
        let observations = self.observations.lock().await;
        let Some(observed) = observations.get(target) else { return State::Loading };
        if !observed.available {
            return match observed.failure_kind {
                Some(TmuxErrorKind::ExecutableMissing) => State::MissingTmux,
                _ => State::Failed,
            };
        }
        // The desktop cache can briefly trail publication. Saved work can
        // also be visible on a server that has no live tmux sessions.
        if has_rows {
            State::Ready
        } else if observed.facts.is_empty() {
            State::Empty
        } else {
            State::Loading
        }
    }

    pub async fn mark_observation_failed(&self, target: &str, error: &anyhow::Error) {
        let mut observations = self.observations.lock().await;
        let observed = observations.entry(target.into()).or_insert_with(|| ObservedTarget {
            by_reference: BTreeMap::new(), facts: Vec::new(), available: false, failure_kind: None, transport: None, target_revision: None,
            snapshot: TargetObservation::default(),
        });
        let changed = observed.available;
        observed.available = false;
        observed.failure_kind = error.downcast_ref::<polar_tmux_core::TmuxError>().map(|e| e.kind());
        for fact in &mut observed.facts { fact.replacement = None; }
        if changed { self.catalog_change.send_modify(|revision| *revision = revision.wrapping_add(1)); }
        drop(observations);
        self.observation_published.notify_waiters();
    }

    /// Normalize one verified target observation for both the list and terminal feed.
    #[allow(clippy::too_many_arguments)]
    #[tracing::instrument(target = "polar_station_operation", name = "session_observation", skip_all,
        fields(component="Sessions", target_id=target.as_str(), outcome="cancelled"))]
    pub async fn refresh_target(
        &self,
        client: &TmuxClient,
        target: &ExecutionTarget,
        label: &str,
        target_revision: u64,
        registry: &SessionRegistry,
        transport: Option<polar_station_protocol::SshTransportGenerationV1>,
        ssh: &crate::ssh_connection_manager::SshConnectionManager,
        gate: &tokio::sync::RwLock<()>,
    ) -> Result<RefreshOutcome> {
        let mut read = Some(gate.read().instrument(tracing::info_span!(
            target: "polar_station_operation", "session_observation_gate_wait", component="Sessions"
        )).await);
        // Take the union after acquiring the gate. Only later events require another pass.
        let scope = {
            let mut refreshes = self.refreshes.lock().expect("Session refresh lock");
            if let Some(RefreshAdmission::Running { current, pending, narrow }) = refreshes.get_mut(target.as_str()) {
                let mut scope = std::mem::replace(current, RefreshScope::Full);
                if let Some(next) = pending.take() { scope.merge(next); }
                *narrow = matches!(scope, RefreshScope::Sessions(_) | RefreshScope::Clients);
                scope
            } else {
                RefreshScope::Full
            }
        };
        let Some(mut observation) = self.read_scope(client, target.as_str(), target_revision, transport.as_ref(), scope, ssh)
            .await.inspect_err(|_| { tracing::Span::current().record("outcome", "failed"); })? else {
            tracing::Span::current().record("outcome", "unchanged");
            return Ok(RefreshOutcome::Unchanged);
        };
        let needs_restore = self.state.lock().await.runtime.sessions.iter().any(|record| {
            record.execution_target_id.as_str() == target.as_str()
                && (observation.decision(record) == SessionRecoveryDecision::Restore
                    || (record.process_completed && record.status == SessionRecoveryStatus::Ready
                        && observation.decision(record) != SessionRecoveryDecision::Adopt))
        });
        let _write = if needs_restore {
            drop(read.take());
            let write = gate.write().await;
            // A mutation may have won the upgrade; re-observe before deciding work recovery.
            observation = TargetObservation::read(client).await?;
            anyhow::ensure!(transport == ssh.transport_generation(target.as_str()).await,
                "Session transport changed before recovery");
            observation = self.restore_planned_commands(client, target.as_str(), observation).await?;
            Some(write)
        } else {
            None
        };
        anyhow::ensure!(transport == ssh.transport_generation(target.as_str()).await,
            "Session transport changed during recovery");
        self.reconcile_observation(target.as_str(), &observation).await?;
        // Legacy launches may return to the original shell. A shell on its
        // own (including startup) is insufficient evidence of Codex exit.
        let returned_to_shell = {
            let observations = self.observations.lock().await;
            let previous = observations.get(target.as_str()).filter(|old| {
                old.available && old.transport == transport && old.target_revision == Some(target_revision)
                    && old.snapshot.generation == observation.generation
            });
            observation.foreground.iter().filter_map(|(id, (cmd, dead))| {
                if *dead || !pane_recovery::shell(cmd) { return None; }
                let old = &previous?.snapshot;
                let (prior, was_dead) = old.foreground.get(id)?;
                let [before] = old.panes.get(id)?.as_slice() else { return None };
                let [after] = observation.panes.get(id)?.as_slice() else { return None };
                (!was_dead && pane_recovery::running(SessionKind::CodexPlane, prior)
                    && old.markers.get(id) == observation.markers.get(id)
                    && before.id == after.id && before.pid.is_some() && before.pid == after.pid
                    && !after.dead).then_some(id.as_str())
            }).collect::<std::collections::BTreeSet<_>>()
        };
        let observed_server = &observation.generation;
        if self
            .observations
            .lock()
            .await
            .get(target.as_str())
            .map(|o| &o.snapshot.generation)
            != Some(observed_server)
        {
            registry
                .mark_target_lifecycle(target, SessionLifecycleV1::Recovering, transport.clone())
                .await?;
        }
        let generation = &observation.generation;
        let observed_sessions = &observation.sessions;
        let clients = &observation.clients;
        let records = self.state.lock().await;
        let section = if target.is_local() {
            SessionSection::Local
        } else {
            SessionSection::Remote
        };
        let target_id = ExecutionTargetId::new(target.to_string())?;
        let mut facts = Vec::new();
        let mut discovered = Vec::new();
        let mut monitor = None;
        let mut live = std::collections::BTreeSet::new();
        let mut attached = BTreeMap::new();
        for client in clients.iter().filter(|c| !c.control_mode) {
            *attached.entry(client.session_id.as_str()).or_insert(0u32) += 1;
        }
        for session in observed_sessions {
            let marker = observation
                .markers
                .get(&session.id)
                .and_then(Option::as_deref);
            let record = marker.and_then(|marker| records.by_marker(target.as_str(), marker));
            // A conflicting or ended managed identity is never exposed as an external Ready.
            if record.is_some_and(|record| {
                record.status != SessionRecoveryStatus::Ready
                    || generation.as_deref() != Some(record.server_generation.as_str())
            }) {
                continue;
            }
            let identity = if let Some(record) = record {
                record.reference()
            } else {
                marker
                    .and_then(|value| ManagedSessionId::parse(value).ok())
                    .map(|id| format!("station-session-{id}"))
                    .filter(|reference| observation.unique_managed_session(reference).is_some())
                    .unwrap_or_else(|| session.id.clone())
            };
            if let Some(record) = record { live.insert(record.id); }
            // A retained tmux window can outlive its foreground process.
            let stopped = observation.foreground.get(&session.id).is_some_and(|(cmd, dead)| {
                *dead || (record.is_some_and(|r| r.launch.process.original_agent_id().is_some())
                    && pane_recovery::shell(cmd))
            });
            facts.push(SessionFact {
                identity: SessionKey::new(target_id.clone(), StableTmuxSessionId::new(&identity)?),
                session_kind: record.map(|record| SessionKind::from_restore_spec(&record.launch.process))
                    .or_else(|| marker.and_then(|_| SessionKind::from_terminal_name(&session.name).map(|(kind, _)| kind)))
                    .unwrap_or_default(),
                original_agent_id: record.map(|record| record.launch.process.original_agent_id())
                    .unwrap_or_else(|| marker.and_then(|_| SessionKind::from_terminal_name(&session.name).map(|(_, id)| id))).map(str::to_owned),
                display_name: session.name.clone(),
                target_label: label.to_owned(),
                section,
                attached_clients: attached.get(session.id.as_str()).copied().unwrap_or_default(),
                transport_status: if stopped { TransportStatus::Offline } else { TransportStatus::Online },
                recovery_status: record.map(|record| record.status),
                replacement: None,
            });
            let item = DiscoveredSession::new(&identity, &session.name)?;
            if stopped {
                let exited = record.is_some_and(|record| {
                    SessionKind::from_restore_spec(&record.launch.process) == SessionKind::CodexPlane
                        && record.runtime_tmux_session_id.as_str() == session.id
                        && record.created_unix_seconds.is_some()
                        && record.created_unix_seconds == session.created_unix_seconds
                        && (returned_to_shell.contains(session.id.as_str())
                            || observation.panes.get(&session.id).is_some_and(|panes| {
                                !panes.is_empty() && panes.iter().all(|pane| pane.dead)
                            }))
                });
                discovered.push(item.with_lifecycle(SessionLifecycleV1::Unavailable).with_codex_exit(exited));
            } else {
                discovered.push(item);
                monitor.get_or_insert(identity);
            }
        }
        for record in records.runtime
            .sessions
            .iter()
            .filter(|r| r.execution_target_id == target_id)
        {
            if live.contains(&record.id) {
                continue;
            }
            let lifecycle = match record.status {
                SessionRecoveryStatus::Ended => SessionLifecycleV1::Ended,
                SessionRecoveryStatus::Recovering => SessionLifecycleV1::Recovering,
                SessionRecoveryStatus::Ending => SessionLifecycleV1::Ending,
                _ => SessionLifecycleV1::Unavailable,
            };
            discovered.push(
                DiscoveredSession::new(record.reference(), &record.launch.session_name)?
                    .with_lifecycle(lifecycle)
                    .with_codex_exit(lifecycle == SessionLifecycleV1::Ended && record.process_completed
                        && generation.as_deref() == Some(record.server_generation.as_str())
                        && SessionKind::from_restore_spec(&record.launch.process) == SessionKind::CodexPlane),
            );
            if record.status != SessionRecoveryStatus::Ended {
                facts.push(SessionFact {
                    identity: SessionKey::new(
                        target_id.clone(),
                        StableTmuxSessionId::new(record.reference())?,
                    ),
                    display_name: record.launch.session_name.clone(),
                    session_kind: SessionKind::from_restore_spec(&record.launch.process),
                    original_agent_id: record.launch.process.original_agent_id().map(str::to_owned),
                    target_label: label.to_owned(),
                    section,
                    attached_clients: 0,
                    transport_status: if record.status == SessionRecoveryStatus::Ending && observation.session(record.runtime_tmux_session_id.as_str()).is_some()
                        && generation.as_deref() == Some(record.server_generation.as_str()) {
                        TransportStatus::Online
                    } else { TransportStatus::Offline },
                    recovery_status: Some(record.status),
                    replacement: if record.status == SessionRecoveryStatus::Conflict
                        && generation.as_deref() != Some(record.server_generation.as_str())
                    {
                        if let Some(named) = observation.named(&record.launch.session_name).ok().flatten()
                            .filter(|s| observation.markers.get(&s.id).is_some_and(Option::is_none))
                        {
                            named.created_unix_seconds.zip(generation.as_ref()).map(
                                |(created_unix_seconds, server_generation)| {
                                    polar_station_protocol::SessionReplacementV1 {
                                        execution_target_id: target.to_string(),
                                        tmux_session_id: named.id.clone(),
                                        server_generation: server_generation.clone(),
                                        created_unix_seconds,
                                    }
                                },
                            )
                        } else {
                            None
                        }
                    } else {
                        None
                    },
                });
            }
        }
        drop(records);
        anyhow::ensure!(
            transport == ssh.transport_generation(target.as_str()).await,
            "Session transport changed during observation"
        );
        self.observations.lock().await.insert(
            target.to_string(),
            ObservedTarget {
                by_reference: ObservedTarget::index_facts(&facts),
                facts,
                available: true,
                failure_kind: None,
                snapshot: observation,
                transport: transport.clone(),
                target_revision: Some(target_revision),
            },
        );
        registry
            .replace_target_sessions_with_generation(target, discovered, transport)
            .instrument(tracing::info_span!(target: "polar_station_operation", "session_observation_publish", component="Sessions"))
            .await?;
        self.catalog_change.send_modify(|revision| *revision = revision.wrapping_add(1));
        self.observation_published.notify_waiters();
        tracing::Span::current().record("outcome", "ok");
        Ok(RefreshOutcome::Published { monitor })
    }

    /// Explicit replacement never adopts a marker or executes the saved recipe.
    /// The native owner acknowledges its persisted binding before `retire`.
    pub async fn use_existing_session(
        &self,
        client: &TmuxClient,
        session: &SessionKey,
        replacement: &polar_station_protocol::SessionReplacementV1,
        retire: bool,
    ) -> Result<ManagedSessionRecord> {
        let record = self
            .record_for(
                session.execution_target_id.as_str(),
                session.tmux_session_id.as_str(),
            )
            .await
            .context("saved Session missing")?;
        anyhow::ensure!(
            replacement.execution_target_id == session.execution_target_id.as_str(),
            "replacement target changed"
        );
        anyhow::ensure!(
            matches!(
                record.status,
                SessionRecoveryStatus::Conflict | SessionRecoveryStatus::Ended
            ),
            "saved Session is not a lost conflict"
        );
        let observation = TargetObservation::read(client).await?;
        anyhow::ensure!(
            observation.generation.as_deref() == Some(replacement.server_generation.as_str())
                && replacement.server_generation != record.server_generation,
            "replacement server changed"
        );
        anyhow::ensure!(
            !observation
                .markers
                .values()
                .any(|marker| marker.as_deref() == Some(record.id.to_string().as_str())),
            "original Session still exists"
        );
        let named = observation
            .sessions
            .iter()
            .filter(|current| current.name == record.launch.session_name)
            .collect::<Vec<_>>();
        anyhow::ensure!(
            named.len() == 1
                && named[0].id == replacement.tmux_session_id
                && named[0].created_unix_seconds == Some(replacement.created_unix_seconds),
            "replacement Session changed"
        );
        let registered = self.register_selected(client, replacement, &observation, !retire).await?;
        if retire && record.status != SessionRecoveryStatus::Ended {
            // Existing durable Ended state is the tombstone: no kill or recipe transfer.
            self.end(&session.execution_target_id, &record.reference())
                .await?;
            self.request_refresh(session.execution_target_id.clone());
        }
        Ok(registered)
    }

    pub async fn rename_session(
        &self,
        client: &TmuxClient,
        target: &str,
        reference: &str,
        name: String,
    ) -> Result<()> {
        let id = self.resolve(client, target, reference).await?;
        let saved = self.record_for(target, reference).await;
        if saved.as_ref().is_some_and(|record| record.launch.process.original_agent_id().is_some()) {
            let window = client.list_windows(&id).await?.into_iter().next().context("Session has no window")?;
            client.rename_window(&window.id, &name).await?;
            self.request_refresh(ExecutionTargetId::new(target)?);
            return Ok(());
        }
        client.rename_session(&id, &name).await?;
        if let Some(mut record) = self.record_for(target, reference).await {
            record.launch.session_name = name;
            self.save_session(record).await?;
        }
        self.request_refresh(ExecutionTargetId::new(target)?);
        Ok(())
    }

    pub async fn end_session(
        &self,
        client: &TmuxClient,
        target: &ExecutionTargetId,
        reference: &str,
    ) -> Result<()> {
        self.end_session_bound(client, target, reference, None).await
    }

    pub async fn mark_ending(&self, target: &str, reference: &str) -> Result<()> {
        if let Some(mut record) = self.record_for(target, reference).await {
            record.status = SessionRecoveryStatus::Ending;
            self.save_session(record).await?;
        }
        Ok(())
    }

    async fn end_session_bound(&self, client: &TmuxClient, target: &ExecutionTargetId,
        reference: &str, expected: Option<&polar_tmux_core::TmuxSessionBinding>) -> Result<()>
    {
        let prepared = self.prepare_end(client, target.as_str(), reference, target.as_str()).await?;
        if let Some(expected) = expected {
            anyhow::ensure!(*expected == prepared.binding, "Session identity changed; confirm the original Session again");
        }
        let shared = if let Some(record) = self.record_for(target.as_str(),reference).await {
            shared_recovery::ClaimedRecovery::for_record(client,&record).await?.map(|claim|(claim,record))
        } else { None };
        self.mark_ending(target.as_str(), reference).await?;
        let attempted = client.kill_bound_session(&prepared.binding).await;
        let after = client.observe_sessions().await?;
        anyhow::ensure!(!after.sessions.iter().any(|(session, _)|
            after.generation.as_deref() == Some(prepared.binding.server_generation.as_str())
            && session.id == prepared.binding.session_id
            && session.created_unix_seconds == Some(prepared.binding.created_unix_seconds)), "The original Session is still present; refresh before retrying");
        // Fresh absence resolves even a lost final reply from an exiting tmux server.
        let _ = attempted;
        if let Some((claim,mut record))=shared {
            record.status=SessionRecoveryStatus::Ended;
            claim.finish(client,&record).await?;
        }
        if self.record_for(target.as_str(), reference).await.is_some() { self.end(target, reference).await?; }
        self.request_refresh(target.clone());
        Ok(())
    }

    pub async fn prepare_end(&self, client: &TmuxClient, target: &str,
        reference: &str, label: &str) -> Result<super::session_fact_provider::PreparedSessionEnd>
    {
        let record = self.record_for(target, reference).await;
        let snapshot = client.observe_sessions().await?;
        let original = record.as_ref().map_or(reference, |r| r.runtime_tmux_session_id.as_str());
        let (session, marker) = snapshot.sessions.iter().find(|(s, _)| s.id == original)
            .context("The original Session is no longer present; refresh Sessions")?;
        let generation = snapshot.generation.context("The original tmux server is unavailable")?;
        let created = session.created_unix_seconds.context("Session creation identity is unavailable")?;
        if let Some(record) = &record {
            anyhow::ensure!(matches!(record.status, SessionRecoveryStatus::Ready | SessionRecoveryStatus::Ending)
                && record.server_generation == generation
                && record.created_unix_seconds == Some(created)
                && marker.as_deref() == Some(record.id.to_string().as_str()),
                "Session identity changed; do not end a replacement Session");
        } else {
            anyhow::ensure!(reference.starts_with('$') && !reference.starts_with("station-session-"), "Session identity is unavailable");
        }
        let binding = polar_tmux_core::TmuxSessionBinding { session_id: session.id.clone(),
            server_generation: generation, created_unix_seconds: created, managed_marker: marker.clone() };
        let count = snapshot.clients.iter().filter(|c| c.session_id == session.id && !c.control_mode).count() as u32;
        Ok(super::session_fact_provider::PreparedSessionEnd {
            binding,
            preview: polar_station_protocol::SessionEndPreviewV1 {
                session: Some(polar_station_protocol::SessionIdentityV1 { execution_target_id: target.into(), tmux_session_id: reference.into() }),
                name: session.name.clone(), target_label: label.into(), attached_clients: count, codex: None,
                confirmation: polar_station_protocol::ControlConfirmationV1 { id: "pending-preview".into(),
                    title: "Kill Session?".into(), message: format!("End “{}” on {}? All {} connected terminals will disconnect. Its Pane views will close; other Sessions are kept.", session.name, label, count),
                    confirm_label: "Kill Session".into(), destructive: true },
            },
        })
    }

    pub async fn begin_operation(
        &self,
        key: String,
        fingerprint: String,
    ) -> Result<OperationAdmission> {
        self.store.admit_operation(key, fingerprint)
    }

    pub async fn complete_operation(&self, key: &str, response: String) -> Result<()> {
        self.store.finish_operation(key.to_owned(), response)
    }

    pub(super) fn operation_store(&self) -> &SessionStore { &self.store }

    pub async fn create(
        &self,
        client: &TmuxClient,
        target: ExecutionTargetId,
        launch: SessionLaunchSpec,
    ) -> Result<ManagedSessionRecord> {
        self.create_with_command(client, target, launch, None).await
    }

    pub async fn create_with_command(
        &self,
        client: &TmuxClient,
        target: ExecutionTargetId,
        launch: SessionLaunchSpec,
        initial_command: Option<String>,
    ) -> Result<ManagedSessionRecord> {
        self.create_with_public_name(client, target, launch, initial_command, false).await
    }

    pub async fn create_with_public_name(
        &self, client: &TmuxClient, target: ExecutionTargetId, launch: SessionLaunchSpec,
        initial_command: Option<String>, reuse_public_name: bool,
    ) -> Result<ManagedSessionRecord> {
        self.create_claimed(client,target,launch,initial_command,reuse_public_name,None).await
    }

    pub(crate) async fn create_claimed(
        &self, client: &TmuxClient, target: ExecutionTargetId, mut launch: SessionLaunchSpec,
        initial_command: Option<String>, reuse_public_name: bool, claim:Option<shared_recovery::ClaimedRecovery>,
    ) -> Result<ManagedSessionRecord> {
        launch.validate()?;
        anyhow::ensure!(initial_command.is_some() || !matches!(&launch.process, ProcessRestoreSpec::CodexForwardedCli { .. }),
            "A forwarded local CLI requires a live, owned socket at creation time");
        let saved = if reuse_public_name { self.saved_agent_id(&target,&launch).await? } else { None };
        let claim = match (claim, shared_recovery::Work::from_process(&launch.process)) {
            (Some(claim),Some(_)) => { anyhow::ensure!(saved.is_none_or(|id|id==claim.id()),"Stale recovery identity"); Some(claim) }
            (None,Some(work)) => Some(shared_recovery::ClaimedRecovery::acquire(client,work,saved,&launch.session_name,launch.working_directory.clone(),None).await?),
            (None,None) => None,
            (Some(_),None) => anyhow::bail!("Unexpected recovery claim"),
        };
        let id = claim.as_ref().map(|c|c.id()).or(saved).unwrap_or_default();
        let command = initial_command.or_else(||match &launch.process {
            ProcessRestoreSpec::CodexAppServer { .. } => restore_command(&launch.process),
            ProcessRestoreSpec::CodexForwardedCli { .. } => None,
            ProcessRestoreSpec::Command { command, .. } => Some(command.clone()),
            ProcessRestoreSpec::Shell => None,
            ProcessRestoreSpec::Claude { .. } => restore_command(&launch.process),
            ProcessRestoreSpec::Codex { .. } => {
                None
            }
        });
        anyhow::ensure!(!matches!(&launch.process, ProcessRestoreSpec::Codex { .. }), "Codex creation uses its explicit resume flow");
        let (session, created) = if reuse_public_name {
            client.allocate_unique_managed_session(&launch.session_name, launch.working_directory.as_deref(),
                command.as_deref(), &id.to_string()).await?
        } else {
            (client.create_managed_session(&launch.session_name, launch.working_directory.as_deref(), command.as_deref(), &id.to_string()).await?, true)
        };
        // Another Station may have won allocation. Adopt its durable marker and
        // observed cwd/name; never respawn or rename the existing process.
        let allocated_id = id;
        if reuse_public_name && !created {
            if let Some(marker) = client.managed_session_marker(&session.id).await? {
                if let Some(saved) = self.record_for(target.as_str(), &format!("station-session-{marker}")).await {
                    anyhow::ensure!(
                        Original::of(&saved.launch.process) == Original::of(&launch.process)
                            && SessionKind::from_restore_spec(&saved.launch.process) == SessionKind::from_restore_spec(&launch.process),
                        "A different registered Session already uses this name. The existing terminal was preserved."
                    );
                }
            }
        }
        // Publish the foreground observed at CLI acknowledgement with the identity.
        // Otherwise a Pane mounted before the next refresh can still see the old Shell.
        let (marker, generation, foreground) = if reuse_public_name && launch.process.original_agent_id().is_some() {
            let (binding, foreground) = if created {
                pane_recovery::wait_agent(client, &session.id, SessionKind::from_restore_spec(&launch.process), launch.process.original_agent_id()).await?
            } else {
                self.ensure_agent(client, &session.id, &launch, id, command.as_deref()).await?
            };
            anyhow::ensure!(binding.session_id == session.id
                && Some(binding.created_unix_seconds) == session.created_unix_seconds
                && (!created || binding.managed_marker.as_deref() == Some(id.to_string().as_str())),
                "Terminal changed while waiting for the agent");
            (binding.managed_marker, binding.server_generation, Some(foreground))
        } else {
            (client.managed_session_marker(&session.id).await?,
             client.server_generation().await?.context("created server disappeared")?, None)
        };
        anyhow::ensure!(!reuse_public_name || marker.is_some(),
            "An external terminal won allocation; refresh and connect to its existing public name");
        let id = marker.map(|value|ManagedSessionId::parse(&value)).transpose()?.unwrap_or(id);
        launch.session_name = session.name.clone();
        if reuse_public_name && id != allocated_id {
            launch.working_directory = client.list_panes(&session.id).await?.first().map(|p|p.current_path.clone()).filter(|p|!p.is_empty());
        }
        if launch.working_directory.is_none() {
            launch.working_directory = client
                .list_panes(&session.id)
                .await?
                .first()
                .map(|pane| pane.current_path.clone())
                .filter(|path| !path.is_empty());
        }
        if id == allocated_id {
            launch.startup_git = status_bar::read_startup_git(client, launch.working_directory.as_deref()).await;
        } else if let Some(existing) = self.record_for(target.as_str(), &format!("station-session-{id}")).await {
            launch.startup_git = existing.launch.startup_git;
            launch.startup_permission = existing.launch.startup_permission;
        } else {
            launch.startup_permission = None;
        }
        let record = ManagedSessionRecord {
            id,
            execution_target_id: target,
            launch,
            created_unix_seconds: session.created_unix_seconds,
            runtime_tmux_session_id: StableTmuxSessionId::new(&session.id)?,
            server_generation: generation,
            status: SessionRecoveryStatus::Ready,
            process_completed: false,
        };
        if let Some(claim) = claim { claim.finish(client,&record).await?; }
        // Only an acknowledged new agent process can clear completion on a
        // surviving session. Ordinary observation writes stay monotonic.
        let resumed_codex = reuse_public_name && foreground.is_some()
            && matches!(record.launch.process, ProcessRestoreSpec::CodexAppServer { .. } | ProcessRestoreSpec::CodexForwardedCli { .. });
        self.persist_sessions(vec![record.clone()], resumed_codex).await?;
        self.publish_registered_terminal(&record, session, foreground).await;
        tracing::info!(target: "polar_station_operation", component="Sessions", event="session_create_committed", target_id=record.execution_target_id.as_str(), session_id=record.reference());
        Ok(record)
    }

    pub(crate) async fn created_terminal(&self, record: &ManagedSessionRecord) -> Option<polar_station_protocol::TmuxSession> {
        let observations = self.observations.lock().await;
        let snapshot = &observations.get(record.execution_target_id.as_str())?.snapshot;
        let id = record.runtime_tmux_session_id.as_str();
        if snapshot.generation.as_deref() != Some(record.server_generation.as_str())
            || snapshot.markers.get(id)?.as_deref()? != record.id.to_string() {
            return None;
        }
        snapshot.sessions.get(*snapshot.by_id.get(id)?).cloned()
    }

    async fn publish_registered_terminal(
        &self, record: &ManagedSessionRecord, session: polar_station_protocol::TmuxSession,
        foreground: Option<String>,
    ) {
        // The target operation write gate excludes an older observation commit.
        // Merge the exact create response into the existing canonical observation.
        let mut observations = self.observations.lock().await;
        let observed = observations
            .entry(record.execution_target_id.to_string())
            .or_insert_with(|| ObservedTarget {
                by_reference: BTreeMap::new(),
                facts: Vec::new(),
                available: true,
                failure_kind: None,
                snapshot: TargetObservation {
                    generation: Some(record.server_generation.clone()),
                    ..TargetObservation::default()
                },
                transport: None,
                target_revision: None,
            });
        if observed.snapshot.generation.as_deref() != Some(record.server_generation.as_str()) {
            observed.facts.clear();
            observed.by_reference.clear();
            observed.snapshot = TargetObservation {
                generation: Some(record.server_generation.clone()),
                ..TargetObservation::default()
            };
        }
        let snapshot = &mut observed.snapshot;
        snapshot.panes.remove(&session.id);
        if let Some(command) = foreground {
            snapshot.foreground.insert(session.id.clone(), (command, false));
        }
        let marker = record.id.to_string();
        if let Some(&i) = snapshot.by_id.get(&session.id) {
            if let Some(Some(old)) = snapshot.markers.insert(session.id.clone(), Some(marker.clone())) {
                if let Some(hits) = snapshot.by_marker.get_mut(&old) {
                    hits.retain(|index| *index != i);
                }
            }
            snapshot.by_marker.entry(marker).or_default().push(i);
            snapshot.replace_session(i, session);
        } else {
            snapshot.index_session(session, Some(marker));
        }
        drop(observations);
        self.catalog_change.send_modify(|revision| *revision = revision.wrapping_add(1));
        self.observation_published.notify_waiters();
    }

    /// Reuse a verified original only. A name alone is never an agent identity.
    pub async fn existing_public_session(
        &self, client: &TmuxClient, target: &str, name: &str,
    ) -> Result<Option<SessionFact>> {
        let Some((kind, original)) = SessionKind::from_terminal_name(name) else { return Ok(None); };
        let runtime = self.snapshot().await;
        let select = |observation: &TargetObservation| observation.resolve_public(&runtime, target, kind, original, name);
        let mut observed = TargetObservation::read(client).await?;
        let Some(id) = select(&observed)? else { return Ok(None); };
        if self.retire_dead_panes(client, target, &observed, Some(&id)).await? {
            observed = TargetObservation::read(client).await?;
            self.request_refresh(ExecutionTargetId::new(target)?);
        }
        let Some(id) = select(&observed)? else { return Ok(None); };
        let session = observed.sessions.iter().find(|s| s.id == id).context("Terminal identity changed")?;
        anyhow::ensure!(observed.panes.get(&session.id).is_some_and(|panes| panes.iter().any(|pane| !pane.dead)),
            "Existing terminal has no verified live pane; refresh before retrying");
        let (foreground, dead) = observed.foreground.get(&id).context("Terminal foreground process is unknown")?;
        let marker = observed.markers.get(&session.id).and_then(Option::as_deref);
        let incumbent = runtime.sessions.iter().find(|r| r.execution_target_id.as_str() == target
            && marker == Some(r.id.to_string().as_str()));
        match recovery::foreground(kind, foreground, *dead)? {
            recovery::Foreground::Running => {}
            recovery::Foreground::VerifyClaude => {
                // First registration and unmarked repair verify their own fresh binding below.
                if incumbent.is_some() {
                    observed.verify_native(client, &id, foreground, original).await?;
                }
            }
            recovery::Foreground::IdleShell => {
                if let (SessionKind::CodexPlane, Some(marker), None) = (kind, marker, incumbent) {
                    // Resolve a previously unplaced binding before New / Resume
                    // takes the shared claim. Its marker must survive the launch.
                    let saved = self.register_reference(client, target, &format!("station-session-{marker}"),
                        &observed, Registration::ResumeBoundShell).await?
                        .context("Cannot verify this terminal's original session")?;
                    anyhow::ensure!(saved.launch.process.original_agent_id() == Some(original),
                        "The terminal belongs to a different conversation");
                }
                return Ok(None);
            }
            recovery::Foreground::Exited => anyhow::bail!("The terminal process has exited"),
        }
        let record = if let Some(record) = incumbent {
            anyhow::ensure!(record.status == SessionRecoveryStatus::Ready && observed.generation.as_deref() == Some(&record.server_generation),
                "Existing terminal is awaiting recovery; no duplicate was created");
            Some(record.clone())
        } else if let Some(marker) = marker {
            let reference = format!("station-session-{marker}");
            Some(self.register_reference(client,target,&reference,&observed,Registration::Observe).await?
                .context("Cannot verify this terminal's original session")?)
        } else {
            let mut candidates = runtime.sessions.iter().filter(|r| r.execution_target_id.as_str()==target
                && r.launch.process.original_agent_id()==Some(original)
                && SessionKind::from_restore_spec(&r.launch.process) == kind);
            let first = candidates.next();
            anyhow::ensure!(candidates.next().is_none(),"Multiple records match this conversation");
            if let Some(record) = first {
                let repair = self.unmarked_thread(client,record,&observed,session,false).await?;
                Some(repair.apply(self,client).await?)
            } else { None }
        };
        let record = record.as_ref().context("This tmux terminal is not registered to this conversation. Open it as Shell in Sessions.")?;
        anyhow::ensure!(record.launch.process.original_agent_id() == Some(original)
            && SessionKind::from_restore_spec(&record.launch.process) == kind,
            "The terminal belongs to a different conversation");
        let id = record.reference();
        let target_id = ExecutionTargetId::new(target)?;
        self.request_refresh(target_id.clone());
        Ok(Some(SessionFact {
            identity: SessionKey::new(target_id.clone(), StableTmuxSessionId::new(id)?),
            display_name: session.name.clone(), session_kind: kind, original_agent_id: Some(original.into()),
            target_label: target.into(),
            section: if target_id == ExecutionTargetId::local() { SessionSection::Local } else { SessionSection::Remote },
            attached_clients: observed.clients.iter().filter(|c| c.session_id == session.id && !c.control_mode).count() as u32,
            transport_status: TransportStatus::Online, recovery_status: Some(record.status), replacement: None,
        }))
    }

    pub(super) async fn created_fact(
        &self,
        record: &ManagedSessionRecord,
        label: &str,
        transport: Option<polar_station_protocol::SshTransportGenerationV1>,
    ) -> SessionFact {
        let fact = SessionFact {
            identity: SessionKey::new(
                record.execution_target_id.clone(),
                StableTmuxSessionId::new(record.reference()).expect("managed reference"),
            ),
            display_name: record.launch.session_name.clone(),
            session_kind: SessionKind::from_restore_spec(&record.launch.process),
            original_agent_id: record.launch.process.original_agent_id().map(str::to_owned),
            target_label: label.to_owned(),
            section: if record.execution_target_id == ExecutionTargetId::local() {
                SessionSection::Local
            } else {
                SessionSection::Remote
            },
            attached_clients: 0,
            transport_status: TransportStatus::Online,
            recovery_status: Some(record.status),
            replacement: None,
        };
        if let Some(observed) = self
            .observations
            .lock()
            .await
            .get_mut(record.execution_target_id.as_str())
        {
            if let Some(i) = observed.fact_index(fact.identity.tmux_session_id.as_str()) {
                observed.facts[i] = fact.clone();
            } else {
                observed.facts.retain(|f| f.identity != fact.identity);
                observed.facts.push(fact.clone());
                observed.by_reference = ObservedTarget::index_facts(&observed.facts);
            }
            observed.available = true;
            observed.failure_kind = None;
            observed.transport = transport;
        }
        tracing::info!(target: "polar_station_operation", component="Sessions", event="session_create_fact_published", target_id=record.execution_target_id.as_str(), session_id=record.reference());
        fact
    }

    /// Explicit execution, serialized by the caller's target operation gate.
    pub async fn restart(
        &self,
        client: &TmuxClient,
        target: &str,
        reference: &str,
    ) -> Result<()> {
        let record = self
            .record_for(target, reference)
            .await
            .context("saved Session is unknown")?;
        anyhow::ensure!(
            record.status == SessionRecoveryStatus::Manual,
            "Session is not awaiting manual recovery"
        );
        self.recover_pane(client,target,reference,polar_station_protocol::TerminalRecoveryActionV1::Resume).await
    }

    pub async fn observe_completion(
        &self,
        client: &TmuxClient,
        target: &str,
        reference: &str,
    ) -> Result<()> {
        // The monitor contributes only an invalidation. The shared refresh
        // verifies generation, ownership and pane death under the target gate.
        let _ = (client, reference);
        self.request_refresh(ExecutionTargetId::new(target)?);
        Ok(())
    }

    pub fn open(store: SessionStore) -> Result<Self> {
        store.interrupt_previous_operations()?;
        Ok(Self {
            state: Mutex::new(IndexedRuntime::new(store.load_runtime_or_initialize()?)),
            settings: store.settings_repository(),
            status_edits: Default::default(),
            store,
            observations: Mutex::new(BTreeMap::new()),
            observation_published: tokio::sync::Notify::new(),
            catalog_change: tokio::sync::watch::channel(0).0,
            #[cfg(feature = "codex-control")]
            codex: Default::default(),
            recovery_events: tokio::sync::broadcast::channel(64).0,
            refreshes: StdMutex::new(BTreeMap::new()),
            remote_refreshes: tokio::sync::Semaphore::new(runtime::REMOTE_REFRESH_LIMIT),
            refresh_requests: tokio::sync::broadcast::channel(64).0,
            
        })
    }

    

    pub fn subscribe_refresh_requests(
        &self,
    ) -> tokio::sync::broadcast::Receiver<SessionRefreshRequest> {
        self.refresh_requests.subscribe()
    }

    #[cfg(feature = "codex-control")]
    pub(super) async fn codex_restart_sessions(&self) -> BTreeMap<String, std::collections::BTreeSet<String>> {
        let mut available = BTreeMap::<_, std::collections::BTreeSet<_>>::new();
        for record in &self.state.lock().await.runtime.sessions {
            if record.can_restart_codex_in_place() {
                available.entry(record.execution_target_id.to_string()).or_default().insert(record.reference());
            }
        }
        available
    }

    pub async fn snapshot(&self) -> SessionRuntimeState {
        self.state.lock().await.runtime.clone()
    }

    pub async fn save_session(&self, record: ManagedSessionRecord) -> Result<()> {
        self.save_sessions(vec![record]).await
    }

    async fn save_sessions(&self, records: Vec<ManagedSessionRecord>) -> Result<()> {
        self.persist_sessions(records, false).await
    }

    async fn persist_sessions(&self, records: Vec<ManagedSessionRecord>, launched: bool) -> Result<()> {
        let mut state = self.state.lock().await;
        if records.iter().all(|record| state.by_id.get(&record.id)
            .is_some_and(|&i| state.runtime.sessions[i] == *record))
        {
            return Ok(());
        }
        let mut next = state.runtime.clone();
        for mut record in records {
            if let Some(current) = next.sessions.iter().find(|current| {
                current.id == record.id && current.server_generation == record.server_generation
            }) {
                record.process_completed |= !launched && current.process_completed;
            }
            if next.sessions.iter().any(|current| current == &record) {
                continue;
            }
            if let Some(existing) = next.sessions.iter_mut().find(|s| s.id == record.id) {
                *existing = record;
            } else {
                next.sessions.push(record);
            }
        }
        if next.sessions == state.runtime.sessions {
            return Ok(());
        }
        self.commit_runtime(&mut state,next)
    }

    fn commit_runtime(&self, state: &mut IndexedRuntime, mut next: SessionRuntimeState) -> Result<()> {
        next.revision = next.revision.saturating_add(1);
        next.validate()?;
        self.store.save_runtime(&state.runtime, &next)?;
        *state = IndexedRuntime::new(next);
        Ok(())
    }

    /// Existing registered launch identity, never a title or a foreground guess.
    pub(super) async fn terminal_capabilities(
        &self,
        target: &str,
        reference: &str,
        identity: &polar_tmux_core::TmuxSessionBinding,
    ) -> (bool, bool) {
        let Some(marker) = reference.strip_prefix("station-session-") else { return (false, false) };
        let state = self.state.lock().await;
        let Some(record) = state.by_marker(target, marker) else { return (false, false) };
        if identity.managed_marker.as_deref() != Some(marker)
            || record.status != SessionRecoveryStatus::Ready
            || record.server_generation != identity.server_generation
            || record.runtime_tmux_session_id.as_str() != identity.session_id
            || record.created_unix_seconds != Some(identity.created_unix_seconds)
        {
            return (false, false);
        }
        // Program reports and Codex reading are independent capabilities.
        match record.launch.process {
            ProcessRestoreSpec::Codex { .. } | ProcessRestoreSpec::CodexForwardedCli { .. } => (true, true),
            ProcessRestoreSpec::CodexAppServer { .. } => (false, true),
            ProcessRestoreSpec::Claude { .. } => (true, false),
            _ => (false, false),
        }
    }

    pub async fn record_for(
        &self,
        target: &str,
        reference: &str,
    ) -> Option<ManagedSessionRecord> {
        let marker = reference.strip_prefix("station-session-")?;
        self.state.lock().await.by_marker(target, marker).cloned()
    }

    pub async fn managed_reference(
        &self,
        client: &TmuxClient,
        target: &str,
        reference: &str,
    ) -> Result<String> {
        if reference.starts_with("station-session-") {
            return Ok(reference.to_owned());
        }
        let (id, marker) = client.exact_session(reference).await?.context("Session missing")?;
        if let Some(marker) = marker {
            let reference = format!("station-session-{marker}");
            if self.record_for(target, &reference).await.is_some() {
                return Ok(reference);
            }
        }
        Ok(id)
    }

    /// Read the shared observation; actual tmux attachment checks this identity
    /// in the same server command queue as attach-session. No per-Pane queries.
    /// Wait on facts, including an empty observation that emits no Session feed
    /// change. No lease, operation gate or retry timer is held while waiting.
    pub async fn attachment_observation_current(
        &self,
        target: &str,
        generation: Option<&polar_station_protocol::SshTransportGenerationV1>,
    ) -> bool {
        self.observations
            .lock()
            .await
            .get(target)
            .is_some_and(|observed| observed.available && observed.transport.as_ref() == generation)
    }

    pub async fn wait_for_attachment_observation(
        &self,
        target: &str,
        ssh: &crate::ssh_connection_manager::SshConnectionManager,
    ) {
        let mut requested = false;
        loop {
            let published = self.observation_published.notified();
            tokio::pin!(published);
            published.as_mut().enable();
            let generation = ssh.transport_generation(target).await;
            let observations = self.observations.lock().await;
            if observations
                .get(target)
                .is_some_and(|observed| observed.available && observed.transport == generation)
            {
                return;
            }
            if !requested {
                if let Ok(target) = ExecutionTargetId::new(target) {
                    self.request_refresh_if_idle(target);
                }
                requested = true;
            }
            drop(observations);
            published.await;
        }
    }

    #[tracing::instrument(
        target = "polar_station_operation",
        name = "terminal_identity_resolve",
        skip_all,
        fields(component = "Sessions")
    )]
    pub async fn attachment_binding(
        &self,
        target: &str,
        reference: &str,
        transport: Option<&polar_station_protocol::SshTransportGenerationV1>,
    ) -> Result<Option<polar_tmux_core::TmuxSessionBinding>> {
        let record = self.record_for(target, reference).await;
        if record
            .as_ref()
            .is_some_and(|r| r.status == SessionRecoveryStatus::Ended)
        {
            return Ok(None);
        }
        let observations = self.observations.lock().await;
        let observed = observations
            .get(target)
            .context("Session observation is pending")?;
        anyhow::ensure!(
            observed.transport.as_ref() == transport,
            "Session observation transport is stale"
        );
        anyhow::ensure!(observed.available, "Session observation is unavailable");
        Self::binding_from_snapshot(&observed.snapshot, record.as_ref(), reference)
    }

    /// A previous identity is only a hint for the existing remote guarded
    /// attach. Only its remote success receipt (or fresh observation) can
    /// authorize publication; the cached hint alone never does.
    pub async fn previous_attachment_binding(
        &self,
        target: &str,
        reference: &str,
    ) -> Option<polar_tmux_core::TmuxSessionBinding> {
        // An SSH receipt proves only the tmux instance. Conversations need
        // the current observation and foreground check before publication.
        let record = self.record_for(target, reference).await?;
        if !matches!(record.launch.process, ProcessRestoreSpec::Shell) {
            return None;
        }
        self.retained_binding(target, reference, Some(record)).await
    }

    pub(crate) async fn export_binding(&self, target: &str, reference: &str)
        -> Option<polar_tmux_core::TmuxSessionBinding> {
        self.retained_binding(target, reference, self.record_for(target, reference).await).await
    }

    async fn retained_binding(&self, target: &str, reference: &str, record: Option<ManagedSessionRecord>)
        -> Option<polar_tmux_core::TmuxSessionBinding> {
        let observations = self.observations.lock().await;
        if let Some(observed) = observations.get(target) {
            // An observed conflict/end must never fall back to older stored facts.
            return Self::binding_from_snapshot(&observed.snapshot, record.as_ref(), reference)
                .ok()
                .flatten();
        }
        let record = record?;
        if record.status != SessionRecoveryStatus::Ready {
            return None;
        }
        let created_unix_seconds = record.created_unix_seconds.filter(|value| *value >= 0)?;
        tracing::info!(target: "polar_station_operation", component="Sessions", event="terminal_persisted_binding_hint");
        Some(polar_tmux_core::TmuxSessionBinding {
            session_id: record.runtime_tmux_session_id.to_string(),
            server_generation: record.server_generation,
            created_unix_seconds,
            managed_marker: Some(record.id.to_string()),
        })
    }

    fn binding_from_snapshot(
        snapshot: &TargetObservation,
        record: Option<&ManagedSessionRecord>,
        reference: &str,
    ) -> Result<Option<polar_tmux_core::TmuxSessionBinding>> {
        let id = if let Some(record) = record {
            anyhow::ensure!(
                record.status == SessionRecoveryStatus::Ready
                    && snapshot.generation.as_deref() == Some(record.server_generation.as_str()),
                "Session recovery is pending"
            );
            record.runtime_tmux_session_id.as_str()
        } else if reference.starts_with("station-session-") {
            let session = snapshot.unique_managed_session(reference)
                .context("Managed Session is awaiting a verified attachment")?;
            session.id.as_str()
        } else {
            reference
        };
        let Some(session) = snapshot.session(id).or_else(|| {
            if record.is_none() && !reference.starts_with("station-session-") && !id.starts_with('$') {
                snapshot.named(id).ok().flatten()
            } else {
                None
            }
        })
        else {
            return Ok(None);
        };
        let marker = snapshot.markers.get(&session.id).cloned().flatten();
        if let Some(record) = record {
            anyhow::ensure!(
                marker.as_deref() == Some(record.id.to_string().as_str()),
                "managed Session ownership changed"
            );
        }
        Ok(Some(polar_tmux_core::TmuxSessionBinding {
            session_id: session.id.clone(),
            server_generation: snapshot
                .generation
                .clone()
                .context("observed server is absent")?,
            created_unix_seconds: session
                .created_unix_seconds
                .context("observed Session creation is absent")?,
            managed_marker: marker,
        }))
    }

    

    pub async fn resolve(
        &self,
        client: &TmuxClient,
        target: &str,
        reference: &str,
    ) -> Result<String> {
        let Some(record) = self.record_for(target, reference).await else {
            if reference.starts_with("station-session-") {
                let binding = {
                    let observations = self.observations.lock().await;
                    let observed = observations.get(target).filter(|observed| observed.available)
                        .context("Session observation is unavailable")?;
                    Self::binding_from_snapshot(&observed.snapshot, None, reference)?
                        .context("Session is missing")?
                };
                anyhow::ensure!(
                    client.server_generation().await?.as_deref() == Some(binding.server_generation.as_str())
                        && client.managed_session_marker(&binding.session_id).await? == binding.managed_marker,
                    "Session identity changed"
                );
                return Ok(binding.session_id);
            }
            // Exact physical IDs already discovered by the target owner do
            // not trigger another full target scan for each terminal consumer.
            let known = {
                let observations = self.observations.lock().await;
                observations.get(target).is_some_and(|observed| {
                    observed.available && observed.fact_index(reference).is_some()
                })
            };
            if known && reference.starts_with('$') {
                let observed = self
                    .observations
                    .lock()
                    .await
                    .get(target)
                    .and_then(|observed| observed.snapshot.generation.clone());
                anyhow::ensure!(
                    observed.is_some() && client.server_generation().await? == observed,
                    "tmux server changed; Session observation is pending"
                );
                return Ok(reference.to_owned());
            }
            let (id, _) = client.exact_session(reference).await?
                .context("Session is missing; select an existing Session to rebind this Pane")?;
            return Ok(id);
        };
        anyhow::ensure!(
            record.status == SessionRecoveryStatus::Ready,
            "managed Session is not ready"
        );
        let generation = client.server_generation().await?;
        anyhow::ensure!(
            generation.as_deref() == Some(record.server_generation.as_str()),
            "tmux server changed; Session recovery is pending"
        );
        let marker = client
            .managed_session_marker(record.runtime_tmux_session_id.as_str())
            .await?;
        anyhow::ensure!(
            marker.as_deref() == Some(&record.id.to_string()),
            "managed Session ownership changed"
        );
        Ok(record.runtime_tmux_session_id.to_string())
    }

    pub async fn end(&self, target: &ExecutionTargetId, reference: &str) -> Result<()> {
        let mut record = self
            .record_for(target.as_str(), reference)
            .await
            .context("managed Session not found")?;
        record.status = SessionRecoveryStatus::Ended;
        self.save_session(record).await
    }
}

#[cfg(feature = "codex-control")]
pub(super) fn codex_key(process: &ProcessRestoreSpec) -> Option<(String, String, String)> {
    match Original::of(process)? {
        Original::Codex(owner, endpoint, thread) => Some((owner.into(), endpoint.into(), thread.into())),
        _ => None,
    }
}

pub fn restore_command(process: &ProcessRestoreSpec) -> Option<String> {
    match process {
        ProcessRestoreSpec::CodexAppServer { thread_id, socket_path, .. } => Some(codex_cli_command(socket_path, thread_id, None)),
        ProcessRestoreSpec::CodexForwardedCli { .. } => None,

        ProcessRestoreSpec::Shell => None,
        ProcessRestoreSpec::Command { command, .. } => Some(command.clone()),
        ProcessRestoreSpec::Claude { session_id } => Some(format!("{}; exec \"$station_claude\" --resume {}", super::target_tools::CLAUDE_RESOLVE, shell_quote(session_id))),
        ProcessRestoreSpec::Codex { session_id, yolo } => {
            let mut command = format!("codex resume {}", shell_quote(session_id));
            if *yolo {
                command.push_str(" --yolo");
            }
            Some(command)
        }
    }
}

/// The CLI only renders/controls the original app-server Thread. All user
/// arguments are quoted; no shell command is constructed from the Host label.
pub fn codex_remote_cli_command(socket_path: &str, thread_id: &str) -> String {
    codex_cli_command(socket_path, thread_id, None)
}

pub(super) fn codex_cli_command(socket_path: &str, thread_id: &str, cwd: Option<&str>) -> String {
    let directory = cwd.map(|path| format!("--cd {}", shell_quote(path)))
        .unwrap_or_else(|| format!("-c {}", shell_quote("tui.resume_cwd=\"session\"")));
    format!("{}; exec \"$station_codex\" --remote {} {directory} resume {}", super::target_tools::CODEX_RESOLVE, shell_quote(&format!("unix://{socket_path}")), shell_quote(thread_id))
}

fn claude_initial_command(session_id: &str) -> String {
    format!("{}; exec \"$station_claude\" --session-id {}", super::target_tools::CLAUDE_RESOLVE, shell_quote(session_id))
}

fn shell_quote(value: &str) -> String {
    if value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "-._:/".contains(character))
    {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

/// Probe the already selected transport. This never starts or installs Codex.
#[cfg(feature = "codex-control")]
pub(super) async fn ensure_codex_launcher(client: &TmuxClient, directory: Option<&str>) -> Result<()> {
    ensure_cli_launcher(client, directory, "codex").await
}

async fn ensure_cli_launcher(client: &TmuxClient, directory: Option<&str>, tool: &'static str) -> Result<()> {
    if tool == "claude" {
        let directory_check=directory.map(|path|format!("if ! cd {}; then printf directory; exit 0; fi; ",shell_quote(path))).unwrap_or_default();
        let probe=format!("{directory_check}{}; if command -v \"$station_claude\" >/dev/null 2>&1; then printf available; else printf missing; fi", super::target_tools::CLAUDE_RESOLVE);
        let output=tokio::time::timeout(std::time::Duration::from_secs(10),super::target_directory::client_output(client,&probe)).await.context("Target check timed out")??;
        return match output.as_slice() {
            b"available" => Ok(()),
            b"missing" => anyhow::bail!("Claude launcher is unavailable on the selected target"),
            b"directory" => anyhow::bail!("Working directory is unavailable on the selected target"),
            _ => anyhow::bail!("Unable to check Claude on the selected target"),
        };
    }
    let resolve = format!("{}; command -v \"$station_codex\" >/dev/null", super::target_tools::CODEX_RESOLVE);
    let probe = directory
        .map(|path| format!("cd {} && {resolve}", shell_quote(path)))
        .unwrap_or(resolve);
    let script = if matches!(client.target(), polar_tmux_core::TmuxTarget::Local) {
        probe
    } else {
        format!("sh -lc {}", shell_quote(&probe))
    };
    super::target_directory::client_output(client, &script).await
        .context("Codex launcher or working directory is unavailable on the selected target")?;
    Ok(())
}








