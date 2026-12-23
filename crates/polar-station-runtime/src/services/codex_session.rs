//! A terminal is optional presentation of an original app-server Thread.
//! Its recovery record stays with the terminal Host; monitoring stays with the owner.
use super::{codex_control::CodexControlService, session_lifecycle::{codex_cli_command, ensure_codex_launcher, SessionLifecycle}};
use polar_station_protocol::*;
use polar_station_settings::CodexControlModeV1;
use polar_station_workspace::{ExecutionTargetId, ProcessRestoreSpec, SessionFact, SessionLaunchSpec};
use std::sync::Arc;

mod restart;

pub(crate) use restart::RestartAuthorization;

fn error(code: &str, message: impl Into<String>) -> ControlCenterErrorV1 {
    ControlCenterErrorV1 { resume: None, code: code.into(), message: message.into() }
}

fn catalog_error_message(code: &str) -> Option<&'static str> {
    Some(match code {
        "profile_missing" => "The saved Profile file is missing on the selected Host. Restore it or choose another Profile for New.",
        "profile_changed" => "The Profile or model catalog changed while being read. Retry after saving the file.",
        "profile_invalid" | "profile_empty" | "profile_unreadable" => "Cannot load this Profile. Check the TOML and file access on the selected Host.",
        "catalog_unreadable" | "catalog_invalid" => "Cannot load model_catalog_json on the App server Host. Check the path and catalog format.",
        "profile_reader_unavailable" | "profile_home_unavailable" => "Cannot inspect Profiles on this Host. Check the Codex App server connection and access to its configuration directory.",
        "profile_provider_mismatch" | "profile_gateway_mismatch" => "The Profile does not match this registered provider and gateway.",
        "profile_model_mismatch" | "profile_model_missing" => "The selected model does not match the Profile catalog.",
        "profile_effort_invalid" => "This model does not support the selected reasoning level.",
        "loaded_settings_conflict" => "Codex returned another model or provider. Check the original Thread before reconnecting.",
        "codex_gateway_catalog_unavailable" => "This gateway requires authentication. Station cannot read its models without credentials.",
        "codex_gateway_address_unsupported" => "The gateway must use an HTTP or HTTPS loopback address on the App server machine.",
        "codex_gateway_ssh_unavailable" => "Could not forward the model request over SSH. Reconnect to the selected Host and retry.",
        "codex_gateway_catalog_timeout" => "The gateway model request timed out after 5 seconds. Retry when the provider is ready.",
        "codex_gateway_http_error" => "The gateway returned an HTTP error for its model list. Check the provider URL and access settings.",
        "codex_gateway_catalog_unreachable" => "Could not reach the gateway on the selected Host. Check the provider is running and the port is correct.",
        "codex_model_not_in_catalog" => "This model is unavailable from the selected provider. Refresh the model list and choose again.",
        "codex_model_required" => "Choose a model for the selected provider.",
        "codex_provider_not_in_catalog" => "This model provider is no longer configured on the App server.",
        "codex_provider_catalog_unavailable" => "Could not load model providers from the App server.",
        "codex_model_catalog_unavailable" => "Could not load models from the App server.",
        "invalid_codex_catalog" => "The model catalog response was invalid.",
        _ => return None,
    })
}

fn resume_yolo_error() -> ControlCenterErrorV1 {
    error("resume_yolo_not_applied", "Codex did not apply YOLO to this conversation. Uncheck YOLO to open it with its current permissions. Active work was not interrupted.")
}

#[derive(Default)]
pub struct CodexTerminalStart {
    pub thread_id: Option<String>,
    pub yolo: bool,
    pub options: CodexRunOptionsV1,
}

impl CodexTerminalStart {
    fn command(self, endpoint_id: String, name: Option<String>, working_directory: Option<String>) -> CodexCommandV1 {
        let Self { thread_id, yolo, options } = self;
        if let Some(thread_id) = thread_id {
            CodexCommandV1::OpenThread { endpoint_id, thread_id, yolo, options }
        } else {
            CodexCommandV1::StartThread { endpoint_id, name, working_directory, yolo, options }
        }
    }
}

impl CodexControlService {
    pub async fn rename_agent_thread(&self, principal: &str, owner: String, endpoint: String, thread: String, name: String) -> Result<(), ControlCenterErrorV1> {
        if !self.config.read().await.endpoints.iter().any(|e| e.id == endpoint && e.owner_host_id == owner) {
            return Err(error("endpoint_changed", "The original app-server endpoint is no longer configured."));
        }
        let response = self.dispatch(principal, true, CodexRequestEnvelopeV1 {
            protocol_version: PROTOCOL_VERSION, api: CodexApiV1::CodexV1,
            request_id: crate::host_identity::random_uuid_v4(), owner_host_id: owner,
            command: CodexCommandV1::RenameThread { endpoint_id: endpoint, thread_id: thread, name },
        }).await;
        match response.result {
            CodexResultV1::Binding { .. } => Ok(()),
            CodexResultV1::Error { code } => Err(error(&code, format!("The original Thread could not be renamed ({code})."))),
            _ => Err(error("invalid_rename_response", "The app server did not confirm the rename.")),
        }
    }

    pub async fn catalog_endpoints(&self) -> Vec<polar_station_settings::CodexEndpointSettingsV1> {
        self.config.read().await.endpoints.clone()
    }

    pub async fn endpoint_states(&self) -> std::collections::BTreeMap<String, String> {
        let config = self.config.read().await.clone();
        let connections = self.endpoints.lock().await;
        config.endpoints.iter().map(|endpoint| {
            let state = if connections.get(&endpoint.id).is_some_and(|c| c.client.connected()) { "Connected" }
                else if endpoint.control_mode == CodexControlModeV1::RemoteHost { "Managed by remote Host" }
                else { "Unavailable · catalog incomplete" };
            (endpoint.id.clone(), state.into())
        }).collect()
    }

    /// Reuse observed app-server facts without issuing another thread request.
    pub(super) async fn status_terminal_metadata(
        &self, target: &str, reference: &str, terminal_name: &str, launch: Option<&SessionLaunchSpec>,
    ) -> Option<(Option<String>, Option<String>)> {
        let exact = launch.and_then(|launch| match &launch.process {
            ProcessRestoreSpec::CodexAppServer { owner_host_id, endpoint_id, thread_id, .. }
            | ProcessRestoreSpec::CodexForwardedCli { owner_host_id, endpoint_id, thread_id, .. } =>
                Some((owner_host_id, endpoint_id, thread_id)),
            _ => None,
        });
        let thread_id = match exact {
            Some((_, _, thread_id)) => thread_id.as_str(),
            None if launch.is_some() => return None,
            None => match polar_station_workspace::SessionKind::from_terminal_name(terminal_name) {
                Some((polar_station_workspace::SessionKind::CodexPlane, id)) => id,
                _ => return None,
            },
        };
        let endpoints = if exact.is_none() { self.catalog_endpoints().await } else { Vec::new() };
        let states = self.states.read().await;
        let candidates = states.values().filter(|state| {
            let binding = &state.binding;
            if binding.thread_id != thread_id { return false; }
            if let Some((owner, endpoint, _)) = exact {
                return binding.owner_host_id == *owner && binding.endpoint_id == *endpoint;
            }
            binding.session.as_ref().is_some_and(|session|
                session.execution_target.as_str() == target && session.tmux_session_id == reference)
                || endpoints.iter().any(|endpoint| endpoint.execution_target_id == target
                    && endpoint.owner_host_id == binding.owner_host_id && endpoint.id == binding.endpoint_id)
        }).collect::<Vec<_>>();
        let title = agreed_status_value(candidates.iter().filter_map(|state|
            state.thread_name.as_deref().and_then(meaningful_thread_name)));
        let permission = agreed_status_value(candidates.iter().filter_map(|state|
            state.metadata.observed_permission.as_deref()));
        (!candidates.is_empty()).then_some((title, permission))
    }

    pub async fn session_catalog(&self, terminals: &mut [SessionRowProjectionV1]) -> Vec<AgentSessionCatalogRowV1> {
        if let Some(lifecycle) = self.lifecycle.get() {
            let available = lifecycle.codex_restart_sessions().await;
            for row in terminals.iter_mut() {
                row.can_restart_codex = row.transport_status == ControlTransportStatusV1::Online
                    && available.get(row.identity.execution_target_id.as_str())
                        .is_some_and(|sessions| sessions.contains(row.identity.tmux_session_id.as_str()));
            }
        }
        let states = self.states.read().await.values().cloned().collect();
        self.catalog_rows(states, terminals).await
    }

