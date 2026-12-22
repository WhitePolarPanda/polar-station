//! Compact Columbus commands for authenticated Station desktop clients.
use crate::{validate_stable_identifier, ProtocolValidationError, PROTOCOL_VERSION};
use polar_station_session::discovery::{SessionHit, SessionSource};
use polar_station_session::ConversationCursor;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumbusApi {
    ColumbusV1,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryScope {
    pub host: String,
    pub endpoint: String,
    pub harness: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryMode { Incremental, Full }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ColumbusCommand {
    HistorySources {},
    HistoryStart { ticket: uuid::Uuid, selections: Vec<HistoryScope>, mode: HistoryMode },
    HistoryNext { ticket: uuid::Uuid, step: u64 },
    HistoryCancel { ticket: uuid::Uuid },
    Candidates { query: String },
    PrepareSearch { query: String, #[serde(default)] target: Option<uuid::Uuid> },
    Ask {
        query: String,
    },
    Narrow { view_id: String, filter: usize },
    Refine { view_id: String, query: String },
    ReviewExplorer { view_id: String },
    ReviewResultPage { view_id: String },
    TreeDraft { view_id: String, sources: Vec<SessionSource>, #[serde(default)] target: Option<uuid::Uuid> },
    ConfirmFiling { view_id: String, draft: Box<TreeDraft>, #[serde(default)] sequence: u64, request: uuid::Uuid },
    ActiveExplorer { tree: uuid::Uuid },
    SaveTree { view_id: String, draft: Box<TreeDraft>, base: Option<polar_cas::ContentRef> },
    SavedResults { #[serde(default)] cursor: Option<SavedResultCursor> },
    OpenSavedResult { id: uuid::Uuid, #[serde(default)] result_page: bool },
    SavedTrees {},
    ImportSavedClassification {revision:polar_cas::ContentRef},
    TreeVersions { tree: uuid::Uuid, offset: usize },
    EditSaved { revision: polar_cas::ContentRef },
    SavedExplorer { revision: polar_cas::ContentRef },
    ContinueReview { search_id: String, offset: usize },
    Preview {
        source: SessionSource,
        input_id: Option<String>,
        before: Option<ConversationCursor>,
    },
    Open {
        sources: Vec<SessionSource>,
    },
    Explorer {
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sources: Option<Vec<polar_station_session::discovery::SessionSource>>,
    },
    ExplorerChunk {
        digest: String,
        offset: usize,
    },
    Search {
        query: String,
        offset: u32,
        limit: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumbusRequest {
    pub protocol_version: u32,
    pub api: ColumbusApi,
    pub request_id: String,
    pub command: ColumbusCommand,
}

impl ColumbusRequest {
    pub fn validate(&self) -> Result<(), ProtocolValidationError> {
        validate_stable_identifier(&self.request_id, "Columbus request")?;
        let valid = match &self.command {
            ColumbusCommand::HistorySources {} => true,
            ColumbusCommand::HistoryStart { ticket, selections, .. } => {
                !ticket.is_nil() && (1..=16).contains(&selections.len())
                    && selections.iter().collect::<std::collections::BTreeSet<_>>().len() == selections.len()
                    && selections.iter().all(|s| s.harness == "codex" &&
                        [&s.host, &s.endpoint].iter().all(|v| !v.is_empty() && v.len() <= 256))
            }
            ColumbusCommand::HistoryNext { ticket, step } => !ticket.is_nil() && *step > 0,
            ColumbusCommand::HistoryCancel { ticket } => !ticket.is_nil(),
            ColumbusCommand::Search { query, limit, .. } => {
                query.len() <= 4096 && (1..=100).contains(limit)
            }
            ColumbusCommand::PrepareSearch { query, .. } | ColumbusCommand::Candidates { query } | ColumbusCommand::Ask { query } => !query.trim().is_empty() && query.len() <= 4096,
            ColumbusCommand::ReviewResultPage { view_id } | ColumbusCommand::ReviewExplorer { view_id } | ColumbusCommand::Narrow { view_id, .. } => validate_stable_identifier(view_id, "Columbus view").is_ok(),
            ColumbusCommand::TreeDraft { view_id, sources, .. } => !sources.is_empty() && sources.len() < 4096 && sources.iter().all(valid_source) && validate_stable_identifier(view_id, "Columbus view").is_ok(),
            ColumbusCommand::SavedResults { .. } => true,
            ColumbusCommand::OpenSavedResult { id, .. } => !id.is_nil(),
            ColumbusCommand::ActiveExplorer { tree } => !tree.is_nil(),
            ColumbusCommand::ConfirmFiling { view_id, draft, .. } | ColumbusCommand::SaveTree { view_id, draft, .. } => validate_stable_identifier(view_id, "Columbus view").is_ok() && !draft.members.is_empty() && draft.members.len() + draft.topics.len() < 4096,
            ColumbusCommand::SavedTrees {} | ColumbusCommand::TreeVersions { .. } => true,
            ColumbusCommand::ImportSavedClassification{revision} | ColumbusCommand::EditSaved { revision } | ColumbusCommand::SavedExplorer { revision } => revision.id.require_sha256().is_ok(),
            ColumbusCommand::Refine { view_id, query } => validate_stable_identifier(view_id, "Columbus view").is_ok() && !query.trim().is_empty() && query.len() <= 4096,
            ColumbusCommand::ContinueReview { search_id, .. } => validate_stable_identifier(search_id, "Columbus search").is_ok(),
            ColumbusCommand::Preview { source, input_id, .. } => {
                valid_source(source) && input_id.as_ref().is_none_or(|id| id.len() <= 256)
            }
            ColumbusCommand::Open { sources } => {
                let mut unique = std::collections::BTreeSet::new();
                (1..=100).contains(&sources.len()) && sources.iter().all(|s| valid_source(s) && unique.insert((&s.owner, &s.endpoint, &s.thread)))
            }
            ColumbusCommand::Explorer { query, sources } => {
                query.len() <= 4096 && sources.as_ref().is_none_or(|s| s.iter().all(valid_source))
            }
            ColumbusCommand::ExplorerChunk { digest, .. } => {
                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
            }
        };
        if self.protocol_version != PROTOCOL_VERSION || !valid {
            return Err(ProtocolValidationError::InvalidIdentifier("Columbus query"));
        }
        Ok(())
    }
}

fn valid_source(source: &SessionSource) -> bool {
    [&source.owner, &source.endpoint, &source.thread].into_iter().all(|s| validate_stable_identifier(s, "Session source").is_ok())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenedSession {
    pub source: SessionSource,
    pub terminal: Option<crate::SessionIdentityV1>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ColumbusFilter {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub path: Vec<String>,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftTopic {
    pub id: uuid::Uuid,
    pub parent: Option<uuid::Uuid>,
    pub title: String,
    pub explanation: String,
    #[serde(default)]
    pub order: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftMember {
    pub source: SessionSource,
    pub topic: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_topics: Vec<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_name: Option<String>,
    #[serde(default)]
    pub sequence: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<ActiveTreeEntry>,
    pub id: uuid::Uuid,
    pub title: String,
    pub perspective: String,
    pub topics: Vec<DraftTopic>,
    pub members: Vec<DraftMember>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveTreeEntry {
    pub tree: uuid::Uuid,
    pub title: String,
    pub sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedResultCursor {
    pub saved_ms: u64,
    pub id: uuid::Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedResultEntry {
    pub id: uuid::Uuid,
    pub title: String,
    pub saved_ms: u64,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEntry {
    pub tree: uuid::Uuid,
    pub title: String,
    pub revision: polar_cas::ContentRef,
    pub height: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewGroup {
    pub label: String,
    pub members: Vec<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewGroups {
    pub topic: Vec<ReviewGroup>,
    pub host: Vec<ReviewGroup>,
    pub repo: Vec<ReviewGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicNote {
    pub path: Vec<String>,
    pub explanation: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDisplay {
    #[serde(skip)]
    pub filing_base: Option<Box<TreeDraft>>,
    #[serde(default)]
    pub result_page_version: u8,
    #[serde(default)]
    pub target: Option<uuid::Uuid>,
    #[serde(default)]
    pub title: String,
    pub groups: ReviewGroups,
    pub question: String,
    pub conditions: Vec<String>,
    pub parent_count: Option<usize>,
    pub can_continue: bool,
    pub perspective: String,
    pub topic_notes: Vec<TopicNote>,
    pub suggestions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ColumbusResult {
    HistorySources { ticket: uuid::Uuid, scopes: Vec<HistoryScope>, gaps: Vec<HistoryScope> },
    HistoryProgress { ticket: uuid::Uuid, step: u64, scanned: usize, skipped: usize, done: bool, status: String },
    Preview { content: String, before: Option<ConversationCursor> },
    Opened { sessions: Vec<OpenedSession> },
    Prepared { search_id: String, total: usize },
    Draft { draft: Box<TreeDraft>, view_id: String, question: String, base: Option<polar_cas::ContentRef> },
    Saved { entry: TreeEntry },
    ActiveTree { tree:uuid::Uuid, sequence:u64 },
    SavedResults { results: Vec<SavedResultEntry>, more: bool },
    Trees { entries: Vec<TreeEntry>, #[serde(default, skip_serializing_if = "Vec::is_empty")] active: Vec<ActiveTreeEntry>, more: bool },
    Answer {
        answer: String,
        search_id: String,
        view_id: String,
        filters: Vec<ColumbusFilter>,
        #[serde(default)]
        display: Box<ReviewDisplay>,
        narrowed: bool,
        batch: usize,
        reviewed: usize,
        total: usize,
        hits: Vec<SessionHit>,
    },
    ResultPage {ticket:uuid::Uuid,size:usize,digest:String},
    Chunk {
        digest: String,
        content: String,
        offset: usize,
        next: Option<usize>,
    },
    Page {
        total: usize,
        hits: Vec<SessionHit>,
    },
    Error {
        code: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumbusResponse {
    pub protocol_version: u32,
    pub api: ColumbusApi,
    pub request_id: String,
    pub result: ColumbusResult,
}

impl ColumbusResponse {
    pub fn validate(&self) -> Result<(), ProtocolValidationError> {
        validate_stable_identifier(&self.request_id, "Columbus request")?;
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolValidationError::InvalidIdentifier(
                "Columbus version",
            ));
        }
        let valid = match &self.result {
            ColumbusResult::Page { total, hits } => hits.len() <= 100 && hits.len() <= *total,
            ColumbusResult::Answer { total, batch, reviewed, hits, .. } =>
                hits.len() <= *reviewed && batch <= reviewed && reviewed <= total,
            _ => true,
        };
        if !valid { return Err(ProtocolValidationError::InvalidIdentifier("Columbus results")); }
        Ok(())
    }
}


