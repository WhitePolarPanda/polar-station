use super::*;
use crate::services::{
    control_center_service::attempt::checkpoint, target_directory::client_output,
};
use polar_station_workspace::{ManagedSessionRecord, SessionKey};
use polar_tmux_core::{TmuxClient, TmuxPane, TmuxSessionBinding};
use sha2::{Digest, Sha256};
use std::time::Duration;
use futures_util::{StreamExt, TryStreamExt};

struct RestartTerminal {
    record: ManagedSessionRecord,
    pane: TmuxPane,
    directory: String,
}

impl RestartTerminal {
    fn original(&self) -> (&str, &str, &str, &str, bool) {
        match &self.record.launch.process {
            ProcessRestoreSpec::CodexAppServer {
                owner_host_id,
                endpoint_id,
                thread_id,
                socket_path,
                tui_workspace,
            } => (
                owner_host_id,
                endpoint_id,
                thread_id,
                socket_path,
                *tui_workspace,
            ),
            _ => unreachable!("restart targets a verified Codex app-server terminal"),
        }
    }

    fn confirmation(&self, state: &CodexStateV1) -> String {
        let facts = serde_json::to_vec(&(
            self.record.id,
            &self.record.execution_target_id,
            &self.record.server_generation,
            &self.record.runtime_tmux_session_id,
            self.original(),
            &self.pane.id,
            self.pane.pid,
            self.pane.dead,
            &self.directory,
            &state.binding.binding_id,
            state.binding.revision,
            &state.turn_id,
        ))
        .expect("typed restart identity");
        format!("restart-codex-{:x}", Sha256::digest(facts))
    }

    fn same_pane(&self, original: &Self) -> bool {
        self.record.id == original.record.id
            && self.record.server_generation == original.record.server_generation
            && self.record.runtime_tmux_session_id == original.record.runtime_tmux_session_id
            && self.original() == original.original()
            && self.pane.id == original.pane.id
            && self.pane.pid == original.pane.pid
            && (self.pane.dead || self.directory == original.directory)
    }
}

async fn read_terminal(
    lifecycle: &SessionLifecycle,
    client: &TmuxClient,
    session: &SessionKey,
) -> Result<RestartTerminal, ControlCenterErrorV1> {
    let target = session.execution_target_id.as_str();
    let reference = session.tmux_session_id.as_str();
    let changed = || {
        error(
            "restart_terminal_changed",
            "The original Codex terminal is no longer available. Refresh before trying again.",
        )
    };
    let record = lifecycle
        .record_for(target, reference)
        .await
        .ok_or_else(changed)?;
    if !matches!(
        record.launch.process,
        ProcessRestoreSpec::CodexAppServer { .. }
    ) {
        return Err(error(
            "restart_terminal_unsupported",
            "Restart requires a Codex terminal opened by Station on its original Host.",
        ));
    }
    if !record.can_restart_codex_in_place() {
        return Err(changed());
    }
    let session = lifecycle
        .resolve(client, target, reference)
        .await
        .map_err(|_| changed())?;
    let panes = client.list_panes(&session).await.map_err(|_| changed())?;
    let [pane] = panes.as_slice() else {
        return Err(changed());
    };
    if !pane.dead && (pane.pid.is_none() || pane.current_command != "codex") {
        return Err(changed());
    }
    let directory = if pane.dead && pane.current_path.is_empty() {
        record
            .launch
            .working_directory
            .clone()
            .ok_or_else(changed)?
    } else {
        pane.current_path.clone()
    };
    validate_agent_cwd(&directory)?;
    Ok(RestartTerminal {
        record,
        pane: pane.clone(),
        directory,
    })
}