    /// Resolve the original conversation without serializing unrelated control state.
    pub async fn original_session_binding(
        &self, owner: &str, target: &str, runtime: &str, reference: Option<&str>, thread: Option<&str>,
    ) -> Option<CodexBindingV1> {
        if owner != self.owner { return None; }
        let mut bindings = self.session_bindings(target, runtime, reference, thread).await.ok()?;
        (bindings.len() == 1).then(|| bindings.remove(0))
    }

    pub(super) async fn session_bindings(
        &self, target: &str, runtime: &str, reference: Option<&str>, thread: Option<&str>,
    ) -> Result<Vec<CodexBindingV1>, &'static str> {
        let owner = self.owner.as_str();
        let saved=self.registered_original(target,reference).await;
        if let Some((stored_owner,_,id))=&saved {
            if owner!=stored_owner || thread.is_some_and(|value|value!=id) { return Err("binding_conflict"); }
        }
        let endpoints: Vec<_> = {
            let config = self.config.read().await;
            if !config.enabled { return Err("codex_disabled"); }
            config.endpoints.iter()
                .filter(|endpoint| endpoint.owner_host_id == owner && endpoint.execution_target_id == target
                    && saved.as_ref().is_none_or(|(_,id,_)|id==&endpoint.id))
                .map(|endpoint| endpoint.id.clone()).collect()
        };
        if endpoints.is_empty() { return Err("endpoint_not_found"); }
        let states = self.states.read().await;
        let matches = states.values().map(|state| &state.binding).filter(|binding| {
            let original = match saved.as_ref().map(|(_,_,id)|id.as_str()).or(thread) {
                Some(thread) => binding.thread_id == thread,
                None => binding.session.as_ref().is_some_and(|session|
                    session.execution_target.as_str() == target && (session.tmux_session_id == runtime
                        || reference == Some(session.tmux_session_id.as_str()))),
            };
            original && binding.owner_host_id == owner && endpoints.contains(&binding.endpoint_id)
        });
        Ok(matches.take(2).cloned().collect())
    }

    async fn registered_original(
        &self,
        target: &str,
        reference: Option<&str>,
    ) -> Option<(String, String, String)> {
        let record = self.lifecycle.get()?.record_for(target, reference?).await?;
        super::session_lifecycle::codex_key(&record.launch.process)
    }

    /// Already observed metadata is optional. It does not authorize sending.
    pub async fn input_thread_context(
        &self, source: &polar_station_session::discovery::SessionSource,
    ) -> Option<polar_station_session::AgentContext> {
        let states = self.states.read().await;
        let state = states.values().find(|state| {
            let binding = &state.binding;
            binding.owner_host_id == source.owner && binding.endpoint_id == source.endpoint
                && binding.thread_id == source.thread
        })?;
        Some(Self::observed_context(state))
    }

    /// Selected Session metadata only. Never project the terminal or agent catalog.
    pub async fn agent_context(
        &self, row: &polar_station_session::SessionView,
    ) -> Option<polar_station_session::AgentContext> {
        if row.kind != "codex_plane" { return None; }
        let binding = self.original_session_binding(&self.owner, &row.target_id, &row.session_id,
            row.managed_reference.as_deref(), row.original_agent_id.as_deref()).await?;
        let states = self.states.read().await;
        let state = states.get(&binding.binding_id).filter(|state| state.binding == binding)?;
        Some(Self::observed_context(state))
    }

    fn observed_context(state: &CodexStateV1) -> polar_station_session::AgentContext {
        polar_station_session::AgentContext {
            title: catalog_title(state),
            preview: state.metadata.preview.clone(),
            status: catalog_status(state).into(),
            updated_at: state.metadata.updated_at,
            project_directory: state.metadata.cwd.clone(),
        }
    }

    async fn catalog_rows(&self, bindings: Vec<CodexStateV1>, terminals: &mut [SessionRowProjectionV1]) -> Vec<AgentSessionCatalogRowV1> {
        // Take one consistent view of all managed terminals for the whole catalog.
        let records = if let Some(lifecycle) = self.lifecycle.get() { lifecycle.snapshot().await.sessions } else { Vec::new() };
        let config = self.config.read().await.clone();
        let mut live = match self.lifecycle.get() {
            Some(lifecycle) => lifecycle.live_codex_presentations(&records).await,
            None => Default::default(),
        };
        let mut rows: Vec<AgentSessionCatalogRowV1> = Vec::new();
        for state in bindings {
            let Some(endpoint) = config.endpoints.iter().find(|e| e.id == state.binding.endpoint_id) else { continue };
            let name = catalog_title(&state);
            let mut status = catalog_status(&state).to_owned();
            let mut associated = self.terminals_for_original(&state,&records).await;
            let only_endpoint=config.endpoints.iter().filter(|ep|
                ep.execution_target_id==endpoint.execution_target_id && ep.owner_host_id==state.binding.owner_host_id).count()==1;
            for terminal in terminals.iter().filter(|row| only_endpoint &&
                row.identity.execution_target_id == endpoint.execution_target_id
                    && row.original_agent_id.as_deref() == Some(state.binding.thread_id.as_str())) {
                if !associated.contains(&terminal.identity) { associated.push(terminal.identity.clone()); }
            }
            let mut per_host = std::collections::BTreeMap::new();
            for terminal in &associated { *per_host.entry(&terminal.execution_target_id).or_insert(0) += 1; }
            if per_host.values().any(|count| *count > 1) { status.push_str(" · Duplicate terminals on Host"); }
            for terminal in terminals.iter_mut().filter(|row| associated.contains(&row.identity)) {
                terminal.display_name = name.clone();
                terminal.detail_label = Some(format!("{} · {}", catalog_project(&state), status));
            }
            let loaded = state.connection == CodexConnectionStateV1::Connected;
            if !loaded && associated.is_empty() { continue; }
            if let Some(existing) = rows.iter_mut().find(|r| r.owner_host_id == state.binding.owner_host_id && r.endpoint_id == endpoint.id && r.thread_id == state.binding.thread_id) {
                for identity in associated { if !existing.terminals.contains(&identity) { existing.terminals.push(identity); } }
                if (loaded, state.metadata.updated_at) > (existing.loaded, existing.metadata.updated_at) {
                    existing.metadata = *state.metadata.clone(); existing.display_name = name; existing.status = status; existing.loaded = loaded;
                }
                continue;
            }
            rows.push(AgentSessionCatalogRowV1 {
                metadata: *state.metadata.clone(),
                live_terminals: live.remove(&(state.binding.owner_host_id.clone(), endpoint.id.clone(), state.binding.thread_id.clone())).unwrap_or_default(),
                terminals: associated,
                terminal_aliases: Vec::new(),
                execution_target_id: endpoint.execution_target_id.clone(), owner_host_id: state.binding.owner_host_id,
                endpoint_id: endpoint.id.clone(), thread_id: state.binding.thread_id,
                display_name: name, status, loaded,
            });
        }
        rows.sort_by(|a,b| (&a.execution_target_id, &a.metadata.cwd, &a.display_name, &a.thread_id).cmp(&(&b.execution_target_id, &b.metadata.cwd, &b.display_name, &b.thread_id)));
        rows
    }

    pub async fn original_terminals(&self, state: &CodexStateV1) -> Vec<SessionIdentityV1> {
        let records = if let Some(lifecycle) = self.lifecycle.get() { lifecycle.snapshot().await.sessions } else { Vec::new() };
        self.terminals_for_original(state,&records).await
    }

    async fn terminals_for_original(&self, state: &CodexStateV1, records:&[polar_station_workspace::ManagedSessionRecord]) -> Vec<SessionIdentityV1> {
        let mut associated = Vec::new();
        for record in records {
            if matches!(record.status, polar_station_workspace::SessionRecoveryStatus::Ended | polar_station_workspace::SessionRecoveryStatus::Manual) { continue; }
            if matches!(&record.launch.process,
                ProcessRestoreSpec::CodexAppServer { owner_host_id, endpoint_id, thread_id, .. }
                | ProcessRestoreSpec::CodexForwardedCli { owner_host_id, endpoint_id, thread_id, .. }
                if owner_host_id == &state.binding.owner_host_id && endpoint_id == &state.binding.endpoint_id && thread_id == &state.binding.thread_id) {
                associated.push(SessionIdentityV1 { execution_target_id:record.execution_target_id.to_string(), tmux_session_id:record.reference() });
            }
        }
        let aliases: Vec<_> = self.states.read().await.values().filter(|s| s.binding.owner_host_id == state.binding.owner_host_id
            && s.binding.endpoint_id == state.binding.endpoint_id && s.binding.thread_id == state.binding.thread_id)
            .filter_map(|s| s.binding.session.clone()).collect();
        for session in &aliases {
            // A runtime $ID and its managed reference are one terminal. An
            // ended record must not resurrect a stale catalog association.
            let record = records.iter().find(|r| r.execution_target_id.as_str() == session.execution_target.as_str()
                && (r.reference() == session.tmux_session_id || r.runtime_tmux_session_id.as_str() == session.tmux_session_id));
            if record.is_none() {
                if let Some(lifecycle) = self.lifecycle.get() {
                    let (facts, available) = lifecycle.list_sessions(session.execution_target.as_str()).await;
                    if available && !facts.iter().any(|f| f.identity.tmux_session_id.as_str() == session.tmux_session_id) { continue; }
                }
            }
            if record.is_none_or(|r| !matches!(r.status, polar_station_workspace::SessionRecoveryStatus::Ended | polar_station_workspace::SessionRecoveryStatus::Manual)
                && super::session_lifecycle::codex_key(&r.launch.process).is_some_and(|(owner,ep,id)|
                    owner==state.binding.owner_host_id && ep==state.binding.endpoint_id && id==state.binding.thread_id)) {
                let identity = SessionIdentityV1 { execution_target_id:session.execution_target.to_string(),
                    tmux_session_id:record.map_or_else(|| session.tmux_session_id.clone(), |r| r.reference()) };
                if !associated.contains(&identity) { associated.push(identity); }
            }
        }
        associated.sort_by(|a,b| (&a.execution_target_id,&a.tmux_session_id).cmp(&(&b.execution_target_id,&b.tmux_session_id)));
        associated
    }

    /// Create/resume a real Codex Thread without allocating a tmux terminal.
    /// Both local and SSH endpoints are addressed through their configured owner.
    pub async fn open_agent_thread(
        &self, target_id: &str, endpoint_id: &str, name: String,
        directory: Option<String>, start: CodexTerminalStart,
    ) -> Result<CodexBindingV1, ControlCenterErrorV1> {
        let endpoint = self.config.read().await.endpoints.iter()
            .find(|e| e.id == endpoint_id && e.execution_target_id == target_id)
            .cloned().ok_or_else(||error("endpoint_changed","The Codex app-server endpoint is not configured on the selected Host."))?;
        let known_thread = start.thread_id.as_deref().filter(|_| !start.options.fork);
        super::control_center_service::attempt::checkpoint("waiting for Codex",Some(target_id),Some(endpoint_id),known_thread,None)
            .map_err(|code|error(code,"Unable to start the Codex request."))?;
        let command = start.command(endpoint.id, Some(name), directory);
        let response = self.dispatch("desktop-agent-session", true, CodexRequestEnvelopeV1 {
            protocol_version:PROTOCOL_VERSION,api:CodexApiV1::CodexV1,
            request_id:crate::host_identity::random_uuid_v4(),
            owner_host_id:endpoint.owner_host_id,command,
        }).await;
        match response.result {
            CodexResultV1::Binding { binding: Some(state) } => Ok(state.binding),
            CodexResultV1::Error { code } if code == "resume_yolo_not_applied" => Err(resume_yolo_error()),
            CodexResultV1::Error { code } if code == "resume_provider_mismatch" =>
                Err(error(&code, "Resume uses the original model provider. Fork the conversation to change providers.")),
            CodexResultV1::Error { code } if code == "resume_model_options_not_applied" =>
                Err(error(&code, "Codex kept the running conversation's model settings. Wait for it to become idle or restart it.")),
            CodexResultV1::Error { code } if catalog_error_message(&code).is_some() =>
                Err(error(&code, catalog_error_message(&code).unwrap_or_default())),
            CodexResultV1::Error { code } => Err(error(&code,format!("Codex app-server rejected the session operation ({code}); refresh the original Thread before retrying."))),
            _ => Err(error("codex_identity_missing","The app server did not confirm an original Thread ID; refresh before retrying.")),
        }
    }

    /// P3: expose the original app-server's private local or SSH-forwarded
    /// socket to a *client-Host-local* Codex CLI in that Host's tmux. This
    /// preflight is used before creating a new original Thread, so unsupported
    /// remote-owner settings do not accidentally create an orphan Agent.
    pub async fn preflight_local_cli_plane(&self, target_id: &str, endpoint_id: &str) -> Result<(), ControlCenterErrorV1> {
        let config = self.config.read().await;
        let endpoint = config.endpoints.iter().find(|e| e.id == endpoint_id && e.execution_target_id == target_id)
            .ok_or_else(||error("endpoint_changed", "The original Codex endpoint is no longer configured on this Host."))?;
        if endpoint.owner_host_id != self.owner || endpoint.control_mode == CodexControlModeV1::RemoteHost {
            return Err(error("local_cli_requires_direct_endpoint", "Local CLI is available for local and SSH Direct endpoints owned by this Station Host. Use the remote tmux plane for a peer-owned endpoint."));
        }
        drop(config);
        let network = self.network.as_ref().ok_or_else(||error("target_unavailable", "The Station target registry is unavailable."))?;
        let local = ExecutionTargetId::local();
        let target = network.targets.get(local.as_str()).ok_or_else(||error("local_target_missing", "This Station Host has no local tmux target."))?;
        let terminal = target.managed_client(&network.ssh).await.map_err(|e|error("local_tmux_unavailable",e.to_string()))?;
        ensure_codex_launcher(&terminal, None).await.map_err(|e|error("local_codex_unavailable",e.to_string()))?;
        self.endpoint(endpoint_id).await.map_err(|code|error(code,"The original app-server local socket or SSH forward is unavailable."))?;
        Ok(())
    }

    /// Create an optional local operation plane, never a second Agent. A
    /// forwarded CLI must be reopened explicitly when its socket lease expires.
    pub async fn create_local_cli_plane(
        &self, target_id: &str, endpoint_id: &str, binding: &CodexBindingV1,
    ) -> Result<SessionFact, ControlCenterErrorV1> {
        self.preflight_local_cli_plane(target_id, endpoint_id).await?;
        if binding.endpoint_id != endpoint_id || binding.owner_host_id != self.owner {
            return Err(error("codex_identity_mismatch", "The original Thread belongs to a different endpoint or owner."));
        }
        let endpoint = self.endpoint(endpoint_id).await.map_err(|code|error(code,"The original app-server endpoint has disconnected."))?;
        if !endpoint.connected() { return Err(error("codex_unavailable", "The original app-server socket forward is disconnected.")); }
        // A read proves the target Thread identity without creating work.
        let read = endpoint.request("thread/read", serde_json::json!({"threadId": binding.thread_id, "includeTurns": false}))
            .await.map_err(|failure|error(failure.code(), "Cannot verify the original Thread before opening its CLI."))?;
        if read.pointer("/thread/id").and_then(serde_json::Value::as_str) != Some(binding.thread_id.as_str()) {
            return Err(error("thread_mismatch", "The app-server did not confirm the requested original Thread."));
        }
        let lifecycle = self.lifecycle.get().ok_or_else(||error("session_service_unavailable", "Session lifecycle is unavailable."))?;
        let network = self.network.as_ref().ok_or_else(||error("target_unavailable", "Target registry is unavailable."))?;
        let local = ExecutionTargetId::local();
        let target = network.targets.get(local.as_str()).ok_or_else(||error("local_target_missing", "The Station Host local terminal is unavailable."))?;
        let gate = target.operation_gate(); let _guard = gate.write().await;
        let terminal = target.managed_client(&network.ssh).await.map_err(|e|error("local_tmux_unavailable",e.to_string()))?;
        if let Some(record) = self.existing_terminal(&terminal, local.as_str(), &binding.thread_id).await? {
            self.recover_terminal_binding(&record, &binding.owner_host_id, &binding.endpoint_id, &binding.thread_id).await?;
            return Ok(record);
        }
        let thread = history_thread(&read["thread"]);
        validate_agent_cwd(&thread.cwd)?;
        let name = terminal_name(&thread.thread_id)?;
        let socket_path = endpoint.local_socket_path().to_owned();
        let agent_local = self.config.read().await.endpoints.iter().any(|e| e.id == endpoint_id && e.control_mode == CodexControlModeV1::Local);
        let terminal_cwd = if agent_local { thread.cwd.clone() } else { std::env::var("HOME").map_err(|_|error("local_directory_missing","Cannot resolve the local terminal directory."))? };
        ensure_codex_launcher(&terminal, Some(&terminal_cwd)).await.map_err(|e|error("codex_dependency_unavailable",e.to_string()))?;
        let mut launch = SessionLaunchSpec::shell(name, Some(&terminal_cwd));
        launch.process = ProcessRestoreSpec::CodexForwardedCli {
            owner_host_id: binding.owner_host_id.clone(), endpoint_id: endpoint_id.into(),
            thread_id: binding.thread_id.clone(), socket_path: socket_path.clone(),
        };
        let command = codex_cli_command(&socket_path, &binding.thread_id, Some(&thread.cwd));
        let record = lifecycle.create_with_public_name(&terminal, local.clone(), launch, Some(command), true).await
            .map_err(|e|error("local_cli_failed",format!("Original Thread {} is unchanged; its local CLI plane failed: {e}",binding.thread_id)))?;
        lifecycle.request_refresh(local.clone());
        Ok(lifecycle.created_fact(&record, &target.descriptor().display_name,
            network.ssh.transport_generation(local.as_str()).await).await)
    }

    pub async fn end_rpc(&self, principal: &str, owner: &str, command: CodexCommandV1) -> Result<CodexResultV1, ControlCenterErrorV1> {
        let response = self.dispatch(principal, true, CodexRequestEnvelopeV1 {
            protocol_version: PROTOCOL_VERSION, api: CodexApiV1::CodexV1,
            request_id: crate::host_identity::random_uuid_v4(), owner_host_id: owner.into(), command,
        }).await;
        match response.result {
            CodexResultV1::Error { code } if code == Self::HISTORY_MIGRATION_REQUIRED =>
                Err(error(&code, super::codex_conversation::MIGRATION_NOTICE)),
            CodexResultV1::Error { code } if code == "thread_release_pending" => Err(error(&code, "Station has stopped this task, closed its terminals and released its subscription. The app server still reports the conversation loaded; another client or its unload delay may be holding it. History is kept for Resume.")),
            CodexResultV1::Error { code } => Err(error(&code, format!("Cannot confirm the original Codex operation ({code}). Refresh its current state before retrying."))),
            result => Ok(result),
        }
    }

    pub async fn check_notice_origin(&self, origin: &polar_station_inbox::CodexCompletionOrigin) -> Result<(), ControlCenterErrorV1> {
        if self.config.read().await.endpoints.iter().any(|e| e.id == origin.endpoint_id
            && e.owner_host_id == origin.owner_host_id && e.execution_target_id == origin.execution_target_id) {
            Ok(())
        } else {
            Err(error("endpoint_changed", "The original Codex endpoint is no longer configured for this target."))
        }
    }

    /// Verify the active terminal of the stored thread without starting it.
    pub async fn current_notice_terminal(&self, origin: &polar_station_inbox::CodexCompletionOrigin, resolve_conflict: bool)
        -> Result<Option<super::session_lifecycle::PublishedSession>, ControlCenterErrorV1>
    {
        self.check_notice_origin(origin).await?;
        let lifecycle = self.lifecycle.get().ok_or_else(|| error("target_offline", "The terminal host is unavailable."))?;
        let target_id = &origin.execution_target_id;
        let target = self.network.as_ref().and_then(|n| n.targets.get(target_id))
            .ok_or_else(|| error("target_offline", "The terminal host is unavailable."))?;
        let revision = target.configuration_revision();
        let candidates = lifecycle.thread_terminals(target_id, revision, &origin.thread_id).await
            .ok_or_else(|| error("target_offline", "The terminal host has no current observation."))?;
        if candidates.is_empty() { return Ok(None); }
        let sole_endpoint = self.config.read().await.endpoints.iter().filter(|e| e.execution_target_id == *target_id).count() == 1;
        let known_endpoint = sole_endpoint || self.original_session_binding(&origin.owner_host_id, target_id, "", None, Some(&origin.thread_id))
            .await.is_some_and(|binding| binding.endpoint_id == origin.endpoint_id);
        let mut verified = Vec::new();
        let mut unverified = Vec::new();
        let mut other_endpoint = false;
        for candidate in candidates {
            let recorded = lifecycle.record_for(target_id, candidate.fact.identity.tmux_session_id.as_str()).await;
            match recorded.as_ref().map(|r| &r.launch.process) {
                Some(ProcessRestoreSpec::CodexAppServer { owner_host_id, endpoint_id, thread_id, .. }
                    | ProcessRestoreSpec::CodexForwardedCli { owner_host_id, endpoint_id, thread_id, .. }) => {
                    if owner_host_id == &origin.owner_host_id && endpoint_id == &origin.endpoint_id && thread_id == &origin.thread_id {
                        verified.push(candidate);
                    } else {
                        other_endpoint = true;
                    }
                }
                _ if known_endpoint => verified.push(candidate),
                _ => unverified.push(candidate),
            }
        }
        if verified.len() == 1 && unverified.is_empty() { return Ok(verified.pop()); }
        if verified.is_empty() && unverified.is_empty() && other_endpoint {
            return Err(error("terminal_endpoint_changed", "The terminal belongs to a different Codex endpoint."));
        }
        if resolve_conflict {
            verified.extend(unverified);
            let result = self.end_rpc("mobile-notice-terminal", &origin.owner_host_id, CodexCommandV1::GetThreadBinding {
                endpoint_id: origin.endpoint_id.clone(), thread_id: origin.thread_id.clone(),
            }).await?;
            if let CodexResultV1::Binding { binding: Some(state) } = result {
                if state.binding.owner_host_id != origin.owner_host_id || state.binding.endpoint_id != origin.endpoint_id || state.binding.thread_id != origin.thread_id {
                    return Err(error("terminal_endpoint_changed", "The original Codex binding changed."));
                }
                if let Some(key) = state.binding.session.filter(|key| key.execution_target.as_str() == target_id) {
                    let selected = verified.iter().position(|p| p.fact.identity.tmux_session_id.as_str() == key.tmux_session_id
                        || p.binding.as_ref().is_some_and(|b| b.session_id == key.tmux_session_id));
                    if let Some(index) = selected { return Ok(Some(verified.swap_remove(index))); }
                }
            }
        }
        Err(error("terminal_ambiguous", "The original terminal could not be uniquely verified."))
    }

    pub async fn notice_terminal(&self, origin: &polar_station_inbox::CodexCompletionOrigin, resume: bool)
        -> Result<Option<super::session_lifecycle::PublishedSession>, ControlCenterErrorV1>
    {
        if let Some(current) = self.current_notice_terminal(origin, true).await? { return Ok(Some(current)); }
        if !resume {
            self.read_original_thread(&origin.owner_host_id, &origin.endpoint_id, &origin.thread_id).await?;
            return Ok(None);
        }
        let fact = Box::pin(self.create_terminal(origin.execution_target_id.clone(), Some(origin.endpoint_id.clone()), None, None, None,
            CodexTerminalStart { thread_id: Some(origin.thread_id.clone()), ..Default::default() })).await?;
        self.current_notice_terminal(origin, true).await?
            .filter(|p| p.fact.identity == fact.identity)
            .map(Some).ok_or_else(|| error("terminal_changed", "The terminal was resumed. Its current binding is not yet available."))
    }

    pub async fn read_original_thread(&self, owner: &str, endpoint: &str, thread: &str) -> Result<CodexHistoryThreadV1, ControlCenterErrorV1> {
        match self.end_rpc("desktop-thread-read", owner, CodexCommandV1::ReadThread { endpoint_id:endpoint.into(), thread_id:thread.into(), file_reference: None }).await? {
            CodexResultV1::Thread { thread, .. } => Ok(thread),
            _ => Err(error("invalid_thread_response", "Cannot read the original conversation.")),
        }
    }

    pub async fn history_detail_entry(&self, target: &str, endpoint: &str, thread_id: String, upgrade: Option<String>) -> Result<SessionEditorResultV1, ControlCenterErrorV1> {
        let owner = self.config.read().await.endpoints.iter().find(|e|e.id == endpoint && e.execution_target_id == target)
            .map(|e|e.owner_host_id.clone()).ok_or_else(||error("endpoint_changed","The app server no longer belongs to this Host."))?;
        let command = match upgrade {
            Some(expected_revision) => CodexCommandV1::UpgradeHistory { endpoint_id: endpoint.into(), thread_id, expected_revision },
            None => CodexCommandV1::ReadHistoryDetail { endpoint_id:endpoint.into(), thread_id },
        };
        match self.end_rpc("desktop-history-detail", &owner, command).await? {
            CodexResultV1::HistoryDetail { detail } => Ok(SessionEditorResultV1::HistoryDetail { detail }),
            _ => Err(error("invalid_history_response","The Host returned no conversation details.")),
        }
    }

    pub(super) async fn check_session_endpoint(&self, target: &str, endpoint: &str) -> Result<SessionEditorResultV1, ControlCenterErrorV1> {
        let owner = self.config.read().await.endpoints.iter()
            .find(|entry| entry.id == endpoint && entry.execution_target_id == target)
            .map(|entry| entry.owner_host_id.clone())
            .ok_or_else(|| error("endpoint_changed", "The app server no longer belongs to this Host."))?;
        let response = self.dispatch("desktop-endpoint-check", true, CodexRequestEnvelopeV1 {
            protocol_version: PROTOCOL_VERSION,
            api: CodexApiV1::CodexV1,
            request_id: crate::host_identity::random_uuid_v4(),
            owner_host_id: owner,
            command: CodexCommandV1::CheckEndpoint { endpoint_id: endpoint.into() },
        }).await;
        match response.result {
            CodexResultV1::EndpointReady => Ok(SessionEditorResultV1::EndpointReady),
            CodexResultV1::Error { code } => Err(error(&code, format!("Could not connect to app server {endpoint} ({code})."))),
            _ => Err(error("invalid_endpoint_response", "The Host did not confirm the app server connection.")),
        }
    }

    pub(super) async fn read_run_profiles(&self, target: &str, endpoint: &str, model_provider: String, cwd: String, thread_id: Option<String>) -> Result<SessionEditorResultV1, ControlCenterErrorV1> {
        let owner = self.config.read().await.endpoints.iter()
            .find(|entry| entry.id == endpoint && entry.execution_target_id == target)
            .map(|entry| entry.owner_host_id.clone())
            .ok_or_else(|| error("endpoint_changed", "The App server changed."))?;
        let command = CodexCommandV1::ReadRunProfiles { endpoint_id: endpoint.into(), model_provider: model_provider.clone(), cwd, thread_id: thread_id.clone() };
        let remembered = if thread_id.is_none() {
            self.ledger.profile_preference(target, &model_provider).map_err(|_|error("profile_store","Cannot read the last Profile."))?
        } else { None };
        let result = self.end_rpc("desktop-codex-run-profiles", &owner, command).await;
        let mut profiles = match result {
            Ok(CodexResultV1::RunProfiles { profiles }) => profiles,
            other => {
                let code = other.err().map(|e| e.code).unwrap_or_else(||"profile_reader_unavailable".into());
                let mut unavailable = CodexProfilesV1::default();
                unavailable.errors.insert(String::new(), format!("Cannot read Profiles on {target} ({code})."));
                unavailable
            }
        };
        if thread_id.is_none() { profiles.remembered = remembered; }
        Ok(SessionEditorResultV1::RunProfiles { profiles })
    }

    pub(super) async fn read_run_catalog(&self, target: &str, endpoint: &str, model_provider: Option<String>) -> Result<SessionEditorResultV1, ControlCenterErrorV1> {
        let owner = self.config.read().await.endpoints.iter()
            .find(|entry| entry.id == endpoint && entry.execution_target_id == target)
            .map(|entry| entry.owner_host_id.clone())
            .ok_or_else(|| error("endpoint_changed", "The app server no longer belongs to this machine."))?;
        let command = CodexCommandV1::ReadRunCatalog { endpoint_id: endpoint.into(), model_provider };
        let result = self.end_rpc("desktop-codex-run-catalog", &owner, command).await.map_err(|mut failure| {
            failure.message = catalog_error_message(&failure.code).unwrap_or("Could not load the model catalog. Check the App server connection.").into();
            failure
        })?;
        match result {
            CodexResultV1::RunCatalog { catalog } => Ok(SessionEditorResultV1::RunCatalog { catalog }),
            _ => Err(error("invalid_codex_catalog", "The app server did not return a model catalog.")),
        }
    }

    pub async fn history_entries(&self, target: &str, endpoint: &str, cursor: Option<String>, search_term: Option<String>, archived: bool, include_subagents: bool) -> Result<SessionEditorResultV1, ControlCenterErrorV1> {
        let owner = self.config.read().await.endpoints.iter().find(|e| e.id == endpoint && e.execution_target_id == target)
            .map(|e| e.owner_host_id.clone()).ok_or_else(|| error("endpoint_changed", "The app-server no longer belongs to this machine."))?;
        let response = self.dispatch("desktop-history", true, CodexRequestEnvelopeV1 {
            protocol_version: PROTOCOL_VERSION, api: CodexApiV1::CodexV1,
            request_id: crate::host_identity::random_uuid_v4(), owner_host_id: owner,
            command: CodexCommandV1::ListHistory { endpoint_id: endpoint.into(), cursor, search_term, archived, include_subagents },
        }).await;
        match response.result {
            CodexResultV1::Error { code } => Err(error(&code, format!("Cannot load history from app-server {endpoint} ({code}). Retry the history query."))),
            CodexResultV1::History { threads, next_cursor } => Ok(SessionEditorResultV1::History { threads, next_cursor }),
            _ => Err(error("invalid_history_response", "The app-server returned no history page.")),
        }
    }

    pub async fn directory_entries(&self, target: &str, endpoint: &str, path: &str) -> Result<Vec<String>, ControlCenterErrorV1> {
        let owner = self.config.read().await.endpoints.iter().find(|e| e.id == endpoint && e.execution_target_id == target)
            .map(|e| e.owner_host_id.clone()).ok_or_else(|| error("endpoint_changed", "The endpoint no longer belongs to this machine."))?;
        match self.end_rpc("desktop-directory", &owner, CodexCommandV1::ReadDirectory { endpoint_id: endpoint.into(), path: path.into() }).await? {
            CodexResultV1::Directories { paths } => Ok(paths),
            _ => Err(error("invalid_directory_response", "The selected endpoint returned no directory listing.")),
        }
    }

    async fn terminal_original(
        &self,
        session: &polar_station_workspace::SessionKey,
    ) -> Result<Option<(String, String, String)>, ControlCenterErrorV1> {
        let original = self.registered_original(session.execution_target_id.as_str(),Some(session.tmux_session_id.as_str())).await;
        match original {
            Some(value) => Ok(Some(value)),
            None => {
                let mut originals = self
                .states
                .read()
                .await
                .values()
                .filter(|s| {
                    s.binding.session.as_ref().is_some_and(|key| {
                        key.execution_target.as_str() == session.execution_target_id.as_str()
                            && key.tmux_session_id == session.tmux_session_id.as_str()
                    })
                })
                .map(|s| {
                    (
                        s.binding.owner_host_id.clone(),
                        s.binding.endpoint_id.clone(),
                        s.binding.thread_id.clone(),
                    )
                }).collect::<std::collections::BTreeSet<_>>();
                if originals.len()>1 {
                    return Err(error("original_thread_ambiguous", "This terminal has multiple original Codex Threads; no source was chosen."));
                }
                Ok(originals.pop_first())
            },
        }
    }

    /// Read the actual harness session context without resuming or sending a turn.
    pub async fn terminal_file_reference(
        &self,
        session: &polar_station_workspace::SessionKey,
        path: &str,
    ) -> Result<Option<(polar_station_resources::FileOrigin, String)>, ControlCenterErrorV1> {
        self.terminal_file_source(session, path)
            .await
            .map(|source| source.map(|(origin, path, _)| (origin, path)))
    }

    pub(super) async fn terminal_file_source(
        &self,
        session: &polar_station_workspace::SessionKey,
        path: &str,
    ) -> Result<Option<(polar_station_resources::FileOrigin, String, polar_station_store_sqlite::DownloadCodexSession)>, ControlCenterErrorV1> {
        let Some((owner, endpoint, thread)) = self.terminal_original(session).await? else {
            return Ok(None);
        };
        self.original_thread_file_source(owner, endpoint, thread,
            Some(session.tmux_session_id.as_str().into()), path).await.map(Some)
    }

    pub(super) async fn original_thread_file_source(
        &self, owner: String, endpoint: String, thread: String, terminal_session_id: Option<String>, path: &str,
    ) -> Result<(polar_station_resources::FileOrigin, String, polar_station_store_sqlite::DownloadCodexSession), ControlCenterErrorV1> {
        let source = self.config.read().await.endpoints.iter()
            .find(|e| e.id==endpoint && e.owner_host_id==owner).cloned()
            .ok_or_else(|| error("session_target_unavailable", "The original session endpoint is unavailable."))?;
        let download_session = polar_station_store_sqlite::DownloadCodexSession {
            owner_host_id: owner.clone(),
            endpoint_id: endpoint.clone(),
            session_id: thread.clone(),
        };
        // A complete absolute target is authoritative even when the app-server
        // is offline. Explicit ./ and ../ paths likewise keep their cwd meaning.
        if std::path::Path::new(path).is_absolute() {
            return Ok((polar_station_resources::FileOrigin {
                execution_target_id:source.execution_target_id,cwd:None,
                terminal_session_id,
            }, path.into(), download_session));
        }
        // File identification is complete. Read only source
        // metadata; never reinterpret the clicked path using conversation history.
        let read=self.end_rpc("desktop-file-reference", &owner, CodexCommandV1::ReadThread {
            endpoint_id:endpoint.clone(),thread_id:thread,
            file_reference:None,
        }).await;
        let (cwd,path)=match read {
            Ok(CodexResultV1::Thread { thread, .. }) if thread.thread_id == download_session.session_id => (Some(thread.cwd),path.to_owned()),
            Err(failure) => return Err(failure),
            _ => return Err(error("invalid_thread_response", "Cannot read the original conversation.")),
        };
        let cwd=cwd.filter(|v|std::path::Path::new(v).is_absolute());
        if !std::path::Path::new(&path).is_absolute() && cwd.is_none() {
            return Err(error(
                "session_directory_unavailable",
                "The Codex session working directory is unavailable.",
            ));
        }
        // Resource targets belong to this Host's registry. Peer settings use
        // the peer's target IDs (often "local"), not our SSH target aliases.
        if !self.config.read().await.endpoints.contains(&source) {
            return Err(error("session_target_changed", "The source endpoint changed while resolving the file; retry."));
        }
        Ok((polar_station_resources::FileOrigin {
            execution_target_id: source.execution_target_id,
            cwd,
            terminal_session_id,
        }, path, download_session))
    }
    pub async fn terminal_end_state(
        &self,
        session: &polar_station_workspace::SessionKey,
    ) -> Result<Option<CodexStateV1>, ControlCenterErrorV1> {
        let original = self.terminal_original(session).await?;
        let Some((owner, endpoint, thread)) = original else {
            return Ok(None);
        };
        self.original_end_state(&owner, &endpoint, &thread)
            .await
            .map(Some)
    }

    pub async fn original_end_state(&self, owner: &str, endpoint: &str, thread: &str) -> Result<CodexStateV1, ControlCenterErrorV1> {
        let result = self.end_rpc("desktop-session-end", owner, CodexCommandV1::GetBindings).await?;
        let CodexResultV1::Bindings { bindings } = result else { return Err(error("codex_state_unavailable", "The original Codex task could not be verified.")) };
        let state = bindings.into_iter().find(|s| s.binding.owner_host_id == owner && s.binding.endpoint_id == endpoint && s.binding.thread_id == thread)
            .ok_or_else(|| error("codex_state_unavailable", "The original Codex task could not be verified; refresh before ending it."))?;
        if state.connection != CodexConnectionStateV1::Connected {
            return Err(error("codex_state_unavailable", "The original app-server is disconnected; the terminal was kept."));
        }
        Ok(state)
    }

    pub async fn stop_terminal_task(&self, principal: &str, intent_id: &str, state: CodexStateV1) -> Result<(), ControlCenterErrorV1> {
        self.await_terminal_idle(principal, Some(intent_id), &state).await
    }

    pub(super) async fn await_terminal_idle(&self, principal: &str, interrupt_intent: Option<&str>, state: &CodexStateV1) -> Result<(), ControlCenterErrorV1> {
        let owner = state.binding.owner_host_id.clone();
        let binding_id = state.binding.binding_id.clone();
        let turn = state.turn_id.clone();
        let mut changes = self.publisher.subscribe();
        let interrupt_error = if let Some(intent_id) = interrupt_intent.filter(|_| matches!(state.activity, CodexActivityV1::Active | CodexActivityV1::WaitingApproval | CodexActivityV1::WaitingInput)) {
            let turn_id = turn.clone().ok_or_else(|| error("codex_turn_unknown", "The active Codex task identity is unavailable."))?;
            let result = self.end_rpc(principal, &owner, CodexCommandV1::Interrupt { binding_id: binding_id.clone(),
                expected_revision: state.binding.revision, intent_id: intent_id.into(), turn_id }).await;
            match result {
                Ok(CodexResultV1::Receipt { receipt: Some(r) }) if r.status == CodexSubmissionStatusV1::Accepted => None,
                Err(error) => Some(error),
                _ => Some(error("codex_stop_unknown", "The Codex interrupt result is not confirmed; the terminal was kept.")),
            }
        } else { None };
        let completed = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let current = self.end_rpc(principal, &owner, CodexCommandV1::GetBinding { binding_id: binding_id.clone() }).await?;
                let CodexResultV1::Binding { binding: Some(current) } = current else {
                    return Err(error("codex_state_unavailable", "The original Codex task could not be verified."));
                };
                if current.binding.thread_id != state.binding.thread_id || current.binding.revision != state.binding.revision
                    || current.turn_id != turn {
                    return Err(error("codex_task_changed", "The Codex task changed. Review the new task before trying again."));
                }
                if current.connection != CodexConnectionStateV1::Connected {
                    return Err(error("codex_stop_unknown", "The original app-server disconnected; the terminal was kept."));
                }
                if matches!(current.activity, CodexActivityV1::Idle | CodexActivityV1::Completed | CodexActivityV1::Failed | CodexActivityV1::Interrupted) {
                    return Ok(());
                }
                // A task may complete naturally before interrupt admission. Only
                // fresh terminal evidence for the same task resolves that race.
                if let Some(error) = &interrupt_error { return Err(error.clone()); }
                // Observe the existing publisher; do not poll or hold the mutation lane.
                if changes.recv().await.is_err() { return Err(error("codex_stop_unknown", "Codex observation changed; refresh before retrying.")); }
            }
        }).await;
        completed.unwrap_or_else(|_| Err(if interrupt_intent.is_some() {
            error("codex_stop_unknown", "Codex has not confirmed stopping the task. The terminal was kept; refresh its state.")
        } else {
            error("codex_task_still_running", "The current Codex turn is still running. Refresh before trying again.")
        }))
    }
}
impl CodexControlService {
    pub fn attach_session_lifecycle(self: &Arc<Self>, lifecycle: Arc<SessionLifecycle>) {
        let _ = lifecycle.codex.set(Arc::downgrade(self));
        assert!(self.lifecycle.set(lifecycle).is_ok());
    }

