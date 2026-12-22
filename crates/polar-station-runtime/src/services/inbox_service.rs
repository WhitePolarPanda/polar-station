//! Host orchestration for the Polar Station Inbox domain.

use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use polar_station_inbox::{
    AttentionConfidence, AttentionKind, AttentionSource, DeliveryStatus, Inbox, InboxMessage,
    InboxMessageId, MessageInput, ObserveOutcome, TerminalOrigin,
};
use polar_station_store_sqlite::SqliteInboxStore;
use polar_station_protocol::{
    AiInvocationProjectionV1, ApplicationStateApiV1, DeliveryReceiptStateV1, InboxApiV1,
    InboxCommandV1, InboxDraftStatusV1, InboxMessageIdV1, InboxMessageProjectionV1, InboxPageV1,
    InboxRequestEnvelopeV1, InboxResponseEnvelopeV1, InboxResultV1, ProtocolError,
    SessionAttentionConfidenceV1, SessionAttentionSourceV1, SessionAttentionStateV1,
    SessionSummaryFreshnessV1, TerminalOriginHandleV1, PROTOCOL_VERSION,
};

pub use super::inbox_overview::{MobileInboxRecord, terminal_notice_instance};

pub struct NoticeSnapshotOrigin {
    pub id: String,
    pub target: String,
    pub session: Option<String>,
    pub instance: Option<String>,
    pub codex: Option<polar_station_inbox::CodexCompletionOrigin>,
    pub created_at_ms: u64,
}

impl NoticeSnapshotOrigin {
    fn from_terminal(message: &InboxMessage) -> Self {
        let origin = &message.origin;
        Self {
            id: format!("terminal:{}", message.id.as_str()),
            target: origin.execution_target_id.clone(),
            session: Some(origin.stable_session_reference.as_ref()
                .unwrap_or(&origin.tmux_session_id).clone()),
            instance: origin.session_instance.clone(),
            codex: None,
            created_at_ms: message.created_at_ms,
        }
    }
}

pub type NoticeSnapshotSink = tokio::sync::mpsc::Sender<NoticeSnapshotOrigin>;

pub(super) fn offer_snapshot(sink: &NoticeSnapshotSink, origin: NoticeSnapshotOrigin) {
    if let Err(error) = sink.try_send(origin) {
        tracing::warn!(closed = matches!(error,tokio::sync::mpsc::error::TrySendError::Closed(_)), "Optional notification snapshot unavailable");
    }
}

use super::{application_state::ApplicationStatePublisher, session_registry::SessionRegistry};

#[derive(Clone)]
pub struct InboxService {
    inbox: Arc<Mutex<Inbox>>,
    store: Arc<Mutex<SqliteInboxStore>>,
    pub(super) sessions: SessionRegistry,
    #[cfg(feature = "codex-control")]
    pub(super) codex: Arc<std::sync::OnceLock<Arc<super::codex_control::CodexControlService>>>,
    events: ApplicationStatePublisher,
    snapshot_sink: Arc<std::sync::OnceLock<NoticeSnapshotSink>>,
    session_catalog: Option<(Arc<super::session_lifecycle::SessionLifecycle>, crate::target_registry::TargetRegistry)>,
}

impl InboxService {
    pub fn attach_snapshot_sink(&self, sink: NoticeSnapshotSink) {
        let _ = self.snapshot_sink.set(sink);
    }

    pub async fn notice_revision(&self) -> Result<i64, ProtocolError> {
        self.notice_read(|store| store.notice_revision()).await
    }

