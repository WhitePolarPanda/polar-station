//! Source-aware Agent attention reduction over typed tmux and adapter signals.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;


use polar_station_protocol::{
    SessionAttentionConfidenceV1, SessionAttentionProjectionV1, SessionAttentionSourceV1,
    SessionAttentionStateV1, SessionKeyV1, SessionMonitorHealthV1, SessionSummaryFreshnessV1,
    SshTransportGenerationV1,
};
use polar_tmux_core::{TmuxClient, TmuxControlConnection, TmuxControlEvent, TmuxSessionBinding};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use super::session_lifecycle::SessionLifecycle;


#[derive(Clone, Default)]
pub struct SessionMonitorSupervisor {
    lifecycle: Option<Arc<SessionLifecycle>>,
    connections:
        Arc<Mutex<BTreeMap<polar_station_protocol::ExecutionTarget, TargetMonitorConnection>>>,
    stopping: Arc<AtomicBool>,
}

struct TargetMonitorConnection {
    server: Option<String>,
    generation: Option<SshTransportGenerationV1>,
    connection: TmuxControlConnection,
    observer: JoinHandle<()>,
}

impl SessionMonitorSupervisor {
    pub fn with_lifecycle(mut self, lifecycle: Arc<SessionLifecycle>) -> Self {
        self.lifecycle = Some(lifecycle);
        self
    }

    pub async fn reconcile_target(
        &self,
        target: &polar_station_protocol::ExecutionTarget,
        client: TmuxClient,
        session_id: Option<String>,
        transport_generation: Option<SshTransportGenerationV1>,
        registered: Option<crate::target_registry::RegisteredTarget>,
    ) -> anyhow::Result<()> {
        let Some(first) = session_id else {
            self.stop_target(target).await;
            return Ok(());
        };
        let (connection, newly_started) = {
            let binding = if let Some(owner) = &self.lifecycle {
                Some(
                    owner
                        .attachment_binding(target.as_str(), &first, transport_generation.as_ref())
                        .await?
                        .ok_or_else(|| {
                            anyhow::anyhow!("Session binding unavailable for target monitor")
                        })?,
                )
            } else {
                None
            };
            let mut connections = self.connections.lock().await;
            if self.stopping.load(Ordering::Acquire) {
                return Ok(());
            }
            if connections.get(target).is_some_and(|c| {
                c.generation != transport_generation
                    || c.server != binding.as_ref().map(|b| b.server_generation.clone())
                    || c.connection.is_closed()
                    || c.observer.is_finished()
            }) {
                if let Some(old) = connections.remove(target) {
                    old.observer.abort();
                    old.connection.close();
                }
            }
            if let Some(existing) = connections.get(target) {
                (existing.connection.clone(), false)
            } else {
                let runtime_id = binding
                    .as_ref()
                    .map_or(first.as_str(), |b| b.session_id.as_str());
                let connection = start_control_connection(&client, runtime_id, binding.as_ref())
                    .map_err(anyhow::Error::msg)?;
                let mut events = connection.subscribe();
                let lifecycle = self.lifecycle.clone();
                let server = binding.as_ref().map(|b| b.server_generation.clone());
                let observed_server = server.clone();
                let target_id = target.clone();
                let generation = transport_generation.clone();
                let observer = tokio::spawn(async move {
                    use tokio::sync::broadcast::error::RecvError;
                    let Some(owner) = lifecycle else { return };
                    loop {
                        let event = match events.recv().await {
                            Ok(event) => event,
                            Err(RecvError::Closed) => TmuxControlEvent::Exit,
                            Err(RecvError::Lagged(count)) => {
                                tracing::warn!(target: "polar_station_operation", component="Sessions", event="structure_lagged", count);
                                // The pending target verification covers the skipped suffix.
                                events = events.resubscribe();
                                TmuxControlEvent::CommandFailed
                            }
                        };
                        let ended = matches!(event, TmuxControlEvent::Exit);
                        owner
                            .structure_event(
                                target_id.as_str(),
                                generation.as_ref(),
                                observed_server.as_deref(),
                                event,
                            )
                            .await;
                        if ended {
                            break;
                        }
                    }
                });
                connections.insert(
                    target.clone(),
                    TargetMonitorConnection {
                        server,
                        generation: transport_generation.clone(),
                        connection: connection.clone(),
                        observer,
                    },
                );
                (connection, true)
            }
        };
        if let Some(registered) = registered {
            registered.install_control_connection(transport_generation.clone(), connection.clone());
        }
        if newly_started {
            connection.wait_ready().await.map_err(anyhow::Error::msg)?;
            if let Some(owner) = &self.lifecycle {
                // Close the gap between the initial read and attaching the observer.
                owner.inspect_structure(target.as_str(), true);
            }
        }
        Ok(())
    }

    pub async fn stop_target(&self, target: &polar_station_protocol::ExecutionTarget) {
        let old = self.connections.lock().await.remove(target);
        if let Some(old) = old {
            old.observer.abort();
            old.connection.shutdown().await;
        }
    }

