//! Read-only composition of existing Session, Inbox and original Codex facts.
use super::inbox_service::InboxService;
use polar_station_protocol::mobile_wire::{
    MobileInboxDetailReadV1, MobileInboxDetailV1,
};
use polar_station_protocol::*;

use sha2::{Digest, Sha256};

pub struct MobileInboxRecord {
    pub row: InboxOverviewRowV1,
    pub group_id: String,
    pub notice_count: Option<usize>,
    pub turn_id: Option<String>,
    pub terminal_instance: Option<String>,
    pub saved_title: Option<String>,
}

impl MobileInboxRecord {
    pub fn new(row: InboxOverviewRowV1) -> Self {
        let group_id = group_digest(&row.id);
        Self { row, group_id, notice_count: None, turn_id: None, terminal_instance: None, saved_title: None }
    }
}

pub(super) fn group_digest(identity: &impl serde::Serialize) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_vec(identity).expect("Inbox identity is serializable")))
}

pub fn terminal_notice_instance(target: &str, session: &str, server_hash: &str, created: i64) -> String {
    group_digest(&("terminal", target, session, server_hash, created))
}

impl InboxService {
    #[cfg(feature = "codex-control")]
    pub async fn mobile_codex_completion(&self, host: &str, notice: &str) -> Result<polar_station_inbox::CodexCompletion, ProtocolError> {
        let missing = || ProtocolError::new("notice_unavailable", "The original Codex notification is unavailable.", false);
        let record = notice.strip_prefix(host).and_then(|s| s.strip_prefix("/codex:"))
            .filter(|s| s.len() <= 512).ok_or_else(missing)?;
        let (owner, id) = record.rsplit_once(':').ok_or_else(missing)?;
        let service = self.codex.get().ok_or_else(missing)?;
        match service.end_rpc("mobile-inbox", owner, CodexCommandV1::GetCompletion { completion_id: id.into() }).await {
            Ok(CodexResultV1::Completions { mut completions, .. }) if completions.len() == 1 => {
                let completion = completions.pop().unwrap().completion;
                if completion.id.as_str() == id && completion.origin.owner_host_id == owner {
                    return Ok(completion);
                }
                Err(missing())
            }
            Err(error) => Err(ProtocolError::new(error.code, error.message, true)),
            _ => Err(missing()),
        }
    }

    pub async fn mobile_notice_detail(
        &self,
        host_node_id: &str,
        input: MobileInboxDetailReadV1,
    ) -> Result<MobileInboxDetailV1, ProtocolError> {
        let not_found = || {
            ProtocolError::new(
                "notice_unavailable",
                "Notification details are unavailable",
                false,
            )
        };
        let (host, record) = input.id.split_once('/').ok_or_else(not_found)?;
        if host != host_node_id || record.len() > 512 {
            return Err(not_found());
        }
        if let Some(id) = record.strip_prefix("terminal:") {
            let message = self
                .stored_terminal_notice(id)
                .await?
                .ok_or_else(not_found)?;
            return Ok(MobileInboxDetailV1 {
                summary: Some(message.summary),
                reply: None,
                reply_unavailable: false,
            });
        }
        #[cfg(feature = "codex-control")]
        if let Some((owner, id)) = record
            .strip_prefix("codex:")
            .and_then(|record| record.rsplit_once(':'))
        {
            let codex = self.codex.get().ok_or_else(not_found)?;
            let read = |command| {
                codex.dispatch(
                    "mobile-inbox",
                    true,
                    CodexRequestEnvelopeV1 {
                        protocol_version: PROTOCOL_VERSION,
                        api: CodexApiV1::CodexV1,
                        request_id: crate::host_identity::random_uuid_v4(),
                        owner_host_id: owner.into(),
                        command,
                    },
                )
            };
            let completion = self.mobile_codex_completion(host_node_id, &input.id).await?;
            let first_page = input.cursor.is_none();
            let origin = &completion.origin;
            let reply = match read(CodexCommandV1::ReadCompletionReply {
                completion_id: id.into(),
                endpoint_id: origin.endpoint_id.clone(),
                execution_target_id: origin.execution_target_id.clone(),
                cursor: input.cursor,
            })
            .await
            .result
            {
                CodexResultV1::CompletionReply { page } => Some(page),
                _ => None,
            };
            let summary = (first_page && reply.as_ref().is_none_or(|page| page.parts.is_empty()))
                .then(|| completion.notification_summary().to_owned());
            return Ok(MobileInboxDetailV1 {
                summary,
                reply_unavailable: reply.is_none(),
                reply,
            });
        }
        Err(not_found())
    }