    // Called only under the terminal target's operation write gate.
    pub(super) async fn existing_terminal(
        &self, client: &polar_tmux_core::TmuxClient, target: &str,
        thread: &str,
    ) -> Result<Option<SessionFact>, ControlCenterErrorV1> {
        let lifecycle = self.lifecycle.get().ok_or_else(|| error("session_service_unavailable", "Session service is unavailable."))?;
        lifecycle.existing_public_session(client, target, &terminal_name(thread)?).await
            .map_err(|e| error("existing_terminal_unavailable", e.to_string()))
    }

    pub(super) async fn recover_terminal_binding(
        &self, record: &SessionFact, owner: &str, endpoint: &str, thread: &str,
    ) -> Result<(), ControlCenterErrorV1> {
        let stored = self.lifecycle.get().ok_or_else(|| error("terminal_unregistered", "Session service unavailable."))?
            .record_for(record.identity.execution_target_id.as_str(), record.identity.tmux_session_id.as_str()).await
            .ok_or_else(|| error("terminal_unregistered", "The original conversation has no saved terminal."))?;
        if super::session_lifecycle::codex_key(&stored.launch.process).as_ref()
            .is_none_or(|(o,e,t)| o != owner || e != endpoint || t != thread) {
            return Err(error("terminal_endpoint_changed", "The terminal belongs to a different Codex conversation."));
        }
        if owner != self.owner { return Ok(()); }
        let session = SessionKeyV1 {
            execution_target: ExecutionTarget::new(record.identity.execution_target_id.as_str())
                .map_err(|_| error("invalid_target", "Invalid original terminal target."))?,
            tmux_session_id: record.identity.tmux_session_id.to_string(),
        };
        let mut binding = self.states.read().await.values()
            .find(|state| state.binding.endpoint_id == endpoint && state.binding.thread_id == thread)
            .map(|state| state.binding.clone());
        // A live TUI can outlive an explicit release. Only a verified user Open
        // may reactivate that observation. OpenThread checks ambiguous bindings
        // and the resumed identity before publishing the subscription.
        if binding.is_none() && matches!(self.stored_thread(endpoint, thread), Err("thread_released")) {
            binding = Some(self.open_agent_thread(
                record.identity.execution_target_id.as_str(), endpoint, String::new(), None,
                CodexTerminalStart { thread_id: Some(thread.to_owned()), ..Default::default() },
            ).await?);
        }
        if let Some(binding) = binding.filter(|b| b.session.as_ref() != Some(&session)) {
            self.associate_terminal_session(&binding.binding_id, session).await
                .map_err(|code| error(code, "The terminal exists. Retry to reconnect its original conversation."))?;
        }
        Ok(())
    }

