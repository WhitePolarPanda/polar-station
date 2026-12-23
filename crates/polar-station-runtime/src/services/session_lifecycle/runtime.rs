//! Session observation orchestration. Host owns the returned task; this module
//! owns refresh admission, transport events, recovery and projection dependencies.
use super::SessionLifecycle;
use crate::{
    services::{
        control_center_service::ControlCenterService, session_monitor::SessionMonitorSupervisor,
        session_registry::SessionRegistry,
    },
    ssh_connection_manager::{SshConnectionManager, SshConnectionStatus},
    target_registry::TargetRegistry,
};
use anyhow::{Context, Result};
use polar_station_protocol::{ExecutionTarget, SessionLifecycleV1};
use std::{sync::Arc, time::Duration};
use tracing::{warn, Instrument};

pub(super) const REMOTE_REFRESH_LIMIT: usize = 4;

impl SessionLifecycle {
    async fn remote_slot(&self, target: &ExecutionTarget) -> Option<tokio::sync::SemaphorePermit<'_>> {
        if target.is_local() {
            return None;
        }
        Some(self.remote_refreshes.acquire().await.expect("Host owns the refresh semaphore"))
    }
}

pub struct RefreshRuntime {
    pub targets: TargetRegistry,
    pub session_lifecycle: Arc<SessionLifecycle>,
    pub ssh_connections: SshConnectionManager,
    pub sessions: SessionRegistry,
    pub session_monitors: SessionMonitorSupervisor,
    pub control_center: Arc<ControlCenterService>,
}

