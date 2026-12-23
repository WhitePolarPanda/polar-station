//! Read-only paginated projection of the original Codex conversation.
use super::codex_control::{CodexControlService, ControlResult};
use super::codex_endpoint::RpcFailure;
use polar_local_access_contract::ProtocolError;
use polar_station_protocol::CodexBindingV1;
use polar_station_session::{
    ConversationCursor, ConversationPage, ConversationPart, ConversationRole,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ITEM_LIMIT: usize = polar_station_codex_inputs::ITEMS_PER_PAGE;
const PAGE_BYTES: usize = 8 * 1024;

/// One immutable upstream response for continuing a split mobile page on this endpoint.
pub(super) struct ReadingPage {
    revision: String,
    thread: String,
    turn: Option<String>,
    cursor: ConversationCursor,
    response: std::sync::Arc<Value>,
}

pub(super) const MIGRATION_NOTICE: &str =
    "This conversation uses legacy Codex history. Migrate this session on the Codex host with codex migrate-rollouts.";

impl CodexControlService {
    pub const HISTORY_MIGRATION_REQUIRED: &'static str = "codex_history_migration_required";

    pub fn conversation_read_error(code: &str) -> ProtocolError {
        if code == Self::HISTORY_MIGRATION_REQUIRED {
            ProtocolError::new(code, MIGRATION_NOTICE, false)
        } else {
            ProtocolError::new(code, "Could not read the original Codex conversation", true)
        }
    }

    pub fn conversation_revision(binding: &CodexBindingV1) -> ControlResult<String> {
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(binding).map_err(|_| "invalid_binding")?)))
    }

    pub async fn read_conversation(
        &self,
        binding: &CodexBindingV1,
        before: Option<ConversationCursor>,
    ) -> ControlResult<ConversationPage> {
        if binding.owner_host_id != self.owner {
            return Err("owner_mismatch");
        }
        let revision = Self::conversation_revision(binding)?;
        self.read_conversation_page(&binding.endpoint_id, &binding.thread_id, revision, before).await
    }

    pub async fn read_conversation_turn(
        &self,
        binding: &CodexBindingV1,
        turn: &str,
        before: Option<ConversationCursor>,
    ) -> ControlResult<ConversationPage> {
        if binding.owner_host_id != self.owner || turn.is_empty() || turn.len() > 256 {
            return Err("conversation_unavailable");
        }
        let binding_revision = Self::conversation_revision(binding)?;
        self.read_thread_turn_page(&binding.endpoint_id, &binding.thread_id, &binding_revision, turn, before).await
    }

    pub fn conversation_turn_revision(revision: &str, turn: &str) -> ControlResult<String> {
        Ok(format!("{:x}", Sha256::digest(
            serde_json::to_vec(&(revision, turn)).map_err(|_| "invalid_binding")?,
        )))
    }

    pub(super) async fn read_thread_turn_page(
        &self, endpoint: &str, thread: &str, revision: &str, turn: &str, before: Option<ConversationCursor>,
    ) -> ControlResult<ConversationPage> {
        let revision = Self::conversation_turn_revision(revision, turn)?;
        self.read_conversation_scope(endpoint, thread, Some(turn), revision, before).await
    }

    pub(super) async fn read_conversation_page(
        &self, endpoint: &str, thread: &str, revision: String, before: Option<ConversationCursor>,
    ) -> ControlResult<ConversationPage> {
        self.read_conversation_scope(endpoint, thread, None, revision, before).await
    }

    async fn read_conversation_scope(
        &self, endpoint: &str, thread: &str, turn: Option<&str>, revision: String, before: Option<ConversationCursor>,
    ) -> ControlResult<ConversationPage> {
        let mut cursor = before.unwrap_or_else(|| ConversationCursor {
            revision: revision.clone(),
            provider_cursor: None,
            item_index: 0,
            bytes_read: 0,
            anchor_item: None,
        });
        if cursor.revision != revision
            || usize::from(cursor.item_index) >= ITEM_LIMIT
            || cursor
                .provider_cursor
                .as_ref()
                .is_some_and(|value| value.is_empty() || value.len() > 1024)
        {
            return Err("cursor_expired");
        }
        let client = self.endpoint(endpoint).await?;
        for _ in 0..3 {
            let saved = client.reading_page.lock().unwrap().take_if(|p| p.revision == revision && p.thread == thread && p.turn.as_deref() == turn && p.cursor == cursor)
                .map(|p| p.response);
            let response = match saved {
                Some(response) => response,
                None => match list_scoped_items(&client, thread, turn, cursor.provider_cursor.as_deref()).await {
                    Ok(response) => std::sync::Arc::new(response),
                    Err(RpcFailure::MethodNotFound) => {
                        // Unsupported paging alone does not establish legacy storage.
                        // Confirm the original on this endpoint without reading its history.
                        let metadata = client.thread_metadata(thread).await.map_err(RpcFailure::code)?;
                        let original = &metadata["thread"];
                        if original["id"].as_str() == Some(thread) && original["historyMode"] == "legacy" {
                            return Err(Self::HISTORY_MIGRATION_REQUIRED);
                        }
                        return Err(RpcFailure::MethodNotFound.code());
                    }
                    Err(error) => return Err(error.code()),
                },
            };
            if let Some(turn) = turn {
                if !response["data"].as_array().is_some_and(|entries| {
                    entries.iter().all(|entry| entry["turnId"].as_str() == Some(turn))
                }) {
                    return Err("conversation_unavailable");
                }
            }
            let provider = cursor.provider_cursor.clone();
            let page = project(&response, cursor)?;
            if let Some(next) = &page.next {
                if next.provider_cursor == provider && (next.item_index != 0 || next.bytes_read != 0) {
                    *client.reading_page.lock().unwrap() = Some(ReadingPage {
                        revision: revision.clone(), thread: thread.into(), turn: turn.map(str::to_owned),
                        cursor: next.clone(), response,
                    });
                }
            }
            cursor = match &page.next {
                Some(next) if page.parts.is_empty() => next.clone(),
                _ => return Ok(page),
            };
        }
        Ok(ConversationPage {
            revision,
            parts: Vec::new(),
            next: Some(cursor),
            fingerprint: None,
            unchanged: false,
        })
    }
}