    /// Serialize New / Resume, Columbus Open and mutations of this same thread.
    pub(super) async fn thread_operation(
        &self, endpoint: &str, thread: &str,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, ControlCenterErrorV1> {
        let gate = self.connection_attempts.gate(super::codex_connections::ConnectionKey::Thread(
            endpoint.to_owned(), thread.to_owned(),
        )).await;
        tokio::time::timeout_at(super::control_center_service::attempt::deadline(), gate.lock_owned()).await
            .map_err(|_| error("session_attempt_timeout", "Timed out waiting for another operation on this conversation."))
    }

    pub async fn create_terminal(
        &self, target_id: String, endpoint_id: Option<String>, name: Option<String>,
        directory: Option<String>, source: Option<String>, start: CodexTerminalStart,
    ) -> Result<SessionFact, ControlCenterErrorV1> {
        let lifecycle=self.lifecycle.get().ok_or_else(||error("session_service_unavailable","Session service is unavailable."))?;
        let network=self.network.as_ref().ok_or_else(||error("target_unavailable","Target service is unavailable."))?;
        let endpoint={
            let config=self.config.read().await;
            let candidates=config.endpoints.iter().filter(|e|e.execution_target_id==target_id && endpoint_id.as_ref().is_none_or(|id|id==&e.id)).collect::<Vec<_>>();
            if candidates.len()!=1 {return Err(error("endpoint_required","Select one configured Codex app-server endpoint for this machine."));}
            candidates[0].clone()
        };
        let mark = |stage, thread: Option<&str>, terminal: Option<&str>| super::control_center_service::attempt::checkpoint(
            stage, Some(&target_id), Some(&endpoint.id), thread, terminal).map_err(|code| error(code,"Cannot save session operation progress."));
        let original = start.thread_id.as_deref().filter(|_| !start.options.fork);
        mark("checking the terminal", original, None)?;
        let target=network.targets.get(&target_id).ok_or_else(||error("target_missing","The selected machine is no longer configured."))?;
        let gate=target.operation_gate();let observation=gate.read().await;
        let client=target.managed_client(&network.ssh).await.map_err(|e|error("ssh_unavailable",e.to_string()))?;
        if let Some(thread_id) = original {
            if let Some(record) = self.existing_terminal(&client, &target_id, thread_id).await? {
                drop(observation);
                let thread_id = thread_id.to_owned();
                let mut options = start.options.clone();
                options.tui_workspace = None;
                if start.yolo || !options.is_empty() {
                    self.open_agent_thread(&target_id, &endpoint.id, String::new(), None, start).await?;
                }
                self.recover_terminal_binding(&record, &endpoint.owner_host_id, &endpoint.id, &thread_id).await?;
                return Ok(record);
            }
        }
        let directory=if let Some(source)=source {
            let generation=client.server_generation().await.map_err(|e|error("tmux_unavailable",e.to_string()))?;
            let id=lifecycle.resolve(&client,&target_id,&source).await.map_err(|e|error("source_unavailable",e.to_string()))?;
            let panes=client.list_panes(&id).await.map_err(|e|error("source_unavailable",e.to_string()))?;
            let path=panes.iter().find(|p|p.active&&!p.dead&&!p.current_path.is_empty()).ok_or_else(||error("source_unavailable","The source Session has no active directory."))?.current_path.clone();
            if client.server_generation().await.map_err(|e|error("tmux_unavailable",e.to_string()))? != generation {return Err(error("source_changed","The source tmux server changed. Refresh before creating a Session."));}
            Some(path)
        }else{directory};
        // Codex RPC/admission must never retain the machine's tmux gate.
        // Other Pane attachments and catalog reads are independent operations.
        drop(observation);
        // The original Thread owns Resume's cwd and name. A client's draft is not authority.
        let saved = if let Some(thread_id) = &start.thread_id {
            mark("reading the original conversation",None,None)?;
            Some(self.read_original_thread(&endpoint.owner_host_id, &endpoint.id, thread_id).await?)
        } else { None };
        let directory = saved.as_ref().map(|t|t.cwd.clone()).or(directory)
            .ok_or_else(||error("directory_required","Choose a working directory before creating the conversation."))?;
        validate_agent_cwd(&directory)?;
        mark("checking the Codex launcher",None,None)?;
        ensure_codex_launcher(&client,Some(&directory)).await.map_err(|e|error("codex_dependency_unavailable",e.to_string()))?;
        let display_name = saved.as_ref().map(|t|t.display_name.clone()).or(name).unwrap_or_else(||
            std::path::Path::new(&directory).file_name().map(|v|v.to_string_lossy().into_owned()).unwrap_or_else(||"Codex".into()));
        use super::session_lifecycle::shared_recovery::{ClaimedRecovery, Work};
        let claim = if let Some(thread) = original {
            let work = Work::Codex { socket:endpoint.socket_path.clone(), thread:thread.to_owned() };
            let saved = lifecycle.saved_codex_id(&target_id, &endpoint.owner_host_id, &endpoint.id, thread, &endpoint.socket_path)
                .await.map_err(|e| error("recovery_unavailable", e.to_string()))?;
            Some(ClaimedRecovery::acquire(&client,work,saved,&display_name,Some(directory.clone()),None)
                .await.map_err(|e|error("recovery_unavailable",e.to_string()))?)
        } else { None };
        let original_thread = original.is_some();
        mark("waiting for Codex",None,None)?;
        let response=self.dispatch("desktop-session-create",true,CodexRequestEnvelopeV1 {
            protocol_version:PROTOCOL_VERSION,api:CodexApiV1::CodexV1,request_id:crate::host_identity::random_uuid_v4(),
            owner_host_id:endpoint.owner_host_id.clone(),
            command: start.command(endpoint.id.clone(), Some(display_name.clone()), Some(directory.clone())),
        }).await;
        let (binding, permission)=match response.result {
            CodexResultV1::Binding{binding:Some(state)}=>(state.binding, state.metadata.observed_permission),
            CodexResultV1::Error { code } if code == "resume_yolo_not_applied" => return Err(resume_yolo_error()),
            CodexResultV1::Error { code } if code == "resume_provider_mismatch" =>
                return Err(error(&code, "Resume uses the original model provider. Fork the conversation to change providers.")),
            CodexResultV1::Error { code } if code == "resume_model_options_not_applied" =>
                return Err(error(&code, "Codex kept the running conversation's model settings. Wait for it to become idle or restart it.")),
            CodexResultV1::Error { code } if catalog_error_message(&code).is_some() =>
                return Err(error(&code, catalog_error_message(&code).unwrap_or_default())),
            CodexResultV1::Error{code}=>return Err(error(&code,format!("Codex Thread creation failed ({code}). No terminal was created; an unknown result must be checked before retrying."))),
            _=>return Err(error("invalid_codex_response","The app-server returned no Thread identity. Check the endpoint before retrying.")),
        };
        mark("opening the tmux terminal",Some(&binding.thread_id),None)?;
        let mutation=gate.write().await;
        let client=target.managed_client(&network.ssh).await.map_err(|e|error("ssh_unavailable",e.to_string()))?;
        // A concurrent Resume may have created the same terminal while Codex
        // was answering. Resolve again inside the existing mutation boundary.
        if let Some(record) = self.existing_terminal(&client, &target_id, &binding.thread_id).await? {
            drop(mutation);
            self.recover_terminal_binding(&record, &binding.owner_host_id, &binding.endpoint_id, &binding.thread_id).await?;
            return Ok(record);
        }
        let recovery = AgentSessionResumeV1 { execution_target_id: target_id.clone(), endpoint_id: endpoint.id.clone(), thread_id: binding.thread_id.clone() };
        let mut launch=SessionLaunchSpec::shell(terminal_name(&binding.thread_id)?,Some(&directory));
        let command=codex_cli_command(&endpoint.socket_path, &binding.thread_id, Some(&directory));
        launch.process=ProcessRestoreSpec::CodexAppServer{owner_host_id:binding.owner_host_id.clone(),endpoint_id:endpoint.id.clone(),thread_id:binding.thread_id.clone(),socket_path:endpoint.socket_path,tui_workspace:false};
        launch.startup_permission = permission;
        let record=lifecycle.create_claimed(&client,ExecutionTargetId::new(&target_id).map_err(|e|error("invalid_target",e.to_string()))?,launch,Some(command),true,claim).await
            .map_err(|e| { let mut failure = error("codex_terminal_failed",format!("The conversation exists, but its terminal could not open: {e}. Retry resumes the same conversation.")); failure.resume = Some(recovery.clone()); failure })?;
        mark("registering the terminal",Some(&binding.thread_id),Some(&record.reference()))?;
        let session=SessionKeyV1{execution_target:ExecutionTarget::new(target_id.clone()).expect("validated target"),tmux_session_id:record.reference()};
        drop(mutation);
        lifecycle.request_refresh(record.execution_target_id.clone());
        if binding.owner_host_id==self.owner {
            self.associate_terminal_session(&binding.binding_id, session).await
                .map_err(|code| { let mut failure = error(code,"The conversation and terminal exist. Retry reuses them."); failure.resume = Some(recovery.clone()); failure })?;
        }
        self.publisher.publish(ApplicationStateApiV1::CodexV1);
        let fact = lifecycle.created_fact(&record,&target.descriptor().display_name,network.ssh.transport_generation(&target_id).await).await;
        if original_thread {
            let _ = lifecycle.recovery_events.send((target_id, super::session_lifecycle::pane_recovery::Recheck::Session(record.reference())));
        }
        Ok(fact)
    }

    pub(super) async fn associate_terminal_session(
        &self, binding_id: &str, session: SessionKeyV1,
    ) -> super::codex_control::ControlResult<()> {
        // A join on this binding may still be publishing its state.
        let _association=self.connection_attempts.gate(super::codex_connections::ConnectionKey::Binding(binding_id.to_owned())).await.lock_owned().await;
        let row = self.binding_row(binding_id)?;
        let mut affected = std::collections::BTreeSet::from([session.clone()]);
        if let Ok(Some(previous)) = serde_json::from_str::<Option<SessionKeyV1>>(&row.session_key) {
            affected.insert(previous);
        }
        if !self.ledger.associate_session(
            binding_id.into(), row.revision,
            serde_json::to_string(&Some(session)).map_err(|_| "invalid_session")?,
        ).map_err(|_| "ledger_unavailable")? {
            return Err("binding_conflict");
        }
        self.reload_association(binding_id).await?;
        self.synchronize_attention_for(Some(&affected)).await;
        Ok(())
    }

    pub(super) async fn project_terminal_associations(&self, result: &mut CodexResultV1) {
        if !matches!(
            result,
            CodexResultV1::Binding { binding: Some(_) }
                | CodexResultV1::Bindings { .. }
                | CodexResultV1::Completions { .. }
        ) {
            return;
        }
        let Some(lifecycle) = self.lifecycle.get() else {
            return;
        };
        let records = lifecycle.snapshot().await.sessions;
        let lookup_table = records
            .iter()
            .filter(|record| record.status == polar_station_workspace::SessionRecoveryStatus::Ready)
            .filter_map(|record| match &record.launch.process {
                ProcessRestoreSpec::CodexAppServer {
                    owner_host_id,
                    endpoint_id,
                    thread_id,
                    ..
                }
                | ProcessRestoreSpec::CodexForwardedCli {
                    owner_host_id,
                    endpoint_id,
                    thread_id,
                    ..
                } => Some((
                    (
                        owner_host_id.as_str(),
                        endpoint_id.as_str(),
                        thread_id.as_str(),
                    ),
                    SessionKeyV1 {
                        execution_target: ExecutionTarget::new(
                            record.execution_target_id.to_string(),
                        )
                        .expect("stored target"),
                        tmux_session_id: record.reference(),
                    },
                )),
                _ => None,
            })
            .fold(
                std::collections::BTreeMap::new(),
                |mut map, (key, session)| {
                    map.entry(key)
                        .and_modify(|unique| *unique = None)
                        .or_insert(Some(session));
                    map
                },
            );
        let lookup = |owner: &str, endpoint: &str, thread: &str| {
            lookup_table.get(&(owner, endpoint, thread)).cloned()
        };
        let update = |state: &mut CodexStateV1| {
            if let Some(unique) = lookup(
                &state.binding.owner_host_id,
                &state.binding.endpoint_id,
                &state.binding.thread_id,
            ) {
                state.binding.session = unique;
            } else if state
                .binding
                .session
                .as_ref()
                .is_some_and(|s| s.tmux_session_id.starts_with("station-session-"))
            {
                state.binding.session = None;
            }
        };
        match result {
            CodexResultV1::Binding {
                binding: Some(state),
            } => update(state),
            CodexResultV1::Bindings { bindings } => bindings.iter_mut().for_each(update),
            CodexResultV1::Completions { completions, .. } => {
                for p in completions {
                    let origin = &mut p.completion.origin;
                    if let Some(unique) = lookup(
                        &origin.owner_host_id,
                        &origin.endpoint_id,
                        &origin.thread_id,
                    ) {
                        origin.tmux_session_id = unique
                            .as_ref()
                            .filter(|key| {
                                key.execution_target.as_str() == origin.execution_target_id
                            })
                            .map(|key| key.tmux_session_id.clone());
                    }
                }
            }
            _ => {}
        }
    }


}

fn catalog_project(state: &CodexStateV1) -> &str {
    state.metadata.cwd.as_deref().and_then(|p| p.trim_end_matches('/').rsplit('/').next()).filter(|p| !p.is_empty()).unwrap_or("Unknown project")
}

fn agreed_status_value<'a>(mut values: impl Iterator<Item = &'a str>) -> Option<String> {
    let value = values.next()?;
    values.all(|candidate| candidate == value).then(|| value.to_owned())
}