pub fn start(state: Arc<RefreshRuntime>) -> tokio::task::JoinHandle<()> {
    // Admit startup synchronously. A first reader may arrive before this task is polled.
    let mut created = state.session_lifecycle.subscribe_refresh_requests();
    let mut status_changes = state.ssh_connections.subscribe_status_changes();
    let mut workers = tokio::task::JoinSet::new();
    for descriptor in state.targets.descriptors() {
        schedule_tmux_check(&mut workers, &state, descriptor.id.clone());
        schedule_session_refresh(&mut workers, &state, descriptor.id, true);
    }
    tokio::spawn(async move {
        loop {
            let change = match tokio::select! {
                change = status_changes.recv() => change,
                _ = workers.join_next(), if !workers.is_empty() => { continue; },
                event = created.recv() => {
                    match event {
                        Ok(super::SessionRefreshRequest::Observe(target)) => {
                            if let Ok(target) = ExecutionTarget::new(target.to_string()) {
                                schedule_session_refresh(&mut workers, &state, target, false);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                            // Queued scopes survive a missed wakeup. Claim those only,
                            // without producing another wave of broadcast invalidations.
                            tracing::warn!(target: "polar_station_operation", component="Sessions", event="refresh_wakeup_lagged", count);
                            for descriptor in state.targets.descriptors() {
                                schedule_session_refresh(&mut workers, &state, descriptor.id, false);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    }
                    continue;
                }

            } {
                Ok(change) => change,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    for descriptor in state.targets.descriptors() {
                        if !descriptor.id.is_local() {
                            if let Ok(target) = polar_station_workspace::ExecutionTargetId::new(
                                descriptor.id.to_string(),
                            ) {
                                state.session_lifecycle.request_refresh(target);
                            }
                            schedule_session_refresh(&mut workers, &state, descriptor.id, true);
                        }
                    }
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            let Ok(target) = ExecutionTarget::new(change.target_id.clone()) else {
                continue;
            };
            let Some(change) = state.ssh_connections.current_status_change(target.as_str()) else {
                continue;
            };
            let (lifecycle, generation) = match change.status {
                SshConnectionStatus::Connecting => (SessionLifecycleV1::Connecting, None),
                SshConnectionStatus::Recovering => {
                    let generation = state
                        .ssh_connections
                        .transport_generation(target.as_str())
                        .await;
                    (SessionLifecycleV1::Recovering, generation)
                }
                SshConnectionStatus::Offline => (SessionLifecycleV1::Unavailable, None),
                SshConnectionStatus::Connected => {
                    let generation = state
                        .ssh_connections
                        .transport_generation(target.as_str())
                        .await;
                    (SessionLifecycleV1::Recovering, generation)
                }
            };
            if let Err(error) = state
                .sessions
                .mark_target_lifecycle(&target, lifecycle, generation)
                .await
            {
                warn!(execution_target_id = %target, %error, "Session lifecycle event was rejected");
            }
            if change.status != SshConnectionStatus::Connected {
                state
                    .session_lifecycle
                    .mark_unavailable(target.as_str())
                    .await;
                state.session_monitors.stop_target(&target).await;
            }
            state.control_center.refresh_target_projection(&target, "transport");
            if change.status == SshConnectionStatus::Connected {
                schedule_tmux_check(&mut workers, &state, target.clone());
                // The active worker already awaits this lease and validates its
                // generation after observation. Do not queue its own scan twice.
                if let Ok(target) = polar_station_workspace::ExecutionTargetId::new(target.to_string())
                {
                    state.session_lifecycle.request_refresh_if_idle(target);
                }
            }
        }
    })
}

fn schedule_tmux_check(
    workers: &mut tokio::task::JoinSet<()>,
    state: &RefreshRuntime,
    target: ExecutionTarget,
) {
    let service=state.control_center.clone();
    workers.spawn(async move { service.observe_tmux(target.as_str()).await; });
}

fn schedule_session_refresh(
    workers: &mut tokio::task::JoinSet<()>,
    state: &Arc<RefreshRuntime>,
    target: ExecutionTarget,
    initial: bool,
) {
    let admitted = if initial {
        state.session_lifecycle.begin_refresh(target.as_str())
    } else {
        state
            .session_lifecycle
            .begin_queued_refresh(target.as_str())
    };
    if admitted {
        let state = state.clone();
        workers.spawn(async move {
            refresh_session_registry_target(&state, &target).await;
        });
    }
}

async fn refresh_session_registry_target(state: &RefreshRuntime, target_id: &ExecutionTarget) {
    let owner = &state.session_lifecycle;
    let mut requests = owner.subscribe_refresh_requests();
    let mut transports = state.ssh_connections.subscribe_status_changes();
    let mut retry = 0usize;
    let retry_delays = [1_u64, 2, 5, 10, 30];
    loop {
        let result: Result<()> = async {
            // Take a permit only for active work, before acquiring a connection
            // or a target gate. Never hold it through retry delays.
            let _slot = owner.remote_slot(target_id).await;
            let target = state
                .targets
                .get(target_id.as_str())
                .context("Session target missing")?;
            let gate = target.operation_gate();
            let client = target.managed_client(&state.ssh_connections).await?;
            let generation = state
                .ssh_connections
                .transport_generation(target_id.as_str())
                .await;
            let outcome = owner
                .refresh_target(
                    &client,
                    target_id,
                    &target.descriptor().display_name,
                    target.configuration_revision(),
                    &state.sessions,
                    generation.clone(),
                    &state.ssh_connections,
                    &gate,
                )
                .await?;
            // A transport replacement invalidates even an otherwise valid tmux observation.
            anyhow::ensure!(
                generation
                    == state
                        .ssh_connections
                        .transport_generation(target_id.as_str())
                        .await,
                "Session transport changed during discovery"
            );
            let super::RefreshOutcome::Published { monitor } = outcome else { return Ok(()) };
            // Valid facts are ready for presentation now. Monitor startup may
            // require further remote round trips and must not delay their view.
            state.control_center.refresh_target_projection(target_id, "observation");
            state
                .session_monitors
                .reconcile_target(
                    target_id,
                    client,
                    monitor,
                    generation,
                    Some(target.clone()),
                )
                .instrument(tracing::info_span!(target: "polar_station_operation", "session_monitors_reconcile", component="Sessions", target_id=target_id.as_str()))
                .await?;
            Ok(())
        }
        .await;
        let failed = result.is_err();
        if let Err(error) = result {
            warn!(execution_target_id = %target_id, %error, "Session observation deferred");
            owner.mark_observation_failed(target_id.as_str(), &error).await;
            // Only transport events or actual terminal exit may cancel a healthy stream.
            state
                .control_center
                .refresh_target_projection(target_id, "observation");
        }
        if failed && retry < retry_delays.len() {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(retry_delays[retry]);
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(deadline) => break,
                    event = requests.recv() => {
                        match event {
                            Ok(crate::services::session_lifecycle::SessionRefreshRequest::Observe(target)) if target.as_str() == target_id.as_str() => break,
                            Err(_) => break,
                            _ => {},
                        }
                    }
                    event = transports.recv() => {
                        match event {
                            Ok(change) if change.target_id == target_id.as_str() && change.status == SshConnectionStatus::Connected => break,
                            Err(_) => break,
                            _ => {},
                        }
                    }
                }
            }
            retry += 1;
            continue;
        }
        retry = 0;
        if !owner.finish_refresh(target_id.as_str()) {
            break;
        }
    }
}


