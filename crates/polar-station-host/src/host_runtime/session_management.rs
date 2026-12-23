//! Headless access to the same Host registries, target gates and mutation cache.
use super::*;
use polar_station_protocol::ExecutionTargetDescriptor;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "codex-control")]
use polar_station_protocol::CodexBindingV1;
use polar_station_session::{
    Catalog, DeliveryStatus, ListRequest, Receipt, ReceiptRequest, SendRequest,
    InputResolution, ResolveInput, SelectedSession, SessionBackend, SessionReference, SessionRuntime, SessionView, TargetView,
};

/// Both Session clients use the same registered targets. Filter before
/// resolving duplicate names so invisible targets cannot affect a visible row.
fn session_targets(
    mut targets: Vec<ExecutionTargetDescriptor>,
    computer: &str,
    allowed: Option<&BTreeSet<ExecutionTarget>>,
) -> Vec<ExecutionTargetDescriptor> {
    if let Some(allowed) = allowed {
        targets.retain(|target| allowed.contains(&target.id));
    }
    let mut counts = BTreeMap::new();
    for target in &mut targets {
        let label = if target.id.is_local() { computer } else { &target.display_name };
        let label = label.trim();
        target.display_name = if label.is_empty() { target.id.to_string() } else { label.to_owned() };
        *counts.entry(target.display_name.to_lowercase()).or_insert(0usize) += 1;
    }
    for target in &mut targets {
        if !target.id.is_local() && counts[&target.display_name.to_lowercase()] > 1 {
            target.display_name.push_str(" · ");
            target.display_name.push_str(target.id.as_str());
        }
    }
    targets
}

impl AppState {
    pub(super) fn session_targets(
        &self, allowed: Option<&BTreeSet<ExecutionTarget>>,
    ) -> Vec<ExecutionTargetDescriptor> {
        session_targets(self.targets.descriptors(), &self.host.host_name, allowed)
    }
}