pub(super) async fn list_items(client: &super::codex_endpoint::CodexEndpoint, thread: &str, cursor: Option<&str>) -> ControlResult<Value> {
    list_scoped_items(client, thread, None, cursor).await.map_err(RpcFailure::code)
}

async fn list_scoped_items(
    client: &super::codex_endpoint::CodexEndpoint,
    thread: &str,
    turn: Option<&str>,
    cursor: Option<&str>,
) -> Result<Value, RpcFailure> {
    let mut params = json!({
        "threadId":thread, "cursor":cursor, "limit":ITEM_LIMIT, "sortDirection":"desc",
    });
    if let Some(turn) = turn {
        params["turnId"] = json!(turn);
    }
    client.request("thread/items/list", params).await
}

pub(super) fn message(entry: &Value) -> Option<(String, ConversationRole, String)> {
    let item = &entry["item"];
    let id = polar_station_session::discovery::codex_message_key(
        entry["turnId"].as_str()?, item["id"].as_str()?,
    );
    let (role, text) = match item["type"].as_str()? {
        "userMessage" => (
            ConversationRole::User,
            polar_station_codex_inputs::user_text(item)?,
        ),
        "agentMessage" if item["phase"].is_null() || item["phase"] == "final_answer" => (
            ConversationRole::Assistant,
            item["text"].as_str()?.to_owned(),
        ),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some((id, role, text))
}

fn project(response: &Value, mut cursor: ConversationCursor) -> ControlResult<ConversationPage> {
    let entries = response["data"]
        .as_array()
        .filter(|entries| entries.len() <= ITEM_LIMIT)
        .ok_or("invalid_codex_response")?;
    let start = usize::from(cursor.item_index);
    if start > entries.len() || (start == entries.len() && cursor.bytes_read > 0) {
        return Err("cursor_expired");
    }

    let mut parts = Vec::new();
    let mut remaining = PAGE_BYTES;
    for (index, entry) in entries.iter().enumerate().skip(start) {
        let bytes_read = if index == start {
            cursor.bytes_read as usize
        } else {
            0
        };
        let Some((id, role, text)) = message(entry) else {
            if index == start && (bytes_read > 0 || cursor.anchor_item.is_some()) {
                return Err("cursor_expired");
            }
            continue;
        };
        if index == start
            && cursor
                .anchor_item
                .as_ref()
                .is_some_and(|expected| expected != &id)
        {
            return Err("cursor_expired");
        }
        let end = text
            .len()
            .checked_sub(bytes_read)
            .filter(|&end| end > 0 && text.is_char_boundary(end))
            .ok_or("cursor_expired")?;
        let mut offset = end.saturating_sub(remaining);
        while !text.is_char_boundary(offset) {
            offset += 1;
        }
        if offset > 0 && offset < end {
            offset = polar_station_resources::file_page_start(&text[..end], offset, PAGE_BYTES);
        }
        if offset > 0 {
            cursor.anchor_item = Some(id.clone());
        }
        if offset < end {
            parts.push(ConversationPart {
                id,
                role,
                client_id: entry["item"]["clientId"].as_str().map(str::to_owned),
                turn_id: entry["turnId"].as_str().map(str::to_owned),
                time_ms: ["startedAtMs", "completedAtMs"].iter().find_map(|key|
                    entry["item"][*key].as_i64().or_else(|| entry[*key].as_i64()).filter(|t| *t > 0)),
                offset: u32::try_from(offset).map_err(|_| "invalid_codex_response")?,
                text: text[offset..end].to_owned(),
            });
            remaining -= end - offset;
        }
        if offset > 0 {
            cursor.item_index = index as u8;
            cursor.bytes_read =
                u32::try_from(text.len() - offset).map_err(|_| "invalid_codex_response")?;
            return Ok(ConversationPage {
                revision: cursor.revision.clone(),
                parts,
                next: Some(cursor),
                fingerprint: None,
                unchanged: false,
            });
        }
    }
    let revision = cursor.revision;
    let next = match response["nextCursor"].as_str() {
        None => None,
        Some(next)
            if !next.is_empty()
                && next.len() <= 1024
                && Some(next) != cursor.provider_cursor.as_deref() =>
        {
            Some(ConversationCursor {
                revision: revision.clone(),
                provider_cursor: Some(next.into()),
                item_index: 0,
                bytes_read: 0,
                anchor_item: None,
            })
        }
        Some(_) => return Err("invalid_codex_response"),
    };
    Ok(ConversationPage {
        revision,
        parts,
        next,
        fingerprint: None,
        unchanged: false,
    })
}