    pub(super) async fn notice_read<T: Send + 'static>(&self,
        read: impl FnOnce(&SqliteInboxStore) -> Result<T, polar_station_store_sqlite::InboxStoreError> + Send + 'static
    ) -> Result<T,ProtocolError> {
        let store = self.store.clone();
        let unavailable = || ProtocolError::new("inbox_unavailable","Notification history is unavailable",true);
        tokio::task::spawn_blocking(move || {
            let store = store.lock().map_err(|_|unavailable())?;
            read(&store).map_err(|_|unavailable())
        }).await.map_err(|_| unavailable())?
    }

    pub fn with_session_catalog(
        mut self,
        lifecycle: Arc<super::session_lifecycle::SessionLifecycle>,
        targets: crate::target_registry::TargetRegistry,
    ) -> Self {
        self.session_catalog = Some((lifecycle, targets));
        self
    }

    async fn original_terminal_session(&self, origin: &TerminalOriginHandleV1, observed_at: u64) -> (String, Option<String>) {
        let id = &origin.tmux_session_id;
        let target_id = &origin.execution_target_id;
        let Some((lifecycle, targets)) = &self.session_catalog else { return (id.clone(), None) };
        let Some(target) = targets.get(target_id) else { return (id.clone(), None) };
        let Some(entry) = lifecycle.published_origin(target_id, target.configuration_revision(), id).await
            else { return (id.clone(), None) };
        let Some(binding) = &entry.binding else { return (id.clone(), None) };
        let created = binding.created_unix_seconds;
        if u64::try_from(created).ok().is_none_or(|time| time.saturating_mul(1000) > observed_at) {
            return (id.clone(), None);
        }
        use sha2::{Digest, Sha256};
        let id = entry.fact.identity.tmux_session_id.to_string();
        let hash = format!("{:x}", Sha256::digest(binding.server_generation.as_bytes()));
        let instance = super::inbox_overview::terminal_notice_instance(target_id, &id, &hash, created);
        (id, Some(instance))
    }

    pub(super) async fn stored_terminal_notice(
        &self,
        id: &str,
    ) -> Result<Option<InboxMessage>, ProtocolError> {
        let store = self.store.clone();
        let id = id.to_owned();
        let unavailable = || {
            ProtocolError::new(
                "inbox_unavailable",
                "Notification details are unavailable",
                true,
            )
        };
        tokio::task::spawn_blocking(move || {
            store
                .lock()
                .map_err(|_| unavailable())?
                .get(&id)
                .map_err(|_| unavailable())
        })
        .await
        .map_err(|_| unavailable())?
    }

    pub async fn terminal_snapshot_origin(&self, record: &str) -> Result<NoticeSnapshotOrigin, ProtocolError> {
        let unavailable = || ProtocolError::new("notice_unavailable", "The original notification is unavailable.", false);
        let id = record.strip_prefix("terminal:").ok_or_else(unavailable)?;
        let message = self.stored_terminal_notice(id).await?.ok_or_else(unavailable)?;
        Ok(NoticeSnapshotOrigin::from_terminal(&message))
    }

    #[cfg(feature = "codex-control")]
    pub fn attach_codex(&self, codex: Arc<super::codex_control::CodexControlService>) {
        assert!(self.codex.set(codex).is_ok());
    }

    pub fn open(
        store: SqliteInboxStore,
        sessions: SessionRegistry,
        events: ApplicationStatePublisher,
    ) -> Result<Self, String> {
        let mut inbox = Inbox::default();
        store.prune(now_ms()).map_err(|error| error.to_string())?;
        for message in store.page(None, 200).map_err(|error| error.to_string())? {
            inbox.restore(message);
        }
        Ok(Self {
            inbox: Arc::new(Mutex::new(inbox)),
            store: Arc::new(Mutex::new(store)),
            sessions,
            #[cfg(feature = "codex-control")]
            codex: Arc::new(std::sync::OnceLock::new()),
            events,
            snapshot_sink: Arc::default(),
            session_catalog: None,
        })
    }

    async fn synchronize_origin(
        &self,
        native_origin: TerminalOriginHandleV1,
    ) -> Result<Option<InboxMessageProjectionV1>, String> {
        let key = polar_station_protocol::SessionKeyV1 {
            execution_target: polar_station_protocol::ExecutionTarget::new(
                native_origin.execution_target_id.clone(),
            ).map_err(|error| error.to_string())?,
            tmux_session_id: native_origin.tmux_session_id.clone(),
        };
        let Some(session) = self.sessions.terminal_attention(&key).await else { return Ok(None) };
        let Some(attention) = &session.attention else { return Ok(None) };
        let Some(source) = inbox_attention_source(attention.primary_source) else { return Ok(None) };
        let Some(kind) = inbox_attention_kind(attention.state, attention.freshness) else { return Ok(None) };
        let Some(attention_since_ms) = attention.attention_since_ms else { return Ok(None) };
        if attention.summary_sections.is_empty() { return Ok(None); }
        let (tmux_session_id, session_instance) = self.original_terminal_session(&native_origin, attention_since_ms).await;
        let input = MessageInput {
            origin: TerminalOrigin {
                workspace_id: native_origin.workspace_id.clone(),
                tab_id: native_origin.tab_id.clone(),
                pane_id: native_origin.pane_id.clone(),
                execution_target_id: native_origin.execution_target_id.clone(),
                tmux_session_id: native_origin.tmux_session_id.clone(),
                session_instance,
                stable_session_reference: (tmux_session_id != native_origin.tmux_session_id).then_some(tmux_session_id),
                consumer_generation: native_origin.consumer_generation,
                native_recovery_token: native_origin.native_recovery_token.clone(),
            },
            session_label: session.display_name.clone(),
            attention: kind,
            source,
            confidence: match attention.confidence {
                SessionAttentionConfidenceV1::Direct => AttentionConfidence::Direct,
                SessionAttentionConfidenceV1::Inferred => AttentionConfidence::Inferred,
            },
            source_event_id: attention.source_event_id.clone(),
            summary: attention.summary_sections.join(" · "),
            source_revision: attention.summary_revision,
            occurred_at_ms: attention_since_ms,
            ai_invocation: None,
        };
        let (message, created) = {
            let mut inbox = self.inbox.lock().map_err(|_| "Inbox is unavailable".to_owned())?;
            let (id, created) = match inbox.observe(input).map_err(|error| error.to_string())? {
                ObserveOutcome::Created(id) => (id, true),
                ObserveOutcome::Updated(id) => (id, false),
                ObserveOutcome::Unchanged => return Ok(None),
            };
            let message = inbox.message(&id).ok_or_else(|| "Inbox message was not found".to_owned())?;
            self.save(message)?;
            (message.clone(), created)
        };
        self.events.publish(ApplicationStateApiV1::InboxV1);
        if let Some(sink) = self.snapshot_sink.get().filter(|_| created) {
            offer_snapshot(sink, NoticeSnapshotOrigin::from_terminal(&message));
        }
        Ok(Some(project(&message)))
    }

    pub async fn dispatch(
        &self,
        request: InboxRequestEnvelopeV1,
    ) -> InboxResponseEnvelopeV1 {
        let request_id = request.request_id.clone();
        let result = self
            .dispatch_command(request.command)
            .await
            .unwrap_or_else(|message| InboxResultV1::Error {
                error: ProtocolError::new("inbox_request_failed", &message, true),
                message: None,
            });
        InboxResponseEnvelopeV1 {
            protocol_version: PROTOCOL_VERSION,
            api: InboxApiV1::InboxV1,
            request_id,
            event_revision: now_ms(),
            result,
        }
    }

    async fn retained_notice(&self, id: &InboxMessageIdV1) -> Result<InboxMessage, String> {
        self.stored_terminal_notice(id.as_str()).await
            .map_err(|error| error.message)?
            .filter(|m| m.id.as_str() == id.as_str()
                && m.created_at_ms >= now_ms().saturating_sub(polar_station_inbox::RETENTION_MS))
            .ok_or_else(|| "This notification is no longer available.".to_owned())
    }

    async fn dispatch_command(&self, command: InboxCommandV1) -> Result<InboxResultV1, String> {
        // Reading a detail must not grow the warm set. Only an explicit mutation
        // of a cold record needs the domain's revision and approval checks.
        if let InboxCommandV1::Reply { message_id, .. }
            | InboxCommandV1::Regenerate { message_id, .. }
            | InboxCommandV1::EditDraft { message_id, .. }
            | InboxCommandV1::Acknowledge { message_id, .. }
            | InboxCommandV1::Approve { message_id, .. }
            | InboxCommandV1::RecordDelivery { message_id, .. } = &command
        {
            let id = domain_id(message_id)?;
            let cold = self.inbox.lock().map_err(|_| "Inbox is unavailable".to_owned())?
                .message(&id).is_none();
            if cold {
                let stored = self.retained_notice(message_id).await?;
                self.inbox.lock().map_err(|_| "Inbox is unavailable".to_owned())?.restore(stored);
            }
        }
        match command {
            InboxCommandV1::ObserveAttention { origin } => {
                // Keep the v1 wire shape for installed clients. This result
                // cannot contain another Session or any pagination cursor.
                let change = self.synchronize_origin(origin).await?;
                Ok(InboxResultV1::Page {
                    page: InboxPageV1 {
                        unread_count: u32::from(change.as_ref().is_some_and(|m| m.unread)),
                        messages: change.into_iter().collect(),
                        next_before_created_at_ms: None,
                        overview: Default::default(),
                    },
                })
            }
            InboxCommandV1::GetMessage { message_id } => {
                let message = self.retained_notice(&message_id).await?;
                Ok(InboxResultV1::Message { message: project(&message) })
            }
            InboxCommandV1::GetPage {
                before_created_at_ms,
                limit,
            } => {
                let messages = self
                    .store
                    .lock()
                    .map_err(|_| "Inbox store is unavailable".to_owned())?
                    .page(before_created_at_ms, usize::from(limit))
                    .map_err(|error| error.to_string())?;
                let unread_count = messages.iter().filter(|message| message.unread).count() as u32;
                let next = messages.last().map(|message| message.created_at_ms);
                let messages: Vec<_> = messages.iter().map(project).collect();
                let overview = self.overview(&messages).await;
                Ok(InboxResultV1::Page {
                    page: InboxPageV1 {
                        messages,
                        overview,
                        next_before_created_at_ms: next,
                        unread_count,
                    },
                })
            }
            InboxCommandV1::Reply {
                message_id,
                expected_revision,
                reply,
            } => {
                let id = domain_id(&message_id)?;
                let (revision, summary) = {
                    let mut inbox = self
                        .inbox
                        .lock()
                        .map_err(|_| "Inbox is unavailable".to_owned())?;
                    let revision = inbox
                        .reply(&id, expected_revision, &reply)
                        .map_err(|error| error.to_string())?;
                    let message = inbox
                        .message(&id)
                        .ok_or_else(|| "Inbox message was not found".to_owned())?;
                    self.save(message)?;
                    (revision, message.summary.clone())
                };
                self.generate_draft(id, revision, summary, reply).await
            }
            InboxCommandV1::Regenerate {
                message_id,
                expected_revision,
            } => {
                let id = domain_id(&message_id)?;
                let (summary, reply) = {
                    let inbox = self
                        .inbox
                        .lock()
                        .map_err(|_| "Inbox is unavailable".to_owned())?;
                    let message = inbox
                        .message(&id)
                        .ok_or_else(|| "Inbox message was not found".to_owned())?;
                    if message.revision != expected_revision {
                        return Err(
                            "Inbox revision changed; refresh before regenerating".to_owned()
                        );
                    }
                    (
                        message.summary.clone(),
                        message
                            .reply
                            .clone()
                            .ok_or_else(|| "Reply before regenerating a draft".to_owned())?,
                    )
                };
                self.generate_draft(id, expected_revision, summary, reply)
                    .await
            }
            InboxCommandV1::EditDraft {
                message_id,
                expected_revision,
                draft,
            } => self
                .mutate_message(&message_id, |inbox, id| {
                    inbox.edit_draft(id, expected_revision, &draft)
                })
                .map(|message| InboxResultV1::Message { message }),
            InboxCommandV1::Acknowledge {
                message_id,
                expected_revision,
            } => self
                .mutate_message(&message_id, |inbox, id| {
                    inbox.acknowledge(id, expected_revision)
                })
                .map(|message| InboxResultV1::Message { message }),
            InboxCommandV1::Approve {
                message_id,
                expected_revision,
                delivery_mode,
                approval_nonce,
            } => {
                let id = domain_id(&message_id)?;
                let (authorization, message) = {
                    let mut inbox = self
                        .inbox
                        .lock()
                        .map_err(|_| "Inbox is unavailable".to_owned())?;
                    let authorization = inbox
                        .approve(&id, expected_revision, delivery_mode, &approval_nonce)
                        .map_err(|error| error.to_string())?;
                    let message = inbox
                        .message(&id)
                        .cloned()
                        .ok_or_else(|| "Inbox message was not found".to_owned())?;
                    (authorization, message)
                };
                self.save(&message)?;
                self.events.publish(ApplicationStateApiV1::InboxV1);
                Ok(InboxResultV1::DeliveryRequested {
                    message_id,
                    origin: origin(&authorization.origin),
                    text: authorization.text,
                    delivery_mode,
                    approval_nonce,
                })
            }
            InboxCommandV1::RecordDelivery {
                message_id,
                expected_revision,
                state,
            } => {
                let domain_state = match state {
                    DeliveryReceiptStateV1::Restoring => DeliveryStatus::Restoring,
                    DeliveryReceiptStateV1::Delivered => DeliveryStatus::Delivered,
                    DeliveryReceiptStateV1::FailedBeforeWrite => DeliveryStatus::FailedBeforeWrite,
                    DeliveryReceiptStateV1::DeliveryUnknown => DeliveryStatus::DeliveryUnknown,
                };
                self.mutate_message(&message_id, |inbox, id| {
                    inbox.record_delivery(id, expected_revision, domain_state)
                })?;
                Ok(InboxResultV1::DeliveryReceipt {
                    message_id,
                    state,
                    error: None,
                })
            }
        }
    }

    async fn generate_draft(
        &self,
        id: InboxMessageId,
        revision: u64,
        summary: String,
        reply: String,
    ) -> Result<InboxResultV1, String> {
        let started = Instant::now();
        match self.sessions.generate_reply_draft(&summary, &reply).await {
            Ok(draft) => {
                let mut inbox = self
                    .inbox
                    .lock()
                    .map_err(|_| "Inbox is unavailable".to_owned())?;
                inbox
                    .record_draft(
                        &id,
                        revision,
                        &draft,
                        "configured",
                        started.elapsed().as_millis() as u64,
                    )
                    .map_err(|error| error.to_string())?;
                let message = inbox
                    .message(&id)
                    .cloned()
                    .ok_or_else(|| "Inbox message was not found".to_owned())?;
                self.save(&message)?;
                self.events.publish(ApplicationStateApiV1::InboxV1);
                Ok(InboxResultV1::Message {
                    message: project(&message),
                })
            }
            Err(error) => {
                let mut inbox = self
                    .inbox
                    .lock()
                    .map_err(|_| "Inbox is unavailable".to_owned())?;
                inbox
                    .fail_draft(
                        &id,
                        revision,
                        &sanitize_error(&error),
                        started.elapsed().as_millis() as u64,
                    )
                    .map_err(|failure| failure.to_string())?;
                let message = inbox
                    .message(&id)
                    .cloned()
                    .ok_or_else(|| "Inbox message was not found".to_owned())?;
                self.save(&message)?;
                Ok(InboxResultV1::Message {
                    message: project(&message),
                })
            }
        }
    }

    fn mutate_message(
        &self,
        id: &InboxMessageIdV1,
        mutate: impl FnOnce(&mut Inbox, &InboxMessageId) -> Result<u64, polar_station_inbox::InboxError>,
    ) -> Result<InboxMessageProjectionV1, String> {
        let id = domain_id(id)?;
        let mut inbox = self
            .inbox
            .lock()
            .map_err(|_| "Inbox is unavailable".to_owned())?;
        mutate(&mut inbox, &id).map_err(|error| error.to_string())?;
        let message = inbox
            .message(&id)
            .cloned()
            .ok_or_else(|| "Inbox message was not found".to_owned())?;
        self.save(&message)?;
        self.events.publish(ApplicationStateApiV1::InboxV1);
        Ok(project(&message))
    }

    fn save(&self, message: &InboxMessage) -> Result<(), String> {
        self.store
            .lock()
            .map_err(|_| "Inbox store is unavailable".to_owned())?
            .save(message)
            .map_err(|error| error.to_string())
    }
}