pub(super) fn pane_fingerprint(pane: &polar_station_protocol::TmuxPane, generation: &str) -> String {
    SessionReference::pane_fingerprint(&pane.id, pane.pid, generation)
}
pub(super) fn agent_context_for_session(
    agents: &[polar_station_protocol::AgentSessionCatalogRowV1],
    target: &str,
    session_id: &str,
    managed_reference: Option<&str>,
    original_agent_id: Option<&str>,
) -> Option<polar_station_session::AgentContext> {
    agents.iter().find(|agent| {
        agent.terminals.iter().any(|terminal| {
            terminal.execution_target_id == target
                && (terminal.tmux_session_id == session_id
                    || managed_reference == Some(terminal.tmux_session_id.as_str()))
        })
    }).or_else(|| agents.iter().find(|agent| {
        agent.execution_target_id == target
            && original_agent_id == Some(agent.thread_id.as_str())
    })).map(|agent| polar_station_session::AgentContext {
        title: agent.display_name.clone(),
        preview: agent.metadata.preview.clone(),
        status: agent.status.clone(),
        updated_at: agent.metadata.updated_at,
        project_directory: agent.metadata.cwd.clone(),
    })
}
pub(super) struct Backend {
    pub(super) state: AppState,
}
#[cfg(unix)]
pub(super) async fn local_request(
    state: &AppState,
    uid: u32,
    request: polar_local_access_contract::LocalExtensionRequestV1,
) -> polar_local_access_contract::LocalExtensionResponseV1 {
    use polar_local_access_contract::{LocalExtensionResponseV1, LocalExtensionResultV1};
    let result = async {
        anyhow::ensure!(request.version == 1, "unsupported session control version");
        let input: polar_station_session::LocalRequest = serde_json::from_value(request.payload)?;
        let runtime = SessionRuntime::default();
        let backend: Arc<dyn SessionBackend> = Arc::new(Backend {
            state: state.clone(),
        });
        runtime.bind(&backend)?;
        Ok::<_, anyhow::Error>(match input {
            polar_station_session::LocalRequest::ResolveTerminalBinding { binding } => {
                let identity = tokio::time::timeout(
                    Duration::from_secs(8),
                    crate::host::terminal_runtime::resolve_terminal_binding(
                        &state.targets,
                        &state.ssh_connections,
                        &state.session_lifecycle,
                        &binding,
                    ),
                ).await??;
                serde_json::to_value(identity)?
            }
            polar_station_session::LocalRequest::Show { principal, input } => serde_json::to_value(
                runtime.show(&format!("session-peer:{uid}:{principal}"), input).await?
            )?,
            polar_station_session::LocalRequest::ResolveInput { input } => {
                serde_json::to_value(runtime.resolve_input(input).await?)?
            }
            polar_station_session::LocalRequest::List { input } => {
                serde_json::to_value(runtime.list(input).await?)?
            }
            polar_station_session::LocalRequest::Send { principal, input } => serde_json::to_value(
                runtime
                    .send(&format!("session-peer:{uid}:{principal}"), input)
                    .await?,
            )?,
            polar_station_session::LocalRequest::Receipt { principal, input } => serde_json::to_value(
                runtime
                    .receipt(&format!("session-peer:{uid}:{principal}"), input)
                    .await?,
            )?,
        })
    }
    .await;
    LocalExtensionResponseV1 {
        extension: request.extension,
        version: request.version,
        request_id: request.request_id,
        result: match result {
            Ok(payload) => LocalExtensionResultV1::Success { payload },
            Err(error) => {
                tracing::warn!(error=%error, "Station Session control request rejected");
                LocalExtensionResultV1::Rejected {
                error: polar_local_access_contract::ProtocolError::new(
                    "session_request_unconfirmed",
                    "The selected Session operation could not be confirmed.",
                    false,
                ),
            }
            },
        },
    }
}
pub(super) fn mount(
    state: &AppState,
    runtime: Option<&Arc<SessionRuntime>>,
) -> Result<Option<Arc<dyn SessionBackend>>> {
    let Some(runtime) = runtime else {
        return Ok(None);
    };
    let backend: Arc<dyn SessionBackend> = Arc::new(Backend {
        state: state.clone(),
    });
    runtime.bind(&backend)?;
    Ok(Some(backend))
}
fn receipt(request: ReceiptRequest, state: DeliveryStatus, error: Option<String>) -> Receipt {
    Receipt {
        intent_id: request.intent_id,
        reference: request.reference,
        state,
        error,
    }
}
fn result_receipt(request: ReceiptRequest, result: &HostResult) -> Receipt {
    let (state, error) = match result {
        HostResult::Accepted => (DeliveryStatus::Delivered, None),
        HostResult::Error { error } if error.code == "input_target_changed_before_write" => {
            (DeliveryStatus::FailedBeforeWrite, Some(error.code.clone()))
        }
        HostResult::Error { error } => (DeliveryStatus::DeliveryUnknown, Some(error.code.clone())),
        _ => (
            DeliveryStatus::DeliveryUnknown,
            Some("unconfirmed_terminal_input".into()),
        ),
    };
    receipt(request, state, error)
}
#[cfg(feature = "codex-control")]
pub(super) async fn with_agent_context(state: &AppState, mut row: SessionView) -> SessionView {
    if let Some(service) = &state.codex {
        row.agent = service.agent_context(&row).await;
    }
    row
}

#[async_trait::async_trait]
impl SessionBackend for Backend {
    async fn resolve_input(&self, input: ResolveInput) -> Result<InputResolution> {
        let state = &self.state;
        let Some(target) = state.targets.get(&input.target_id) else {
            return Ok(InputResolution::Gone);
        };
        #[cfg(feature = "codex-control")]
        if input.pane_id.is_none() {
            if let Some(source) = state.session_lifecycle.original_input_thread(
                &input.target_id, &input.session_id,
            ).await {
                let agent = match &state.codex {
                    Some(service) => service.input_thread_context(&source).await.map(Box::new),
                    None => None,
                };
                return Ok(InputResolution::Codex {
                    target_id: input.target_id, session_id: input.session_id, source: Box::new(source), agent,
                });
            }
        }
        let revision = target.configuration_revision();
        let Some(desc) = state.session_targets(None).into_iter()
            .find(|item| item.id.as_str() == input.target_id) else {
            return Ok(InputResolution::Gone);
        };
        if desc.id.is_local() && tokio::time::timeout(
            Duration::from_millis(500), state.session_lifecycle.wait_for_local_catalog(),
        ).await.is_err() {
            return Ok(InputResolution::Pending);
        }
        let session = match state.session_lifecycle.published_input(
            &input, revision, &state.ssh_connections, &state.host.host_id, &state.sessions,
        ).await {
            Ok(row) => row,
            Err(reason) => return Ok(reason),
        };
        #[cfg(feature = "codex-control")]
        let session = with_agent_context(state, session).await;
        if state.targets.get(&input.target_id).is_none_or(|current| current.configuration_revision() != revision) {
            return Ok(InputResolution::Gone);
        }
        Ok(InputResolution::Ready(Box::new(SelectedSession {
            source_host_id: state.host.host_id.clone(), source_host_name: state.host.host_name.clone(),
            host_epoch: state.sessions.epoch().into(), target_label: desc.display_name, session,
        })))
    }