    pub async fn shutdown(&self) {
        self.stopping.store(true, Ordering::Release);
        let connections = std::mem::take(&mut *self.connections.lock().await);
        for (_, connection) in connections {
            connection.observer.abort();
            connection.connection.shutdown().await;
        }
    }
}

fn start_control_connection(
    client: &TmuxClient,
    runtime_id: &str,
    binding: Option<&TmuxSessionBinding>,
) -> Result<TmuxControlConnection, String> {
    let plan = client
        .target_control_mode_plan(runtime_id, binding)
        .map_err(|error| error.to_string())?;
    if let Some(connection) = client
        .start_remote_control(&plan)
        .map_err(|error| error.to_string())?
    {
        return Ok(connection);
    }
    let mut command = tokio::process::Command::new(&plan.program);
    command
        .args(&plan.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for (name, value) in &plan.environment {
        command.env(name, value);
    }
    super::child_process::configure_parent_lease(&mut command)
        .map_err(|_| "tmux Control Mode parent lease could not be configured".to_owned())?;
    let child = command
        .spawn()
        .map_err(|_| "tmux Control Mode process could not start".to_owned())?;
    TmuxControlConnection::from_bootstrapped_child(child).map_err(|error| error.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorActivityUpdate {
    pub activity_revision: u64,
    pub projection: SessionAttentionProjectionV1,
}

#[derive(Debug)]
struct SessionMonitorEntry {
    activity_revision: u64,
    epoch_started_ms: u64,
    projection: SessionAttentionProjectionV1,
    seen_direct_events: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub struct SessionMonitorReducer {
    sessions: BTreeMap<SessionKeyV1, SessionMonitorEntry>,
}

impl SessionMonitorReducer {
    pub fn observe_activity(&mut self, key: &SessionKeyV1, now_ms: u64) -> MonitorActivityUpdate {
        let entry = self
            .sessions
            .entry(key.clone())
            .or_insert_with(|| new_entry(key, now_ms));
        let starts_new_epoch = !matches!(entry.projection.state, SessionAttentionStateV1::Working);
        if starts_new_epoch {
            entry.epoch_started_ms = now_ms;
            entry.seen_direct_events.clear();
        }
        entry.activity_revision = entry.activity_revision.saturating_add(1).max(1);
        if !starts_new_epoch && entry.projection.confidence == SessionAttentionConfidenceV1::Direct
        {
            return MonitorActivityUpdate {
                activity_revision: entry.activity_revision,
                projection: entry.projection.clone(),
            };
        }
        entry.projection = projection(
            key,
            SessionAttentionStateV1::Working,
            SessionAttentionSourceV1::TmuxActivity,
            SessionAttentionConfidenceV1::Inferred,
            SessionMonitorHealthV1::Connected,
            None,
            Vec::new(),
            None,
            entry.epoch_started_ms,
        );
        MonitorActivityUpdate {
            activity_revision: entry.activity_revision,
            projection: entry.projection.clone(),
        }
    }

    pub fn observe_bell(
        &mut self,
        key: &SessionKeyV1,
        now_ms: u64,
    ) -> Option<SessionAttentionProjectionV1> {
        let entry = self
            .sessions
            .entry(key.clone())
            .or_insert_with(|| new_entry(key, now_ms));
        if entry.projection.confidence == SessionAttentionConfidenceV1::Direct {
            return None;
        }
        let candidate = projection(
            key,
            SessionAttentionStateV1::NeedsAttention,
            SessionAttentionSourceV1::TmuxBell,
            SessionAttentionConfidenceV1::Inferred,
            SessionMonitorHealthV1::Connected,
            None,
            vec!["Terminal notification requested attention".to_owned()],
            None,
            entry.epoch_started_ms,
        );
        replace_if_changed(entry, candidate)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn observe_direct(
        &mut self,
        key: &SessionKeyV1,
        state: SessionAttentionStateV1,
        source: SessionAttentionSourceV1,
        summary_sections: Vec<String>,
        source_event_id: Option<String>,
        now_ms: u64,
    ) -> Option<SessionAttentionProjectionV1> {
        let entry = self
            .sessions
            .entry(key.clone())
            .or_insert_with(|| new_entry(key, now_ms));
        if source_event_id
            .as_ref()
            .is_some_and(|id| entry.seen_direct_events.contains(id))
        {
            return None;
        }
        if let Some(id) = &source_event_id {
            entry.seen_direct_events.insert(id.clone());
        }
        let candidate = projection(
            key,
            state,
            source,
            SessionAttentionConfidenceV1::Direct,
            SessionMonitorHealthV1::Connected,
            None,
            summary_sections,
            source_event_id,
            entry.epoch_started_ms,
        );
        replace_if_changed(entry, candidate)
    }

    pub fn complete_inference(
        &mut self,
        key: &SessionKeyV1,
        expected_activity_revision: u64,
        state: SessionAttentionStateV1,
        summary_sections: Vec<String>,
        now_ms: u64,
    ) -> Option<SessionAttentionProjectionV1> {
        let entry = self.sessions.get_mut(key)?;
        if entry.activity_revision != expected_activity_revision
            || entry.projection.confidence == SessionAttentionConfidenceV1::Direct
        {
            return None;
        }
        let (health, detail) = if state == SessionAttentionStateV1::Unknown {
            (
                SessionMonitorHealthV1::Degraded,
                Some("Agent state could not be classified".to_owned()),
            )
        } else {
            (SessionMonitorHealthV1::Connected, None)
        };
        let candidate = projection(
            key,
            state,
            SessionAttentionSourceV1::AiClassification,
            SessionAttentionConfidenceV1::Inferred,
            health,
            detail,
            summary_sections,
            None,
            entry.epoch_started_ms.min(now_ms),
        );
        replace_if_changed(entry, candidate)
    }

    pub fn mark_analyzing(
        &mut self,
        key: &SessionKeyV1,
        expected_activity_revision: u64,
    ) -> Option<SessionAttentionProjectionV1> {
        let entry = self.sessions.get_mut(key)?;
        if entry.activity_revision != expected_activity_revision
            || entry.projection.confidence == SessionAttentionConfidenceV1::Direct
        {
            return None;
        }
        let mut candidate = entry.projection.clone();
        candidate.freshness = SessionSummaryFreshnessV1::Analyzing;
        candidate.primary_source = SessionAttentionSourceV1::AiClassification;
        candidate.monitor_health = SessionMonitorHealthV1::Connected;
        candidate.monitor_detail = None;
        replace_if_changed(entry, candidate)
    }

    pub fn activity_revision(&self, key: &SessionKeyV1) -> Option<u64> {
        self.sessions.get(key).map(|entry| entry.activity_revision)
    }

    pub fn mark_disconnected(
        &mut self,
        key: &SessionKeyV1,
        detail: impl Into<String>,
    ) -> Option<SessionAttentionProjectionV1> {
        let entry = self.sessions.get_mut(key)?;
        let mut candidate = entry.projection.clone();
        candidate.monitor_health = SessionMonitorHealthV1::Disconnected;
        candidate.monitor_detail = Some(detail.into());
        if candidate.freshness == SessionSummaryFreshnessV1::Analyzing {
            candidate.freshness = SessionSummaryFreshnessV1::Stale;
        }
        replace_if_changed(entry, candidate)
    }

    pub fn mark_connected(
        &mut self,
        key: &SessionKeyV1,
        now_ms: u64,
    ) -> Option<SessionAttentionProjectionV1> {
        if !self.sessions.contains_key(key) {
            let entry = new_entry(key, now_ms);
            let projection = entry.projection.clone();
            self.sessions.insert(key.clone(), entry);
            return Some(projection);
        }
        let entry = self
            .sessions
            .entry(key.clone())
            .or_insert_with(|| new_entry(key, now_ms));
        let mut candidate = entry.projection.clone();
        candidate.monitor_health = SessionMonitorHealthV1::Connected;
        candidate.monitor_detail = None;
        replace_if_changed(entry, candidate)
    }

    pub fn remove(&mut self, key: &SessionKeyV1) {
        self.sessions.remove(key);
    }
}

fn new_entry(key: &SessionKeyV1, now_ms: u64) -> SessionMonitorEntry {
    SessionMonitorEntry {
        activity_revision: 0,
        epoch_started_ms: now_ms,
        projection: projection(
            key,
            SessionAttentionStateV1::Unknown,
            SessionAttentionSourceV1::Unspecified,
            SessionAttentionConfidenceV1::Inferred,
            SessionMonitorHealthV1::Connected,
            None,
            Vec::new(),
            None,
            now_ms,
        ),
        seen_direct_events: BTreeSet::new(),
    }
}

#[allow(clippy::too_many_arguments)] // One constructor keeps every provenance field explicit.
fn projection(
    key: &SessionKeyV1,
    state: SessionAttentionStateV1,
    source: SessionAttentionSourceV1,
    confidence: SessionAttentionConfidenceV1,
    monitor_health: SessionMonitorHealthV1,
    monitor_detail: Option<String>,
    summary_sections: Vec<String>,
    source_event_id: Option<String>,
    epoch_started_ms: u64,
) -> SessionAttentionProjectionV1 {
    let actionable = state.is_red() || state.is_orange();
    SessionAttentionProjectionV1 {
        execution_target_id: key.execution_target.to_string(),
        tmux_session_id: key.tmux_session_id.clone(),
        summary_revision: 0,
        summary_sections,
        state,
        freshness: if state == SessionAttentionStateV1::Unknown {
            SessionSummaryFreshnessV1::Unavailable
        } else {
            SessionSummaryFreshnessV1::Fresh
        },
        primary_source: source,
        confidence,
        monitor_health,
        monitor_detail,
        source_event_id,
        attention_since_ms: actionable.then_some(epoch_started_ms),
        unread: actionable,
        notification_pending: state.is_red(),
    }
}

fn replace_if_changed(
    entry: &mut SessionMonitorEntry,
    candidate: SessionAttentionProjectionV1,
) -> Option<SessionAttentionProjectionV1> {
    if entry.projection == candidate {
        return None;
    }
    entry.projection = candidate.clone();
    Some(candidate)
}


