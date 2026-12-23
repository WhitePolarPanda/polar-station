//! Original-thread Codex control. Neither terminal input nor task scheduling lives here.
use crate::{validate_stable_identifier, ProtocolValidationError, SessionKeyV1, PROTOCOL_VERSION};
pub use polar_station_inbox::{CodexCompletion, CodexCompletionCursor};
use polar_station_settings::CodexControlSettingsV1;
use serde::{Deserialize, Serialize};

pub const CODEX_CONTROL_API_VERSION: u16 = 2;
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "peer_event", rename_all = "snake_case")]
pub enum CodexPeerEvent {
    ConversationChanged { endpoint_id: String, thread_id: String },
}

pub const CODEX_INPUT_MAX_BYTES: usize = 16 * 1024;
pub const CODEX_COMPLETION_REPLY_ITEM_LIMIT: usize = 32;

pub use polar_station_settings::{CodexRunOptionsV1, CodexSessionTemplateV1};

/// Only displayable settings cross the desktop boundary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexProfileChoiceV1 {
    pub name: String,
    pub revision: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context_window: Option<u64>,
    pub web_search: Option<String>,
    pub apps: Option<bool>,
    #[serde(default)]
    pub catalog_bound: bool,
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexProfilesV1 {
    pub choices: Vec<CodexProfileChoiceV1>,
    pub remembered: Option<String>,
    pub errors: std::collections::BTreeMap<String, String>,
}