    async fn read_conversation(
        &self,
        _principal: &str,
        request: polar_station_session::ConversationReadRequest,
    ) -> Result<polar_station_session::ConversationPage> {
        let reference = &request.reference;
        let InputResolution::Ready(selected) = self.resolve_input(ResolveInput {
            target_id: reference.target_id.clone(), session_id: reference.session_id.clone(), pane_id: None,
        }).await? else { anyhow::bail!("The original Station Pane changed") };
        anyhow::ensure!(selected.session.input_pane().is_some_and(|p| p.reference == *reference),
            "The original Station Pane changed");
        self.read_bound_conversation(&selected.session, request.before).await
            .map_err(|error| anyhow::anyhow!("{}: {}", error.code, error.message))
    }
    async fn show(&self, principal: &str, request: polar_station_session::ShowRequest) -> Result<polar_station_session::ShownSession> {
        let target = self.state.targets.get(&request.reference.target_id).context("unknown execution target")?;
        anyhow::ensure!(request.reference.source_host_id == self.state.host.host_id
            && request.reference.host_epoch == self.state.sessions.epoch(), "stale Host reference");
        let envelope = ClientEnvelope { protocol_version: PROTOCOL_VERSION,
            request_id: request.intent_id, execution_target: ExecutionTarget::new(&request.reference.target_id)?,
            expected_revision: None, command: ClientCommand::Frontend { action: FrontendCommand::ShowSession {
                session: request.reference.session_id.clone(), reason: request.reason,
            } } };
        let reference=request.reference;
        let result = dispatch_cached_mutation(&self.state, principal, target.clone(), ClientPolicy::DesktopFull, envelope, Some(reference.clone())).await;
        match result.result {
            HostResult::SessionShown { view } => {
                self.panes().inspect_live(&target, &reference).await
                    .map_err(|_| anyhow::anyhow!("Session changed while opening; view is unconfirmed"))?;
                Ok(view)
            },
            HostResult::Error { error } => anyhow::bail!("{}: {}", error.code, error.message),
            _ => anyhow::bail!("Session view was not acknowledged"),
        }
    }