fn cycle_error() -> ControlCenterErrorV1 {
    error(
        "restart_confirmation_changed",
        "The Codex turn or terminal changed. Refresh and review before restarting.",
    )
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Versions {
    cli_version: Option<String>,
    app_server_version: Option<String>,
    socket_path: Option<String>,
    managed_codex_version: Option<String>,
    backend: Option<String>,
}

async fn versions(client: &TmuxClient, socket: &str) -> Versions {
    let query = format!(
        "{}; exec \"$station_codex\" app-server daemon version",
        crate::services::target_tools::CODEX_RESOLVE
    );
    let mut result = tokio::time::timeout(
        Duration::from_secs(3),
        client_output(client, &query),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .and_then(|out| serde_json::from_slice::<Versions>(&out).ok())
    .unwrap_or_default();
    if result.socket_path.as_deref() != Some(socket) {
        result.app_server_version = None;
        result.managed_codex_version = None;
        result.backend = None;
    }
    result
}

fn active(state: &CodexStateV1) -> bool {
    matches!(
        state.activity,
        CodexActivityV1::Active | CodexActivityV1::WaitingApproval | CodexActivityV1::WaitingInput
    )
}

pub(crate) struct RestartAuthorization<'a> {
    pub endpoint: &'a str,
    pub thread: &'a str,
    pub terminal: &'a str,
    pub server: Option<&'a str>,
}

impl CodexControlService {
    pub(crate) async fn preview_terminal_restart(
        &self,
        session: &SessionKey,
    ) -> Result<CodexRestartPreviewV1, ControlCenterErrorV1> {
        let lifecycle = self.lifecycle.get().ok_or_else(|| {
            error(
                "session_service_unavailable",
                "Session service is unavailable.",
            )
        })?;
        let network = self
            .network
            .as_ref()
            .ok_or_else(|| error("target_unavailable", "Target service is unavailable."))?;
        let target = network
            .targets
            .get(session.execution_target_id.as_str())
            .ok_or_else(|| {
                error(
                    "target_missing",
                    "The selected machine is no longer configured.",
                )
            })?;
        let client = target
            .managed_client(&network.ssh)
            .await
            .map_err(|e| error("ssh_unavailable", e.to_string()))?;
        let terminal = read_terminal(lifecycle, &client, session).await?;
        let (owner, endpoint, thread, socket, tui_workspace) = terminal.original();
        let (state, original, versions) = tokio::join!(
            self.original_end_state(owner, endpoint, thread),
            self.read_original_thread(owner, endpoint, thread),
            versions(&client, socket),
        );
        let (state, original) = (state?, original?);
        let server = self
            .server_restart_preview(owner, endpoint, thread, &versions)
            .await;
        Ok(CodexRestartPreviewV1 {
            confirmation_id: terminal.confirmation(&state),
            execution_target_id: session.execution_target_id.to_string(),
            endpoint_id: endpoint.into(),
            thread_id: thread.into(),
            title: original.display_name,
            directory: terminal.directory.clone(),
            installed_cli_version: versions.cli_version,
            app_server_version: versions.app_server_version,
            model_provider: original.model_provider,
            model: original.model,
            tui_workspace,
            active: active(&state),
            can_interrupt: active(&state) && state.turn_id.is_some(),
            server,
        })
    }

    pub(crate) async fn restart_terminal(
        &self,
        principal: &str,
        intent_id: &str,
        session: &SessionKey,
        expected: RestartAuthorization<'_>,
        interrupt: bool,
        mut options: CodexRunOptionsV1,
    ) -> Result<(), ControlCenterErrorV1> {
        let lifecycle = self.lifecycle.get().ok_or_else(|| {
            error(
                "session_service_unavailable",
                "Session service is unavailable.",
            )
        })?;
        let network = self
            .network
            .as_ref()
            .ok_or_else(|| error("target_unavailable", "Target service is unavailable."))?;
        let target_id = session.execution_target_id.as_str();
        let target = network.targets.get(target_id).ok_or_else(|| {
            error(
                "target_missing",
                "The selected machine is no longer configured.",
            )
        })?;
        let client = target
            .managed_client(&network.ssh)
            .await
            .map_err(|e| error("ssh_unavailable", e.to_string()))?;
        let terminal = read_terminal(lifecycle, &client, session).await?;
        let (owner, endpoint, thread, socket, _) = terminal.original();
        let state = self.original_end_state(owner, endpoint, thread).await?;
        if (endpoint, thread) != (expected.endpoint, expected.thread)
            || terminal.confirmation(&state) != expected.terminal
        {
            return Err(cycle_error());
        }
        let check = |stage| {
            checkpoint(
                stage,
                Some(target_id),
                Some(endpoint),
                Some(thread),
                Some(session.tmux_session_id.as_str()),
            )
            .map_err(|code| {
                error(
                    code,
                    "The restart request could not be recorded. Refresh before trying again.",
                )
            })
        };
        ensure_codex_launcher(&client, Some(&terminal.directory))
            .await
            .map_err(|e| error("codex_dependency_unavailable", e.to_string()))?;
        if expected.server.is_none() {
            check(if interrupt {
                "interrupting the current Codex turn"
            } else {
                "waiting for the current Codex turn"
            })?;
            self.await_terminal_idle(principal, interrupt.then_some(intent_id), &state)
                .await?;
        }
        let claim=super::super::session_lifecycle::shared_recovery::ClaimedRecovery::for_record(&client,&terminal.record)
            .await.map_err(|e|error("recovery_unavailable",e.to_string()))?;
        let workspace = options.tui_workspace.take();
        let gate = target.operation_gate();
        let restarted_server = if let Some(confirmation) = expected.server {
            let latest = self.original_end_state(owner, endpoint, thread).await?;
            if active(&latest) {
                return Err(server_busy());
            }
            if terminal.confirmation(&latest) != expected.terminal {
                return Err(cycle_error());
            }
            let observation = gate.read().await;
            let verified = read_terminal(lifecycle, &client, session).await?;
            if verified.confirmation(&latest) != expected.terminal {
                return Err(cycle_error());
            }
            drop(observation);
            let daemon_gate = self
                .connection_attempts
                .gate(crate::services::codex_connections::ConnectionKey::LocalDaemonStart)
                .await;
            let _guard = daemon_gate.lock().await;
            let versions = versions(&client, socket).await;
            let preview = self
                .server_restart_preview(owner, endpoint, thread, &versions)
                .await;
            let preview = preview.ok_or_else(server_busy)?;
            if preview.confirmation_id != confirmation
                || !preview.busy_threads.as_ref().is_some_and(Vec::is_empty)
            {
                return Err(server_busy());
            }
            check("restarting the shared Codex app server")?;
            let workspace_flag = workspace.map(|enabled| format!(" -c features.tui_workspace={enabled}"))
                .unwrap_or_default();
            let command = format!(
                "{}; exec \"$station_codex\"{workspace_flag} app-server daemon restart",
                crate::services::target_tools::CODEX_RESOLVE
            );
            client_output(&client, &command)
                .await
                .map_err(|_| {
                    error(
                        "codex_daemon_restart_unknown",
                        "The app server restart result is unknown. Refresh before trying again.",
                    )
                })?;
            true
        } else {
            false
        };
        if restarted_server || !options.is_empty() {
            let result = self
                .open_agent_thread(
                    target_id,
                    endpoint,
                    String::new(),
                    None,
                    CodexTerminalStart {
                        thread_id: Some(thread.into()),
                        yolo: false,
                        options,
                    },
                )
                .await?;
            if result.thread_id != thread {
                return Err(cycle_error());
            }
        }
        let latest = self.original_end_state(owner, endpoint, thread).await?;
        if active(&latest)
            || (!restarted_server && terminal.confirmation(&latest) != expected.terminal)
        {
            return Err(cycle_error());
        }
        let mutation = gate.write().await;
        let current = target
            .managed_client(&network.ssh)
            .await
            .map_err(|e| error("ssh_unavailable", e.to_string()))?;
        let mut verified = read_terminal(lifecycle, &current, session).await?;
        if !verified.same_pane(&terminal) {
            return Err(cycle_error());
        }
        let directory = &terminal.directory;
        let launch = codex_cli_command(socket, thread, Some(directory));
        check("restarting the original tmux Pane")?;
        let binding = TmuxSessionBinding {
            session_id: verified.record.runtime_tmux_session_id.to_string(),
            server_generation: verified.record.server_generation.clone(),
            created_unix_seconds: verified
                .record
                .created_unix_seconds
                .expect("verified creation time"),
            managed_marker: Some(verified.record.id.to_string()),
        };
        current
            .respawn_bound_pane(&binding, &verified.pane, directory, &launch)
            .await
            .map_err(|e| error("codex_restart_failed", e.to_string()))?;
        verified.record.launch.working_directory = Some(directory.clone());
        verified.record.process_completed = false;
        if let Some(claim)=claim {
            claim.finish(&current,&verified.record).await.map_err(|e|error("recovery_unknown",e.to_string()))?;
        }
        let saved = lifecycle.save_session(verified.record).await;
        drop(mutation);
        lifecycle.request_refresh(session.execution_target_id.clone());
        saved.map_err(|_| error("codex_restart_save_failed", "Codex restarted in the original Pane, but the launch options could not be saved. Refresh before trying again."))
    }

    async fn server_restart_preview(
        &self,
        owner: &str,
        endpoint: &str,
        thread: &str,
        versions: &Versions,
    ) -> Option<CodexRestartServerV1> {
        versions.backend.as_ref()?;
        let managed_version = versions.managed_codex_version.as_ref()?;
        let running_version = versions.app_server_version.as_ref()?;
        if owner != self.owner {
            return None;
        }
        let client = self.endpoint(endpoint).await.ok()?;
        let (observed, workspace) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(4), server_threads(&client)),
            server_workspace(&client),
        );
        let (threads, affected_threads, busy_threads) = match observed.ok().and_then(Result::ok) {
            Some(ServerThreads { ids, affected, busy }) => (ids, affected, Some(busy)),
            None => (vec![], vec![], None),
        };
        let facts = serde_json::to_vec(&(
            owner, endpoint, thread, &threads, &versions.socket_path, running_version, managed_version,
        )).ok()?;
        Some(CodexRestartServerV1 {
            confirmation_id: format!("restart-server-{:x}", Sha256::digest(facts)),
            managed_version: managed_version.clone(), affected_threads, busy_threads, tui_workspace: workspace,
        })
    }
}