use polar_station_session::meaningful_thread_name;

pub(super) fn catalog_title(state: &CodexStateV1) -> String {
    if let Some(title) = polar_station_session::thread_title(state.thread_name.as_deref(), state.metadata.preview.as_deref()) {
        return title;
    }
    let time = state.metadata.created_at.and_then(|t| time::OffsetDateTime::from_unix_timestamp(t).ok())
        .map(|t| format!("{} {:02}:{:02} UTC", t.date(), t.hour(), t.minute())).unwrap_or_else(|| "Undated".into());
    format!("{} · New conversation · {}", catalog_project(state), time)
}

fn catalog_status(state: &CodexStateV1) -> &'static str {
    if state.connection != CodexConnectionStateV1::Connected { return "Unavailable"; }
    match state.activity {
        CodexActivityV1::Idle => "Idle", CodexActivityV1::Active => "Working",
        CodexActivityV1::WaitingApproval => "Needs approval", CodexActivityV1::WaitingInput => "Needs input",
        CodexActivityV1::Completed => "Completed", CodexActivityV1::Failed => "Failed", CodexActivityV1::Interrupted => "Interrupted",
    }
}

pub(super) fn validate_agent_cwd(path: &str) -> Result<(), ControlCenterErrorV1> {
    if !path.starts_with('/') || path.len() > 4096 || path.chars().any(char::is_control) {
        return Err(error("directory_unavailable", "The original conversation has no usable working directory."));
    }
    Ok(())
}