    fn notice_owner(&self) -> String {
        #[cfg(feature="codex-control")]
        if let Some(service) = self.codex.get() { return service.owner.clone(); }
        String::new()
    }

    pub async fn check_notice(&self, host: &str, id: &str, targets: Vec<String>) -> Result<(), ProtocolError> {
        let denied = || ProtocolError::new("notice_unavailable", "Notification unavailable", false);
        let owner = self.notice_owner();
        let key = id.strip_prefix(host).and_then(|s|s.strip_prefix('/')).ok_or_else(denied)?;
        let (owner,key)=if let Some(raw)=key.strip_prefix("terminal:"){
            (String::new(),raw.to_owned())
        }else{
            let raw=key.strip_prefix(&format!("codex:{owner}:")).filter(|_|!owner.is_empty()).ok_or_else(denied)?;
            (owner,raw.to_owned())
        };
        if self.notice_read(move |store| store.notice_allowed(&owner, &targets, &key, super::inbox_service::now_ms())).await? {
            Ok(())
        } else { Err(denied()) }
    }

    pub async fn mobile_notice_page(&self, targets: Vec<String>, before: Option<(u64,String)>)
        -> Result<(Vec<MobileInboxRecord>,bool,i64), ProtocolError> {
        let owner = self.notice_owner();
        let page = self.notice_read(move |store| store.notice_page(&owner, &targets, before, super::inbox_service::now_ms())).await?;
        let mut rows = Vec::with_capacity(page.rows.len());
        for notice in page.rows {
            use polar_station_store_sqlite::Notice;
            let record = match notice {
                Notice::Terminal(message) => {
                    let mut record = MobileInboxRecord::new(terminal_notice(&super::inbox_service::project(&message)));
                    record.terminal_instance = message.origin.session_instance;
                    record
                }
                #[cfg(feature="codex-control")]
                Notice::Codex(completion) => {
                    let owner = completion.origin.owner_host_id.clone();
                    let turn = completion.origin.turn_id.clone();
                    let title = completion.session_title.clone();
                    let mut record = MobileInboxRecord::new(codex_notice(&owner, CodexCompletionProjectionV1 { completion, deliveries: vec![] }));
                    // Resolve a live destination only on the separately authorized open.
                    record.row.session = None;
                    record.turn_id = Some(turn);
                    record.saved_title = title;
                    record
                }
                #[cfg(not(feature="codex-control"))]
                Notice::Codex(_) => continue,
            };
            rows.push(record);
        }
        Ok((rows,page.more,page.revision))
    }