#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexCatalogChoiceV1 {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CodexRunCatalogV1 {
    Providers { default_id: String, choices: Vec<CodexCatalogChoiceV1> },
    Models {
        choices: Vec<CodexCatalogChoiceV1>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<CodexModelSelectionV1>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexModelSelectionV1 {
    ProviderDefault,
    Explicit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexApiV1 {
    CodexV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexBindingV1 {
    pub owner_host_id: String,
    pub binding_id: String,
    pub revision: u64,
    pub session: Option<SessionKeyV1>,
    pub endpoint_id: String,
    pub thread_id: String,
    pub telegram_destination_ref: Option<String>,
    pub imessage_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexConnectionStateV1 {
    Unsupported,
    Unbound,
    Connecting,
    Connected,
    Disconnected,
    Stale,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexActivityV1 {
    Idle,
    Active,
    WaitingApproval,
    WaitingInput,
    Completed,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexThreadMetadataV1 {
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_url: Option<String>,
    pub cwd: Option<String>,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub parent_thread_id: Option<String>,
    pub agent_role: Option<String>,
    pub agent_nickname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_permission: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexStateV1 {
    #[serde(default)]
    pub metadata: Box<CodexThreadMetadataV1>,
    #[serde(default)]
    pub thread_name: Option<String>,
    pub binding: CodexBindingV1,
    pub connection: CodexConnectionStateV1,
    pub activity: CodexActivityV1,
    pub turn_id: Option<String>,
    pub final_answer: Option<String>,
    pub error_code: Option<String>,
    pub can_queue: bool,
    pub can_steer: bool,
    pub can_interrupt: bool,
    #[serde(default)]
    pub presentation: Option<CodexSessionPresentationV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexSessionPresentationV1 {
    pub connection_label: String,
    pub task_label: String,
    pub detail: Option<String>,
    pub input_label: String,
    pub actions: Vec<crate::ControlActionProjectionV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexSubmissionStatusV1 {
    Received,
    Submitting,
    Accepted,
    Rejected,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexSubmissionReceiptV1 {
    pub intent_id: String,
    pub status: CodexSubmissionStatusV1,
    pub queue_id: Option<String>,
    pub turn_id: Option<String>,
    pub error_code: Option<String>,
    pub label: String,
    pub clear_input: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexLoadedThreadV1 {
    pub thread_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CodexCommandV1 {
    GetUi,
    StartLocalServer { endpoint_id:String },
    CheckEndpoint { endpoint_id: String },
    GetSettings,
    GetTelegramStatus,
    SetupCurrentTelegram {
        expected_revision: u64,
        allowed_sender_id: Option<i64>,
    },
    SetTelegramEnabled {
        expected_revision: u64,
        enabled: bool,
    },
    ConnectImessageSender {
        expected_revision: u64,
        ssh_target_id: String,
        port: u16,
        pairing: crate::NotificationPairingV1,
    },
    UpdateSettings {
        expected_revision: u64,
        settings: CodexControlSettingsV1,
    },
    StartThread {
        endpoint_id: String,
        #[serde(default)]
        name: Option<String>,
        working_directory: Option<String>,
        #[serde(default)]
        yolo: bool,
        #[serde(default, skip_serializing_if = "CodexRunOptionsV1::is_empty")]
        options: CodexRunOptionsV1,
    },
    /// Observe and resume an existing original Thread, without a terminal.
    OpenThread {
        endpoint_id: String,
        thread_id: String,
        #[serde(default)]
        yolo: bool,
        #[serde(default, skip_serializing_if = "CodexRunOptionsV1::is_empty")]
        options: CodexRunOptionsV1,
    },
    /// Submit visible text to exactly this original Thread; resume only when unloaded.
    SubmitThreadText { endpoint_id: String, thread_id: String, intent_id: String, text: String },
    GetThreadBinding { endpoint_id: String, thread_id: String },
    ReadThread {
        endpoint_id: String,
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_reference: Option<String>,
    },
    ReadThreadPage {
        endpoint_id: String,
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        before: Option<polar_station_session::ConversationCursor>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        watch: bool,
    },
    UpgradeHistory { endpoint_id: String, thread_id: String, expected_revision: String },
    ReadHistoryDetail { endpoint_id: String, thread_id: String },
    ReadRunProfiles { endpoint_id: String, model_provider: String, cwd: String, thread_id: Option<String> },
    ReadRunCatalog { endpoint_id: String, model_provider: Option<String> },
    RenameThread { endpoint_id: String, thread_id: String, name: String },
    ReadDirectory { endpoint_id: String, path: String },
    /// Read persisted history from one endpoint without loading any Thread.
    ListHistory {
        endpoint_id: String,
        cursor: Option<String>,
        search_term: Option<String>,
        #[serde(default)]
        archived: bool,
        #[serde(default)]
        include_subagents: bool,
    },
    ListLoaded {
        endpoint_id: String,
    },
    Bind {
        session: SessionKeyV1,
        endpoint_id: String,
        thread_id: String,
    },
    Unbind {
        binding_id: String,
        expected_revision: u64,
    },
    ReleaseThread { binding_id: String, expected_revision: u64, turn_id: Option<String> },
    GetBindings,
    /// Resolve only the selected original Session. Two matches signal a conflict.
    GetSessionBindings {
        target_id: String,
        session_id: String,
        managed_reference: Option<String>,
        thread_id: Option<String>,
    },
    GetCompletions {
        endpoint_id: Option<String>,
        before: Option<CodexCompletionCursor>,
        limit: u16,
    },
    GetCompletion {
        completion_id: String,
    },
    ReadCompletionReply {
        completion_id: String,
        endpoint_id: String,
        execution_target_id: String,
        cursor: Option<CodexCompletionReplyCursorV1>,
    },
    GetBinding {
        binding_id: String,
    },
    Resume {
        binding_id: String,
        expected_revision: u64,
    },
    UpdateNotifications {
        binding_id: String,
        expected_revision: u64,
        telegram_destination_ref: Option<String>,
        imessage_enabled: bool,
    },
    QueueText {
        binding_id: String,
        expected_revision: u64,
        intent_id: String,
        text: String,
    },
    Steer {
        binding_id: String,
        expected_revision: u64,
        intent_id: String,
        expected_turn_id: String,
        text: String,
    },
    Interrupt {
        binding_id: String,
        expected_revision: u64,
        intent_id: String,
        turn_id: String,
    },
    GetReceipt {
        intent_id: String,
    },
}

pub fn validate_codex_input(text: &str) -> Result<(), ProtocolValidationError> {
    if text.trim().is_empty()
        || text.len() > CODEX_INPUT_MAX_BYTES
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(ProtocolValidationError::InvalidIdentifier("Codex text"));
    }
    Ok(())
}

impl CodexCommandV1 {
    pub fn validate(&self) -> Result<(), ProtocolValidationError> {
        match self {
            Self::ReleaseThread { binding_id, turn_id, .. } => {
                validate_stable_identifier(binding_id, "Codex binding")?;
                if let Some(id) = turn_id { validate_stable_identifier(id, "Codex turn")?; }
                Ok(())
            }
            Self::GetUi | Self::GetSettings | Self::GetBindings | Self::GetTelegramStatus => Ok(()),
            Self::GetSessionBindings { target_id, session_id, managed_reference, thread_id } => {
                validate_stable_identifier(target_id, "Codex target")?;
                validate_stable_identifier(session_id, "Codex Session")?;
                if let Some(id) = managed_reference { validate_stable_identifier(id, "Managed Session")?; }
                if let Some(id) = thread_id { validate_stable_identifier(id, "Codex Thread ID")?; }
                Ok(())
            }
            Self::SetupCurrentTelegram {
                allowed_sender_id, ..
            } => {
                if allowed_sender_id.is_some_and(|id| id <= 0) {
                    return Err(ProtocolValidationError::InvalidIdentifier(
                        "Telegram sender",
                    ));
                }
                Ok(())
            }
            Self::SetTelegramEnabled { .. } => Ok(()),
            Self::ConnectImessageSender {
                ssh_target_id,
                port,
                pairing,
                ..
            } => {
                validate_stable_identifier(ssh_target_id, "SSH target")?;
                if *port == 0 {
                    return Err(ProtocolValidationError::InvalidIdentifier("Host port"));
                }
                pairing.validate()
            }
            Self::GetCompletion { completion_id } => {
                validate_stable_identifier(completion_id, "Codex completion")
            }
            Self::ReadCompletionReply {
                completion_id,
                endpoint_id,
                execution_target_id,
                cursor,
            } => {
                validate_stable_identifier(completion_id, "Codex completion")?;
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                validate_stable_identifier(execution_target_id, "Execution target")?;
                if cursor.as_ref().is_some_and(|cursor| !cursor.is_valid()) {
                    return Err(ProtocolValidationError::InvalidIdentifier(
                        "Codex reply cursor",
                    ));
                }
                Ok(())
            }
            Self::GetCompletions {
                endpoint_id,
                before,
                limit,
            } => {
                if !(1..=32).contains(limit)
                    || before.as_ref().is_some_and(|c| c.validate().is_err())
                {
                    return Err(ProtocolValidationError::InvalidIdentifier(
                        "Codex completion page",
                    ));
                }
                if let Some(id) = endpoint_id {
                    validate_stable_identifier(id, "Codex endpoint")?;
                }
                Ok(())
            }
            Self::UpdateSettings { settings, .. } => settings
                .validate()
                .map_err(|_| ProtocolValidationError::InvalidIdentifier("Codex settings")),
            Self::RenameThread { endpoint_id, thread_id, name } => {
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                validate_stable_identifier(thread_id, "Codex Thread ID")?;
                if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                    return Err(ProtocolValidationError::InvalidIdentifier("thread name"));
                }
                Ok(())
            }
            Self::ReadDirectory { endpoint_id, path } => {
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                if !path.starts_with('/') || path.len() > 4096 || path.chars().any(char::is_control) {
                    return Err(ProtocolValidationError::InvalidIdentifier("directory path"));
                }
                Ok(())
            }
            Self::ReadRunProfiles { endpoint_id, model_provider, cwd, thread_id } => {
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                validate_stable_identifier(model_provider, "Codex model provider")?;
                if let Some(id) = thread_id {
                    validate_stable_identifier(id, "Codex Thread ID")?;
                } else if !cwd.starts_with('/') || cwd.len() > 4096 || cwd.chars().any(char::is_control) {
                    return Err(ProtocolValidationError::InvalidIdentifier("Profile working directory"));
                }
                Ok(())
            }
            Self::ReadRunCatalog { endpoint_id, model_provider } => {
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                if let Some(provider) = model_provider {
                    validate_stable_identifier(provider, "Codex model provider")?;
                }
                Ok(())
            }
            Self::StartThread { endpoint_id, name, working_directory, options, .. } => {
                options.validate().map_err(|_| ProtocolValidationError::InvalidControlCenterCommand)?;
                if options.fork { return Err(ProtocolValidationError::InvalidControlCenterCommand); }
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                if name.as_ref().is_some_and(|v| v.trim().is_empty() || v.len() > 256 || v.chars().any(char::is_control)) {
                    return Err(ProtocolValidationError::InvalidIdentifier("thread name"));
                }
                if working_directory.as_ref().is_some_and(|v| v.is_empty() || v.len()>4096 || v.chars().any(char::is_control)) {
                    return Err(ProtocolValidationError::InvalidIdentifier("working directory"));
                }
                Ok(())
            }
            Self::UpgradeHistory { endpoint_id, thread_id, expected_revision } => {
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                if uuid::Uuid::parse_str(thread_id).is_err() || expected_revision.len() != 64
                    || !expected_revision.bytes().all(|c| c.is_ascii_hexdigit()) {
                    return Err(ProtocolValidationError::InvalidControlCenterCommand);
                }
                Ok(())
            }
            Self::OpenThread { endpoint_id, thread_id, options, .. } => {
                options.validate().map_err(|_| ProtocolValidationError::InvalidControlCenterCommand)?;
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                validate_stable_identifier(thread_id, "Codex Thread ID")
            }
            Self::GetThreadBinding { endpoint_id, thread_id }
            | Self::ReadThread { endpoint_id, thread_id, .. }
            | Self::ReadThreadPage { endpoint_id, thread_id, .. }
            | Self::ReadHistoryDetail { endpoint_id, thread_id } => {
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                if let Self::ReadThreadPage { turn_id: Some(turn), watch, .. } = self {
                    if *watch || turn.is_empty() || turn.len() > 256 || turn.chars().any(char::is_control) {
                        return Err(ProtocolValidationError::InvalidIdentifier("conversation turn"));
                    }
                }
                if let Self::ReadThread { file_reference: Some(path), .. } = self {
                    if path.is_empty() || path.len() > 16384 || path.chars().any(char::is_control) {
                        return Err(ProtocolValidationError::InvalidIdentifier("source file reference"));
                    }
                }
                validate_stable_identifier(thread_id, "Codex Thread ID")
            }
            Self::ListHistory { endpoint_id, cursor, search_term, .. } => {
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                for value in [cursor, search_term].into_iter().flatten() {
                    if value.len() > 4096 || value.chars().any(char::is_control) {
                        return Err(ProtocolValidationError::InvalidControlCenterCommand);
                    }
                }
                Ok(())
            }
            Self::StartLocalServer { endpoint_id } | Self::CheckEndpoint { endpoint_id }
            | Self::ListLoaded { endpoint_id } => {
                validate_stable_identifier(endpoint_id, "Codex endpoint")
            }
            Self::Bind {
                session,
                endpoint_id,
                thread_id,
            } => {
                session.validate()?;
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                validate_stable_identifier(thread_id, "Codex thread")
            }
            Self::GetBinding { binding_id }
            | Self::Resume { binding_id, .. }
            | Self::Unbind { binding_id, .. } => {
                validate_stable_identifier(binding_id, "Codex binding")
            }
            Self::UpdateNotifications {
                binding_id,
                telegram_destination_ref,
                ..
            } => {
                validate_stable_identifier(binding_id, "Codex binding")?;
                if let Some(id) = telegram_destination_ref {
                    validate_stable_identifier(id, "Telegram destination")?;
                }
                Ok(())
            }
            Self::SubmitThreadText { endpoint_id, thread_id, intent_id, text } => {
                validate_stable_identifier(endpoint_id, "Codex endpoint")?;
                validate_stable_identifier(thread_id, "Codex Thread ID")?;
                validate_stable_identifier(intent_id, "Codex intent")?;
                validate_codex_input(text)
            }
            Self::QueueText {
                binding_id,
                intent_id,
                text,
                ..
            }
            | Self::Steer {
                binding_id,
                intent_id,
                text,
                ..
            } => {
                validate_stable_identifier(binding_id, "Codex binding")?;
                validate_stable_identifier(intent_id, "Codex intent")?;
                if let Self::Steer {
                    expected_turn_id, ..
                } = self
                {
                    validate_stable_identifier(expected_turn_id, "Codex turn")?;
                }
                validate_codex_input(text)
            }
            Self::Interrupt {
                binding_id,
                intent_id,
                turn_id,
                ..
            } => {
                validate_stable_identifier(binding_id, "Codex binding")?;
                validate_stable_identifier(intent_id, "Codex intent")?;
                validate_stable_identifier(turn_id, "Codex turn")
            }
            Self::GetReceipt { intent_id } => validate_stable_identifier(intent_id, "Codex intent"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexRequestEnvelopeV1 {
    pub protocol_version: u32,
    pub api: CodexApiV1,
    pub request_id: String,
    pub owner_host_id: String,
    pub command: CodexCommandV1,
}
impl CodexRequestEnvelopeV1 {
    pub fn validate(&self) -> Result<(), ProtocolValidationError> {
        if serde_json::to_vec(self).map_or(true, |v| v.len() > 64 * 1024) {
            return Err(ProtocolValidationError::InvalidIdentifier(
                "Codex request size",
            ));
        }
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolValidationError::InvalidIdentifier(
                "Codex protocol version",
            ));
        }
        validate_stable_identifier(&self.request_id, "Codex request")?;
        validate_stable_identifier(&self.owner_host_id, "Codex owner")?;
        self.command.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CodexResultV1 {
    Ui {
        labels: std::collections::BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        file_reference_lookup: bool,
    },
    Completions {
        completions: Vec<CodexCompletionProjectionV1>,
        next_before: Option<CodexCompletionCursor>,
    },
    CompletionReply {
        page: CodexCompletionReplyPageV1,
    },
    TelegramStatus {
        status: CodexChannelStatusV1,
    },
    Settings {
        settings: CodexControlSettingsV1,
    },
    EndpointReady,
    Thread {
        thread: CodexHistoryThreadV1,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_file_reference: Option<String>,
    },
    ThreadPage { page: polar_station_session::ConversationPage },
    HistoryDetail { detail: CodexHistoryDetailV1 },
    RunProfiles { profiles: CodexProfilesV1 },
    RunCatalog { catalog: CodexRunCatalogV1 },
    Directories { paths: Vec<String> },
    History {
        threads: Vec<CodexHistoryThreadV1>,
        next_cursor: Option<String>,
    },
    Loaded {
        threads: Vec<CodexLoadedThreadV1>,
    },
    Bindings {
        bindings: Vec<CodexStateV1>,
    },
    Binding {
        binding: Option<CodexStateV1>,
    },
    Receipt {
        receipt: Option<CodexSubmissionReceiptV1>,
    },
    Error {
        code: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexHistoryThreadV1 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default)]
    pub preview: Option<String>,
    pub thread_id: String,
    pub display_name: String,
    pub cwd: String,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recency_at: Option<i64>,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexCompletionProjectionV1 {
    pub completion: CodexCompletion,
    pub deliveries: Vec<CodexDeliveryProjectionV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexCompletionReplyCursorV1 {
    pub provider_cursor: Option<String>,
    pub item_index: u8,
    pub byte_offset: u32,
}

impl CodexCompletionReplyCursorV1 {
    fn is_valid(&self) -> bool {
        usize::from(self.item_index) < CODEX_COMPLETION_REPLY_ITEM_LIMIT
            && self.provider_cursor.as_ref().is_none_or(|cursor| {
                !cursor.is_empty() && cursor.len() <= 1024 && !cursor.chars().any(char::is_control)
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexCompletionReplyPageV1 {
    pub parts: Vec<CodexCompletionReplyPartV1>,
    pub next: Option<CodexCompletionReplyCursorV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexCompletionReplyPartV1 {
    pub text: String,
    pub continues_message: bool,
}

/// Identical destination for a mobile completion notification and a bound
/// Session row. This identifies the original conversation, not an access grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexMobileSessionV1 {
    owner_host_id: String,
    endpoint_id: String,
    thread_id: String,
    binding_id: String,
    binding_revision: u64,
}

impl From<&CodexStateV1> for CodexMobileSessionV1 {
    fn from(state: &CodexStateV1) -> Self {
        let binding = &state.binding;
        Self {
            owner_host_id: binding.owner_host_id.clone(),
            endpoint_id: binding.endpoint_id.clone(),
            thread_id: binding.thread_id.clone(),
            binding_id: binding.binding_id.clone(),
            binding_revision: binding.revision,
        }
    }
}

impl From<&CodexCompletionProjectionV1> for CodexMobileSessionV1 {
    fn from(notice: &CodexCompletionProjectionV1) -> Self {
        let origin = &notice.completion.origin;
        Self {
            owner_host_id: origin.owner_host_id.clone(),
            endpoint_id: origin.endpoint_id.clone(),
            thread_id: origin.thread_id.clone(),
            binding_id: origin.binding_id.clone(),
            binding_revision: origin.binding_revision,
        }
    }
}

impl CodexMobileSessionV1 {
    pub fn read_history(
        &self,
        request_id: String,
    ) -> Result<CodexRequestEnvelopeV1, ProtocolValidationError> {
        self.request(
            request_id,
            CodexCommandV1::ReadHistoryDetail {
                endpoint_id: self.endpoint_id.clone(),
                thread_id: self.thread_id.clone(),
            },
        )
    }

    /// Prepare a reply against fresh Host state. The executing Host must still
    /// authorize the caller and validate the binding revision on submission.
    pub fn queue_reply(
        &self,
        current: &CodexStateV1,
        intent_id: String,
        text: String,
    ) -> Result<CodexRequestEnvelopeV1, ProtocolValidationError> {
        if *self != Self::from(current) || !current.can_queue {
            return Err(ProtocolValidationError::InvalidIdentifier(
                "mobile Codex reply destination",
            ));
        }
        self.request(
            intent_id.clone(),
            CodexCommandV1::QueueText {
                binding_id: self.binding_id.clone(),
                expected_revision: self.binding_revision,
                intent_id,
                text,
            },
        )
    }

    fn request(
        &self,
        request_id: String,
        command: CodexCommandV1,
    ) -> Result<CodexRequestEnvelopeV1, ProtocolValidationError> {
        let request = CodexRequestEnvelopeV1 {
            protocol_version: PROTOCOL_VERSION,
            api: CodexApiV1::CodexV1,
            request_id,
            owner_host_id: self.owner_host_id.clone(),
            command,
        };
        request.validate()?;
        Ok(request)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexDeliveryProjectionV1 {
    pub channel: String,
    pub status: String,
    pub label: String,
    pub created_at_ms: u64,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexChannelStatusV1 {
    pub state: CodexChannelStateV1,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexChannelStateV1 {
    Disabled,
    Connecting,
    Ready,
    Error,
    Unsupported,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexResponseEnvelopeV1 {
    pub protocol_version: u32,
    pub api: CodexApiV1,
    pub request_id: String,
    pub owner_host_id: String,
    pub result: CodexResultV1,
}

impl CodexResponseEnvelopeV1 {
    pub fn validate(&self) -> Result<(), ProtocolValidationError> {
        if self.protocol_version != PROTOCOL_VERSION
            || serde_json::to_vec(self).map_or(true, |v| v.len() > 512 * 1024)
        {
            return Err(ProtocolValidationError::InvalidIdentifier("Codex response"));
        }
        validate_stable_identifier(&self.request_id, "Codex request")?;
        validate_stable_identifier(&self.owner_host_id, "Codex owner")
    }
}

/// Read-only text for the selected history row. Never a generated summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexHistoryDetailV1 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade: Option<HistoryUpgradeV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_revision: Option<String>,
    pub thread: CodexHistoryThreadV1,
    pub turn_id: Option<String>,
    pub turn_status: Option<String>,
    pub user_text: Option<String>,
    pub assistant_text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryUpgradeV1 {
    Ready, Busy, Unsupported, Upgraded, Failed, Unknown,
}


