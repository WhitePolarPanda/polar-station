//! Station management contracts and a mounted runtime resource. The Host owns
//! inventory, connections, input, fences and receipts; this owns no second store.
use anyhow::{ensure, Context, Result};
pub use polar_station_inbox::DeliveryStatus;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock, Weak};

pub mod discovery;
pub mod input;
pub use input::{InputJob, InputRequest, InputResolution, ResolveInput, SelectedSession};
pub mod routing;
pub mod session_list;

pub mod methods {
    pub const LIST: &str = "station.sessions.list";
    pub const SHOW: &str = "station.sessions.show";
    pub const SEND: &str = "station.sessions.send";
    pub const RECEIPT: &str = "station.sessions.receipt";
    pub const OFFER: &str = "station.sessions.offer";
    pub const SEND_CONFIRMED: &str = "station.sessions.send_confirmed";
    pub const CONVERSATION_READ: &str = "station.sessions.conversation.read";
    pub const ALL: &[&str] = &[LIST, SHOW, SEND, RECEIPT, OFFER, SEND_CONFIRMED, CONVERSATION_READ];
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationReadRequest {
    pub reference: SessionReference,
    pub before: Option<ConversationCursor>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationCursor {
    pub revision: String,
    pub provider_cursor: Option<String>,
    pub item_index: u8,
    pub bytes_read: u32,
    pub anchor_item: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationPage {
    pub revision: String,
    pub parts: Vec<ConversationPart>,
    pub next: Option<ConversationCursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationPart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<i64>,
    pub id: String,
    pub role: ConversationRole,
    pub offset: u32,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConversationRole {
    User,
    Assistant,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListRequest {
    pub target_id: Option<String>,
}
/// Existing authenticated local Session operation envelope.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalRequest {
    ResolveInput { input: ResolveInput },
    ResolveTerminalBinding {
        binding: polar_tmux_types::PaneContentBindingV1,
    },
    Show { principal: String, input: ShowRequest },
    List {
        input: ListRequest,
    },
    Send {
        principal: String,
        input: SendRequest,
    },
    Receipt {
        principal: String,
        input: ReceiptRequest,
    },
}

/// An access path, not a global physical-Host deduplication key or capability.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionReference {
    pub source_host_id: String,
    pub host_epoch: String,
    pub target_id: String,
    /// Target configuration generation; unrelated tmux topology does not invalidate it.
    pub target_revision: u64,
    pub server_generation: String,
    pub session_id: String,
    pub session_created: i64,
    pub pane_id: String,
    pub pane_incarnation: String,
}
impl SessionReference {
    pub fn server_fingerprint(generation: &str) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(generation.as_bytes()))
    }

    /// Text input is fenced by the exact marker and focus relationship
    /// observed at selection. A live terminal stream has its own stable identity.
    pub fn input_fingerprint(
        id: &str, pid: Option<u32>, generation: &str, active: bool, marker: Option<&str>,
    ) -> String {
        let proof = format!("{}:{}:{}:{}", generation.len(), generation, u8::from(active), marker.unwrap_or_default());
        Self::pane_fingerprint(id, pid, &proof)
    }

    pub fn pane_fingerprint(id: &str, pid: Option<u32>, generation: &str) -> String {
        use sha2::{Digest, Sha256};
        let proof = format!("{id}:{}:{generation}", pid.unwrap_or(0));
        format!("{:x}", Sha256::digest(proof.as_bytes()))
    }

    pub fn validate(&self) -> Result<()> {
        for s in [&self.source_host_id, &self.host_epoch, &self.target_id] {
            identifier(s)?;
        }
        ensure!(
            self.target_revision > 0 && self.session_created >= 0,
            "invalid Session observation version"
        );
        for (s, prefix) in [(&self.session_id, '$'), (&self.pane_id, '%')] {
            ensure!(
                s.strip_prefix(prefix).is_some_and(|v| !v.is_empty()
                    && v.bytes().all(|b| b.is_ascii_digit())
                    && v.parse::<u64>().is_ok()),
                "original tmux object ID required"
            );
        }
        for s in [&self.server_generation, &self.pane_incarnation] {
            ensure!(
                s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid incarnation fingerprint"
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendRequest {
    pub intent_id: String,
    pub reference: SessionReference,
    pub text: String,
    pub press_enter: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReceiptRequest {
    pub intent_id: String,
    pub reference: SessionReference,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TargetView {
    pub target_id: String,
    pub label: String,
    pub available: bool,
    pub error: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaneView {
    #[serde(default)]
    pub active: bool,
    pub reference: SessionReference,
    pub working_directory: String,
    pub available: bool,
}
/// Facts from the same original agent catalog used by the Session list.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentContext {
    pub title: String,
    pub preview: Option<String>,
    pub status: String,
    pub updated_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_directory: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionView {
    #[serde(default)]
    pub agent: Option<AgentContext>,
    pub target_id: String,
    pub session_id: String,
    /// Stable Station reference proven by the marker in this live observation.
    #[serde(default)]
    pub managed_reference: Option<String>,
    pub name: String,
    pub kind: String,
    pub original_agent_id: Option<String>,
    pub summary: Vec<String>,
    pub panes: Vec<PaneView>,
}
impl SessionView {
    /// Display title from the original agent catalog, independent of the terminal identity.
    pub fn display_title(&self) -> &str {
        self.agent.as_ref().map_or_else(
            || {
                if self.kind == "codex_plane" {
                    "Codex Session"
                } else {
                    &self.name
                }
            },
            |agent| agent.title.as_str(),
        )
    }

    /// Resolve the same live endpoint used by the desktop Bottom Bar.
    pub fn input_pane(&self) -> Option<&PaneView> {
        self.panes.iter().find(|pane| pane.active && pane.available)
            .or_else(|| (self.panes.len() == 1).then(|| &self.panes[0]).filter(|pane| pane.available))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Catalog {
    pub source_host_id: String,
    #[serde(default)]
    pub source_host_name: String,
    pub host_epoch: String,
    pub targets: Vec<TargetView>,
    pub sessions: Vec<SessionView>,
}
/// Read-only validation of an existing terminal before a client opens its view.
/// This carries resource facts, never an executable command or credentials.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreparedSessionView {
    pub reference: SessionReference,
    pub label: String,
    pub agent_type: String,
    pub working_directory: String,
    pub summary: Vec<String>,
}
/// Show only an existing observed terminal; never starts an Agent or writes input.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowRequest {
    pub intent_id: String,
    pub reference: SessionReference,
    pub reason: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShownSession {
    pub window_id: String,
    pub tab_id: String,
    pub pane_id: String,
    pub reused: bool,
}
/// Determines whether the pending draft can be cleared or retried.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmissionDisposition {
    Confirmed,
    Rejected,
    Unconfirmed,
}

impl From<DeliveryStatus> for SubmissionDisposition {
    fn from(state: DeliveryStatus) -> Self {
        match state {
            DeliveryStatus::Delivered => Self::Confirmed,
            DeliveryStatus::FailedBeforeWrite => Self::Rejected,
            _ => Self::Unconfirmed,
        }
    }
}

/// Delivered means terminal input, never task acceptance or completion.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub intent_id: String,
    pub reference: SessionReference,
    pub state: DeliveryStatus,
    pub error: Option<String>,
}
#[async_trait::async_trait]
pub trait SessionBackend: Send + Sync {
    async fn resolve_input(&self, input: ResolveInput) -> Result<InputResolution>;
    async fn read_conversation(&self, _principal: &str, _request: ConversationReadRequest) -> Result<ConversationPage> {
        anyhow::bail!("Conversation history is unavailable on this backend")
    }
    async fn show(&self, _principal: &str, _request: ShowRequest) -> Result<ShownSession> {
        anyhow::bail!("Session presentation is unavailable on this backend")
    }
    async fn list(&self, request: ListRequest) -> Result<Catalog>;
    async fn send(&self, principal: &str, request: SendRequest) -> Result<Receipt>;
    async fn receipt(&self, principal: &str, request: ReceiptRequest) -> Result<Receipt>;
}
#[derive(Default)]
pub struct SessionRuntime {
    backend: RwLock<Option<Weak<dyn SessionBackend>>>,
}
impl SessionRuntime {
    pub async fn read_conversation(&self, principal: &str, request: ConversationReadRequest) -> Result<ConversationPage> {
        identifier(principal)?;
        request.reference.validate()?;
        self.backend()?.read_conversation(principal, request).await
    }
    pub fn bind(&self, backend: &Arc<dyn SessionBackend>) -> Result<()> {
        let mut slot = self.backend.write().expect("Station runtime resource");
        ensure!(
            slot.as_ref().and_then(Weak::upgrade).is_none(),
            "Station Session runtime already mounted"
        );
        *slot = Some(Arc::downgrade(backend));
        Ok(())
    }
    fn backend(&self) -> Result<Arc<dyn SessionBackend>> {
        self.backend
            .read()
            .expect("Station runtime resource")
            .as_ref()
            .and_then(Weak::upgrade)
            .context("Station Session management is unavailable on this host")
    }
    pub async fn list(&self, request: ListRequest) -> Result<Catalog> {
        if let Some(id) = &request.target_id {
            identifier(id)?;
        }
        self.backend()?.list(request).await
    }
    pub async fn prepare_view(&self, reference: SessionReference) -> Result<PreparedSessionView> {
        let selected = self.selected_session(&reference).await?
            .context("The selected terminal changed; choose a fresh session before sending.")?;
        let session = selected.session;
        Ok(PreparedSessionView { reference, label:session.name, agent_type:session.kind,
            working_directory:session.panes[0].working_directory.clone(), summary:session.summary })
    }
    pub async fn show(&self, principal: &str, request: ShowRequest) -> Result<ShownSession> {
        identifier(principal)?;
        identifier(&request.intent_id)?;
        request.reference.validate()?;
        ensure!(!request.reason.trim().is_empty() && request.reason.len() <= 1024 && !request.reason.chars().any(char::is_control), "invalid presentation reason");
        self.backend()?.show(principal, request).await
    }
    pub async fn send(&self, principal: &str, request: SendRequest) -> Result<Receipt> {
        identifier(principal)?;
        identifier(&request.intent_id)?;
        request.reference.validate()?;
        validate_terminal_text(&request.text)?;
        self.backend()?.send(principal, request).await
    }
    pub async fn receipt(&self, principal: &str, request: ReceiptRequest) -> Result<Receipt> {
        identifier(principal)?;
        identifier(&request.intent_id)?;
        request.reference.validate()?;
        self.backend()?.receipt(principal, request).await
    }
}
pub fn validate_terminal_text(text: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty()
            && text.len() <= 8192
            && !text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t'),
        "terminal text must be nonempty, at most 8192 bytes and contain no control sequences"
    );
    Ok(())
}
fn identifier(value: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control),
        "invalid Station management identifier"
    );
    Ok(())
}

/// Existing local session-control extension.
pub const EXTENSION: &str = "polar.station.sessions";

/// Catalog and bottom bar share the same public thread naming policy.
pub fn meaningful_thread_name(name: &str) -> Option<&str> {
    let name = name.trim();
    let generated = name.strip_prefix("Session-").is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()));
    (!name.is_empty() && !generated && !matches!(name, "Codex conversation" | "Codex Session" | "New conversation")).then_some(name)
}

pub fn thread_title(name: Option<&str>, preview: Option<&str>) -> Option<String> {
    if let Some(name) = name.and_then(meaningful_thread_name) {
        return Some(name.into());
    }
    preview.filter(|p| !p.trim().is_empty())
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect())
}

/// Same stable identities for the original Agent, History and attachment review.
pub fn codex_recipient(owner:&str, endpoint:&str, thread:&str) -> Option<String> {
    use sha2::{Digest,Sha256};
    let mut hash=Sha256::new();
    for part in [owner,endpoint,thread] {
        if part.trim().is_empty() {return None;}
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    Some(format!("{:x}",hash.finalize()))
}

pub fn claude_recipient(row:&SessionView) -> Option<String> {
    use sha2::{Digest,Sha256};
    let original=row.original_agent_id.as_deref().filter(|s| !s.is_empty())?;
    let bytes=serde_json::to_vec(&("claude",&row.target_id,original,&row.managed_reference,&row.session_id)).ok()?;
    Some(format!("{:x}",Sha256::digest(bytes)))
}