    async fn list(&self, request: ListRequest) -> Result<Catalog> {
        let state = &self.state;
        #[cfg(feature = "codex-control")]
        let agents = if let Some(codex) = &state.codex {
            codex.session_catalog(&mut []).await
        } else { Vec::new() };
        #[cfg(not(feature = "codex-control"))]
        let agents: Vec<polar_station_protocol::AgentSessionCatalogRowV1> = Vec::new();
        let mut catalog = Catalog {
            source_host_id: state.host.host_id.clone(),
            source_host_name: state.host.host_name.clone(),
            host_epoch: state.sessions.epoch().to_owned(),
            targets: vec![],
            sessions: vec![],
        };
        for desc in state.session_targets(None).into_iter().filter(|d| {
            request
                .target_id
                .as_ref()
                .is_none_or(|id| d.id.as_str() == id)
        }) {
            let target = state
                .targets
                .get(desc.id.as_str())
                .context("registered target disappeared")?;
            let revision = target.configuration_revision();
            let pending = desc.id.is_local() && tokio::time::timeout(
                Duration::from_millis(500), state.session_lifecycle.wait_for_local_catalog(),
            ).await.is_err();
            let rows = state.session_lifecycle.published_catalog(
                &desc.id, revision, &state.ssh_connections, &catalog.source_host_id, &state.sessions,
            ).await.filter(|_| state.targets.get(desc.id.as_str())
                .is_some_and(|current| current.configuration_revision() == revision));
            let view = TargetView {
                target_id: desc.id.to_string(),
                label: desc.display_name,
                available: rows.is_some(),
                error: rows.is_none().then(|| if pending {
                    "target_observation_pending".into()
                } else {
                    "target_observation_unavailable".into()
                }),
            };
            if let Some(mut rows) = rows {
                for row in &mut rows {
                    row.agent = agent_context_for_session(&agents, &row.target_id, &row.session_id,
                        row.managed_reference.as_deref(), row.original_agent_id.as_deref());
                }
                catalog.sessions.extend(rows);
            }
            catalog.targets.push(view);
        }
        if let Some(target) = request.target_id {
            anyhow::ensure!(
                catalog.targets.iter().any(|t| t.target_id == target),
                "unknown execution target"
            );
        }
        Ok(catalog)
    }
    async fn send(&self, principal: &str, request: SendRequest) -> Result<Receipt> {
        let query = ReceiptRequest {
            intent_id: request.intent_id.clone(),
            reference: request.reference.clone(),
        };
        if request.reference.source_host_id != self.state.host.host_id
            || request.reference.host_epoch != self.state.sessions.epoch()
        {
            return Ok(receipt(
                query,
                DeliveryStatus::DeliveryUnknown,
                Some("stale_host_epoch".into()),
            ));
        }
        let target = self
            .state
            .targets
            .get(&request.reference.target_id)
            .context("unknown execution target")?;
        let envelope = ClientEnvelope {
            protocol_version: PROTOCOL_VERSION,
            request_id: request.intent_id,
            execution_target: ExecutionTarget::new(&request.reference.target_id)?,
            // The typed path fences the selected binding and pane, not unrelated topology.
            expected_revision: None,
            command: ClientCommand::SendText {
                target: request.reference.pane_id.clone(),
                text: request.text,
                press_enter: request.press_enter,
            },
        };
        let state = self.state.clone();
        let principal = principal.to_owned();
        // Dropping the SDK waiter must not cancel an admitted terminal write.
        let result = tokio::spawn(async move {
            dispatch_cached_mutation(
                &state,
                &principal,
                target,
                ClientPolicy::DesktopFull,
                envelope,
                Some(request.reference),
            )
            .await
        })
        .await?;
        anyhow::ensure!(
            !matches!(&result.result,HostResult::Error{error} if error.code=="request_id_conflict"),
            "intent ID was already used for different terminal input"
        );
        Ok(result_receipt(query, &result.result))
    }
    async fn receipt(&self, principal: &str, request: ReceiptRequest) -> Result<Receipt> {
        let key = RequestCacheKey {
            principal: principal.into(),
            execution_target: request.reference.target_id.clone(),
            request_id: request.intent_id.clone(),
        };
        let entry = self
            .state
            .request_cache
            .lock()
            .await
            .entries
            .get(&key)
            .cloned();
        if let Some(entry) = entry {
            let saved = entry.completed.lock().await;
            if let Some(saved) = saved.as_ref() {
                anyhow::ensure!(
                    saved.reference.as_ref() == Some(&request.reference),
                    "receipt target identity mismatch"
                );
                return Ok(result_receipt(request, &saved.outcome.result));
            }
        }
        Ok(receipt(
            request,
            DeliveryStatus::DeliveryUnknown,
            Some("receipt_unavailable_no_retry".into()),
        ))
    }
}

impl Backend {
    #[cfg(feature = "codex-control")]
    pub(super) async fn original_codex_binding(&self, entry: &SessionView) -> Result<CodexBindingV1, ProtocolError> {
        let changed = || ProtocolError::new("target_changed", "No unique original Codex conversation is available", false);
        if entry.kind != "codex_plane" { return Err(changed()); }
        let service = self.state.codex.as_ref().ok_or_else(changed)?;
        service.original_session_binding(&self.state.host.host_id, &entry.target_id, &entry.session_id,
            entry.managed_reference.as_deref(), entry.original_agent_id.as_deref()).await.ok_or_else(changed)
    }

    pub(super) async fn bound_conversation_revision(&self, entry: &SessionView) -> Option<String> {
        #[cfg(feature = "codex-control")]
        {
            let binding = self.original_codex_binding(entry).await.ok()?;
            polar_station_runtime::services::codex_control::CodexControlService::conversation_revision(&binding).ok()
        }
        #[cfg(not(feature = "codex-control"))]
        {
            let _ = entry;
            None
        }
    }