fn terminal_name(thread: &str) -> Result<String, ControlCenterErrorV1> {
    polar_station_workspace::SessionKind::CodexPlane.terminal_name(thread)
        .ok_or_else(|| error("invalid_thread_identity", "Codex returned an invalid original Thread ID."))
}

pub(super) fn history_text(value: &serde_json::Value, limit: usize) -> Option<String> {
    value.as_str().map(|text|text.chars().filter(|c|!c.is_control() || *c == '\n' || *c == '\t').take(limit).collect::<String>()).filter(|text|!text.trim().is_empty())
}
pub(super) fn history_thread(thread: &serde_json::Value) -> CodexHistoryThreadV1 {
    CodexHistoryThreadV1 {
        history_mode: history_text(&thread["historyMode"], 32),
        model_provider: history_text(&thread["modelProvider"], 256),
        model: history_text(&thread["model"], 256),
        reasoning_effort: history_text(&thread["reasoningEffort"], 64),
        source_path: thread.get("path").and_then(serde_json::Value::as_str).map(str::to_owned),
        thread_id: thread["id"].as_str().unwrap_or_default().into(),
        display_name: super::codex_discovery::thread_name(&thread["name"])
            .or_else(||super::codex_discovery::thread_name(&thread["preview"]))
            .unwrap_or_else(||"Untitled conversation".into()),
        preview: history_text(&thread["preview"], 4096),
        cwd: thread["cwd"].as_str().unwrap_or_default().into(),
        updated_at: thread["updatedAt"].as_i64().unwrap_or_default(),
        recency_at: thread["recencyAt"].as_i64(),
        status: thread["status"]["type"].as_str().unwrap_or("unknown").into(),
    }
}
pub(super) fn history_detail(thread: CodexHistoryThreadV1, turn: &serde_json::Value) -> CodexHistoryDetailV1 {
    let mut detail = CodexHistoryDetailV1 { thread, upgrade: None, upgrade_revision: None, turn_id:history_text(&turn["id"],256), turn_status:history_text(&turn["status"],64), user_text:None, assistant_text:None };
    for item in turn["items"].as_array().into_iter().flatten() {
        match item["type"].as_str() {
            Some("userMessage") => {
                let text = item["content"].as_array().into_iter().flatten().filter(|v|v["type"]=="text")
                    .filter_map(|v|v["text"].as_str()).collect::<Vec<_>>().join("\n");
                detail.user_text=history_text(&serde_json::Value::String(text),8192);
            }
            Some("agentMessage") if item["phase"].as_str().is_none_or(|p|p=="final_answer") => {
                detail.assistant_text=history_text(&item["text"],16384);
            }
            _ => {}
        }
    }
    detail
}