fn domain_id(id: &InboxMessageIdV1) -> Result<InboxMessageId, String> {
    InboxMessageId::new(id.as_str()).map_err(|error| error.to_string())
}
fn origin(value: &TerminalOrigin) -> TerminalOriginHandleV1 {
    TerminalOriginHandleV1 {
        workspace_id: value.workspace_id.clone(),
        tab_id: value.tab_id.clone(),
        pane_id: value.pane_id.clone(),
        execution_target_id: value.execution_target_id.clone(),
        tmux_session_id: value.tmux_session_id.clone(),
        consumer_generation: value.consumer_generation,
        native_recovery_token: value.native_recovery_token.clone(),
    }
}
pub(super) fn project(value: &InboxMessage) -> InboxMessageProjectionV1 {
    InboxMessageProjectionV1 {
        id: InboxMessageIdV1::new(value.id.as_str()).expect("stored Inbox ID remains valid"),
        origin: origin(&value.origin),
        session_label: value.session_label.clone(),
        attention: format!("{:?}", value.attention).to_ascii_lowercase(),
        source: value.source,
        confidence: value.confidence,
        summary: value.summary.clone(),
        created_at_ms: value.created_at_ms,
        revision: value.revision,
        unread: value.unread,
        reply: value.reply.clone(),
        draft: value.draft.clone(),
        draft_status: match value.draft_status {
            polar_station_inbox::DraftStatus::None => InboxDraftStatusV1::None,
            polar_station_inbox::DraftStatus::Generating => InboxDraftStatusV1::Generating,
            polar_station_inbox::DraftStatus::Ready => InboxDraftStatusV1::Ready,
            polar_station_inbox::DraftStatus::Failed => InboxDraftStatusV1::Failed,
            polar_station_inbox::DraftStatus::Approved => InboxDraftStatusV1::Approved,
        },
        stale_context: false,
        ai_invocation: value
            .ai_invocation
            .as_ref()
            .map(|ai| AiInvocationProjectionV1 {
                provider: ai.provider.clone(),
                model: ai.model.clone(),
                duration_ms: ai.duration_ms,
                error: ai.error.clone(),
            }),
    }
}
fn inbox_attention_kind(
    value: SessionAttentionStateV1,
    freshness: SessionSummaryFreshnessV1,
) -> Option<AttentionKind> {
    if matches!(
        freshness,
        SessionSummaryFreshnessV1::Analyzing | SessionSummaryFreshnessV1::Unavailable
    ) {
        return None;
    }
    match value {
        SessionAttentionStateV1::Idle
        | SessionAttentionStateV1::Unknown
        | SessionAttentionStateV1::Working => None,
        SessionAttentionStateV1::ReviewReady => Some(AttentionKind::ReviewReady),
        SessionAttentionStateV1::NeedsAttention => Some(AttentionKind::NeedsAttention),
        SessionAttentionStateV1::ApprovalRequired => Some(AttentionKind::ApprovalRequired),
        SessionAttentionStateV1::DecisionRequired => Some(AttentionKind::DecisionRequired),
        SessionAttentionStateV1::PermissionRequired => Some(AttentionKind::PermissionRequired),
        SessionAttentionStateV1::Failed => Some(AttentionKind::Failed),
    }
}
fn inbox_attention_source(value: SessionAttentionSourceV1) -> Option<AttentionSource> {
    Some(match value {
        SessionAttentionSourceV1::ProgramStatus => return None,
        SessionAttentionSourceV1::Unspecified => AttentionSource::Unspecified,
        SessionAttentionSourceV1::TmuxActivity => AttentionSource::TmuxActivity,
        SessionAttentionSourceV1::TmuxBell => AttentionSource::TmuxBell,
        SessionAttentionSourceV1::PaneTitle => AttentionSource::PaneTitle,
        SessionAttentionSourceV1::AgentHook => AttentionSource::AgentHook,
        SessionAttentionSourceV1::AiClassification => AttentionSource::AiClassification,
    })
}
pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}
fn sanitize_error(value: &str) -> String {
    value
        .split_whitespace()
        .take(40)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(512)
        .collect()
}