    pub(super) async fn overview(&self, messages: &[InboxMessageProjectionV1]) -> InboxOverviewV1 {
        let mut result = InboxOverviewV1::default();
        for session in self.sessions.snapshot().await.sessions {
            // Original Codex events own these Sessions; terminal observations
            // must never create a second activity item for the same task.
            if self.sessions.protocol_owns_attention(&session.key).await {
                continue;
            }
            let Some(attention) = session.attention else {
                continue;
            };
            if attention.state == SessionAttentionStateV1::Idle
                || attention.primary_source == SessionAttentionSourceV1::ProgramStatus
            {
                continue;
            }
            let (status, label) = terminal_status(attention.state);
            let stale = attention.monitor_health != SessionMonitorHealthV1::Connected;
            result.activity.push(InboxOverviewRowV1 {
                id: format!(
                    "terminal:{}:{}",
                    session.key.execution_target.as_str(),
                    session.key.tmux_session_id
                ),
                source: "terminal".into(),
                execution_target_id: session.key.execution_target.as_str().into(),
                title: session.display_name,
                task_status: status.into(),
                task_label: label.into(),
                observation_label: if stale {
                    "Observation disconnected; last known task state"
                } else {
                    "Observing terminal"
                }
                .into(),
                stale,
                summary: attention.summary_sections.join(" · "),
                created_at_ms: attention.attention_since_ms.unwrap_or_default(),
                session: Some(session.key),
                terminal_message_id: None,
                codex_owner_id: None,
                codex_binding_id: None,
                deliveries: vec![],
            });
        }
        for message in messages {
            result.records.push(terminal_notice(message));
        }
        #[cfg(feature = "codex-control")]
        if let Some(codex) = self.codex.get() {
            codex.append_inbox_overview(&mut result).await;
        }
        result.activity.sort_by(|a, b| {
            a.execution_target_id
                .cmp(&b.execution_target_id)
                .then_with(|| a.id.cmp(&b.id))
        });
        result.records.sort_by(|a, b| {
            b.created_at_ms
                .cmp(&a.created_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        result
    }
}

fn terminal_notice(message: &InboxMessageProjectionV1) -> InboxOverviewRowV1 {
    InboxOverviewRowV1 {
        id: format!("terminal:{}", message.id.as_str()),
        source: "terminal".into(),
        execution_target_id: message.origin.execution_target_id.clone(),
        title: message.session_label.clone(),
        task_status: message.attention.clone(),
        task_label: message.attention.clone(),
        observation_label: "Recorded terminal observation".into(),
        stale: message.stale_context,
        summary: message.summary.clone(),
        created_at_ms: message.created_at_ms,
        session: ExecutionTarget::new(message.origin.execution_target_id.clone())
            .ok()
            .map(|execution_target| SessionKeyV1 {
                execution_target,
                tmux_session_id: message.origin.tmux_session_id.clone(),
            }),
        terminal_message_id: Some(message.id.clone()),
        codex_owner_id: None,
        codex_binding_id: None,
        deliveries: vec![],
    }
}

#[cfg(feature = "codex-control")]
fn codex_notice(owner: &str, item: CodexCompletionProjectionV1) -> InboxOverviewRowV1 {
    let completion = item.completion;
    let summary = completion.notification_summary().to_owned();
    let origin = completion.origin;
    let status = match completion.status {
        polar_station_inbox::CodexCompletionStatus::Completed => "completed",
        polar_station_inbox::CodexCompletionStatus::Failed => "failed",
        polar_station_inbox::CodexCompletionStatus::Interrupted => "interrupted",
    };
    InboxOverviewRowV1 {
        id: format!("codex:{}:{}", owner, completion.id.as_str()),
        source: "codex".into(),
        execution_target_id: origin.execution_target_id.clone(),
        title: origin.thread_id,
        task_status: status.into(),
        task_label: status.into(),
        observation_label: "Recorded app-server outcome".into(),
        stale: false,
        summary,
        created_at_ms: completion.created_at_ms,
        session: origin.tmux_session_id.and_then(|tmux_session_id| {
            ExecutionTarget::new(origin.execution_target_id)
                .ok()
                .map(|execution_target| SessionKeyV1 {
                    execution_target,
                    tmux_session_id,
                })
        }),
        terminal_message_id: None,
        codex_owner_id: Some(owner.to_owned()),
        codex_binding_id: Some(origin.binding_id),
        deliveries: item.deliveries,
    }
}

fn terminal_status(state: SessionAttentionStateV1) -> (&'static str, &'static str) {
    match state {
        SessionAttentionStateV1::Idle => ("idle", "Idle"),
        SessionAttentionStateV1::Unknown => ("unknown", "Unknown"),
        SessionAttentionStateV1::Working => ("active", "Running"),
        SessionAttentionStateV1::ReviewReady => ("review_ready", "Ready for review"),
        SessionAttentionStateV1::NeedsAttention => ("needs_attention", "Needs attention"),
        SessionAttentionStateV1::ApprovalRequired => ("waiting_approval", "Waiting for approval"),
        SessionAttentionStateV1::DecisionRequired => ("waiting_input", "Waiting for a decision"),
        SessionAttentionStateV1::PermissionRequired => {
            ("waiting_approval", "Waiting for permission")
        }
        SessionAttentionStateV1::Failed => ("failed", "Failed"),
    }
}

#[cfg(feature = "codex-control")]
impl super::codex_control::CodexControlService {
    /// Resolve optional navigation links in the list projection without changing saved notices.
    async fn link_inbox_completions(&self, owner: &str, rows: &mut [CodexCompletionProjectionV1]) {
        if self.lifecycle.get().is_none() || self.network.is_none() { return; }
        let mut destinations = std::collections::BTreeMap::new();
        for row in rows {
            let origin = &mut row.completion.origin;
            origin.tmux_session_id = None;
            if origin.owner_host_id != owner { continue; }
            let key = (origin.execution_target_id.clone(), origin.endpoint_id.clone(), origin.thread_id.clone());
            let destination = match destinations.entry(key) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    // A list never opens an endpoint to disambiguate terminals. The explicit action can.
                    let current = self.current_notice_terminal(origin, false).await.ok().flatten();
                    entry.insert(current.map(|p| p.fact.identity.tmux_session_id.to_string()))
                }
            };
            origin.tmux_session_id.clone_from(destination);
        }
    }

    async fn append_inbox_overview(&self, overview: &mut InboxOverviewV1) {
        use std::collections::BTreeSet;
        let config = self.config.read().await.clone();
        let owners: BTreeSet<_> = std::iter::once(self.owner.clone())
            .chain(
                config
                    .endpoints
                    .iter()
                    .map(|endpoint| endpoint.owner_host_id.clone()),
            )
            .collect();
        let reads = owners.into_iter().map(|owner| async move {
            let read = |command| {
                self.dispatch(
                    "desktop-inbox",
                    true,
                    CodexRequestEnvelopeV1 {
                        protocol_version: PROTOCOL_VERSION,
                        api: CodexApiV1::CodexV1,
                        request_id: format!("inbox-{}", crate::host_identity::random_uuid_v4()),
                        owner_host_id: owner.clone(),
                        command,
                    },
                )
            };
            let (states, records) = tokio::join!(
                read(CodexCommandV1::GetBindings),
                read(CodexCommandV1::GetCompletions {
                    endpoint_id: None,
                    before: None,
                    limit: 32,
                })
            );
            (owner, states.result, records.result)
        });
        for (owner, states, records) in futures_util::future::join_all(reads).await {
            match states {
                CodexResultV1::Bindings { bindings } => {
                    for state in bindings {
                        if state.metadata.cwd.as_deref().is_some_and(super::columbus::is_assistant_workdir) {
                            continue;
                        }
                        let stale = state.connection != CodexConnectionStateV1::Connected;
                        if state.activity == CodexActivityV1::Idle && !stale {
                            continue;
                        }
                        // Completed tasks belong to history; an observation loss
                        // remains visible independently of the last task outcome.
                        if !stale
                            && matches!(
                                state.activity,
                                CodexActivityV1::Completed | CodexActivityV1::Interrupted
                            )
                        {
                            continue;
                        }
                        let target = config
                            .endpoints
                            .iter()
                            .find(|e| e.id == state.binding.endpoint_id && e.owner_host_id == owner)
                            .map(|e| e.execution_target_id.clone())
                            .unwrap_or_else(|| {
                                state
                                    .binding
                                    .session
                                    .as_ref()
                                    .map(|s| s.execution_target.as_str().to_owned())
                                    .unwrap_or_else(|| owner.clone())
                            });
                        overview.activity.push(codex_activity(state, target));
                    }
                }
                CodexResultV1::Error { code } => overview.errors.push(format!(
                    "{owner}: activity unavailable ({code}); task state is unknown."
                )),
                _ => overview.errors.push(format!(
                    "{owner}: activity response unavailable; task state is unknown."
                )),
            }
            match records {
                CodexResultV1::Completions {
                    mut completions, ..
                } => {
                    self.link_inbox_completions(&owner, &mut completions).await;
                    overview.records.extend(
                        completions
                            .into_iter()
                            .map(|item| codex_notice(&owner, item)),
                    );
                }
                CodexResultV1::Error { code } => overview
                    .errors
                    .push(format!("{owner}: history unavailable ({code}).")),
                _ => overview
                    .errors
                    .push(format!("{owner}: history response unavailable.")),
            }
        }
    }
}

#[cfg(feature = "codex-control")]
fn codex_activity(state: CodexStateV1, target: String) -> InboxOverviewRowV1 {
    let (status, label) = match state.activity {
        CodexActivityV1::Idle => ("idle", "Idle"),
        CodexActivityV1::Active => ("active", "Running"),
        CodexActivityV1::WaitingApproval => ("waiting_approval", "Waiting for approval"),
        CodexActivityV1::WaitingInput => ("waiting_input", "Waiting for input"),
        CodexActivityV1::Completed => ("completed", "Completed"),
        CodexActivityV1::Failed => ("failed", "Failed"),
        CodexActivityV1::Interrupted => ("interrupted", "Interrupted"),
    };
    let stale = state.connection != CodexConnectionStateV1::Connected;
    let presentation = state.presentation.as_ref();
    InboxOverviewRowV1 {
        id: format!(
            "codex:{}:{}",
            state.binding.owner_host_id, state.binding.binding_id
        ),
        source: "codex".into(),
        execution_target_id: target,
        title: state
            .thread_name
            .unwrap_or_else(|| state.binding.thread_id.clone()),
        task_status: status.into(),
        task_label: presentation
            .map(|p| p.task_label.clone())
            .unwrap_or_else(|| label.into()),
        observation_label: if stale {
            "Observation disconnected; last known task state".into()
        } else {
            presentation
                .map(|p| p.connection_label.clone())
                .unwrap_or_else(|| "Observing app-server".into())
        },
        stale,
        summary: presentation
            .and_then(|p| p.detail.clone())
            .unwrap_or_default(),
        created_at_ms: 0,
        session: state.binding.session,
        terminal_message_id: None,
        codex_owner_id: Some(state.binding.owner_host_id),
        codex_binding_id: Some(state.binding.binding_id),
        deliveries: vec![],
    }
}