    pub(super) async fn read_bound_conversation(
        &self,
        entry: &SessionView,
        before: Option<polar_station_session::ConversationCursor>,
    ) -> Result<polar_station_session::ConversationPage, ProtocolError> {
        #[cfg(feature = "codex-control")]
        {
            let binding = self.original_codex_binding(entry).await?;
            let service = self.state.codex.as_ref().expect("binding requires a Codex service");
            let page = service.read_conversation(&binding, before).await
                .map_err(crate::host::codex_control::CodexControlService::conversation_read_error)?;
            let changed = || ProtocolError::new("target_changed", "The original Station Pane changed", false);
            let reference = &entry.input_pane().ok_or_else(changed)?.reference;
            let target = self.state.targets.get(&entry.target_id).ok_or_else(changed)?;
            let (live, pane) = self.panes().inspect_live(&target, reference)
                .await.map_err(|_| changed())?;
            if !pane.active || entry.managed_reference.as_deref().is_some_and(|id|
                id.strip_prefix("station-session-") != live.managed_marker.as_deref())
            {
                return Err(changed());
            }
            if self.original_codex_binding(entry).await? != binding {
                return Err(ProtocolError::new("target_changed", "The original Codex conversation changed", false));
            }
            Ok(page)
        }
        #[cfg(not(feature = "codex-control"))]
        {
            let _ = (entry, before);
            Err(ProtocolError::new("conversation_unavailable", "Codex history is unavailable", false))
        }
    }

    pub(super) async fn mobile_delivery_state(
        &self,
        principal: &str,
        target: &str,
        intent: &str,
    ) -> Option<DeliveryStatus> {
        let key = RequestCacheKey {
            principal: principal.to_owned(),
            execution_target: target.to_owned(),
            request_id: intent.to_owned(),
        };
        let entry = self.state.request_cache.lock().await.entries.get(&key).cloned()?;
        let completed = entry.completed.lock().await;
        match &completed.as_ref()?.outcome.result {
            HostResult::Accepted => Some(DeliveryStatus::Delivered),
            HostResult::Error { error } if error.code == "input_target_changed_before_write" =>
                Some(DeliveryStatus::FailedBeforeWrite),
            _ => Some(DeliveryStatus::DeliveryUnknown),
        }
    }

    pub(super) fn panes(&self) -> PaneAccess<'_> {
        self.state.panes()
    }
}

use crate::host::session_lifecycle::PaneAccess;

impl AppState {
    pub(super) fn panes(&self) -> PaneAccess<'_> {
        self.session_lifecycle.pane_access(&self.targets, &self.ssh_connections)
    }
}

pub(super) async fn guarded_input(
    state: &AppState,
    target: &RegisteredTarget,
    command: ClientCommand,
    reference: &SessionReference,
) -> DispatchOutcome {
    let result = async {
        if let ClientCommand::Frontend { action: FrontendCommand::ShowSession { session, reason } } = &command {
            {
                let gate = target.operation_gate();
                let _read = gate.read().await;
                state.panes().inspect_live(target, reference).await?;
            }
            let view = state.frontends.dispatch(state.host.platform,
                ExecutionTarget::new(&reference.target_id).expect("validated target"), target.revision(),
                FrontendCommand::ShowSession { session: session.clone(), reason: reason.clone() }, None, None).await;
            if let HostResult::SessionShown { view: shown } = &view {
                for id in [&shown.window_id, &shown.tab_id, &shown.pane_id] {
                    if id.is_empty() { return Err(ProtocolError::new("invalid_view_receipt", "Client returned an empty view identity", false)); }
                }
            }
            return Ok::<_, ProtocolError>(view);
        }
        let ClientCommand::SendText {
            text, press_enter, ..
        } = command
        else {
            unreachable!("only the typed Session SDK mounts guarded input")
        };
        state.session_lifecycle.send_bound_text(
            &state.targets, target, &state.ssh_connections, reference, &text, press_enter,
        ).await?;
        Ok::<_, ProtocolError>(HostResult::Accepted)
    }
    .await;
    DispatchOutcome {
        result: result.unwrap_or_else(|error| HostResult::Error { error }),
        revision: target.revision(),
    }
}