fn server_busy() -> ControlCenterErrorV1 {
    error("codex_restart_waiting", polar_station_protocol::CODEX_RESTART_DEFERRED_MESSAGE)
}

async fn server_workspace(client: &super::super::codex_endpoint::CodexEndpoint) -> Option<bool> {
    let reply = tokio::time::timeout(Duration::from_secs(1), client.request(
        "experimentalFeature/list", serde_json::json!({}))).await.ok()?.ok()?;
    reply["data"].as_array()?.iter().find(|row| row["name"] == "tui_workspace")?["enabled"].as_bool()
}

pub(crate) struct ServerThreads {
    ids: Vec<String>,
    affected: Vec<String>,
    pub(crate) busy: Vec<String>,
}

/// The loaded list includes conversations opened by other clients. Read only metadata.
pub(crate) async fn server_threads(client: &super::super::codex_endpoint::CodexEndpoint)
    -> Result<ServerThreads, &'static str>
{
    let ids = crate::services::codex_control::loaded(client).await?;
    let mut reads = Vec::with_capacity(ids.len());
    for id in &ids {
        reads.push(read_server_thread(client, id));
    }
    let observations = futures_util::stream::iter(reads).buffered(8).try_collect::<Vec<_>>().await?;
    let mut affected = Vec::with_capacity(observations.len());
    let mut busy_threads = Vec::new();
    for (title, busy) in observations {
        if busy { busy_threads.push(title.clone()); }
        affected.push(title);
    }
    Ok(ServerThreads { ids, affected, busy: busy_threads })
}

async fn read_server_thread(
    client: &super::super::codex_endpoint::CodexEndpoint,
    id: &str,
) -> Result<(String, bool), &'static str> {
    let reply = client.request("thread/read", serde_json::json!({"threadId": id, "includeTurns": false}))
        .await.map_err(super::super::codex_endpoint::RpcFailure::code)?;
    let thread = &reply["thread"];
    if thread["id"].as_str() != Some(id) {
        return Err("codex_restart_thread_mismatch");
    }
    let name = super::super::codex_discovery::thread_name(&thread["name"]).unwrap_or_else(|| id.to_owned());
    let busy = match thread["status"]["type"].as_str() {
        Some("idle" | "notLoaded") => false,
        Some("active") => true,
        _ => return Err("codex_restart_status_unknown"),
    };
    Ok((name, busy))
}
