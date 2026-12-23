//! A visible reader owns its continuation. Sibling readers share the transport
//! and cache, but advancing one never consumes another reader's position.
mod feeds;
use super::runtime::{shared_read, Call, Client, Operation, ReadFlights};
use anyhow::{ensure, Result};
use polar_station_protocol::mobile_wire::{MobileDesktopTabPageV1, MobileDesktopTabV1};
use polar_station_protocol::{
    MobileCatalogChangeV1, MobileCatalogPageV1, MobileSessionLocatorV1, MobileStationSessionV1,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use tokio::sync::Mutex as AsyncMutex;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReaderSource {
    host: String,
    operation: Operation,
    #[serde(default = "empty_params")]
    params: Value,
}

fn empty_params() -> Value {
    json!({})
}

#[derive(Deserialize)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub enum ReaderIntent {
    #[serde(rename = "reader.open")]
    Open,
    #[serde(rename = "reader.cached")]
    Cached,
    #[serde(rename = "reader.refresh")]
    Refresh,
    #[serde(rename = "reader.advance")]
    Advance,
    #[serde(rename = "reader.opening")]
    Opening,
    #[serde(rename = "reader.opening_cached")]
    OpeningCached,
    #[serde(rename = "reader.terminal_window")]
    TerminalWindow {
        rows: usize,
        cached: bool,
    },
    #[serde(rename = "reader.viewport")]
    Viewport {
        screens: usize,
        anchor: Option<String>,
        remaining_screens: Option<usize>,
        conversation: Option<ConversationWindow>,
    },
    #[serde(rename = "reader.pause")]
    Pause,
}

const CONVERSATION_WINDOW_BYTES: usize = 512 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationWindow {
    revision: String,
    continuation: Option<String>,
    fetch_missing: bool,
    byte_limit: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ConversationBoundary {
    More,
    Gap,
    End,
    Changed,
}

#[derive(Serialize)]
struct ConversationWindowPage {
    page: Value,
    continuation: Option<String>,
}

#[derive(Serialize)]
struct ConversationWindowReply {
    pages: Vec<ConversationWindowPage>,
    boundary: ConversationBoundary,
}

#[derive(Default)]
struct Position {
    next: Option<Value>,
    conversation_head: Option<Value>,
    revision: Value,
    advanced: bool,
    opening_pages: usize,
    terminal_started: bool,
    sync: Option<String>,
    rows: Vec<MobileStationSessionV1>,
    tabs: Vec<MobileDesktopTabV1>,
    notice_ids: Vec<String>,
}

impl Position {
    fn project_tabs(&mut self, page: MobileDesktopTabPageV1, append: bool) -> Value {
        if !append {
            self.tabs.clear();
            self.rows.clear();
        }
        self.tabs.extend(page.tabs);
        let mut by_locator: std::collections::HashMap<_, _> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| (row.locator.clone(), index))
            .collect();
        for row in page.rows {
            let index = *by_locator
                .entry(row.locator.clone())
                .or_insert(self.rows.len());
            if index < self.rows.len() {
                self.rows[index] = row;
            } else {
                self.rows.push(row);
            }
        }
        json!({"workspace_title":page.workspace_title,"tabs":self.tabs,"rows":self.rows})
    }

    fn project_sessions(&mut self, page: MobileCatalogPageV1, append: bool) -> Result<Value> {
        if !append {
            self.rows.clear();
        }
        let mut order: Vec<_> = self.rows.iter().map(|row| row.locator.clone()).collect();
        let mut rows: std::collections::HashMap<_, _> = self
            .rows
            .drain(..)
            .map(|row| (row.locator.clone(), row))
            .collect();
        for change in page.changes {
            match change {
                MobileCatalogChangeV1::Upsert { session, replaces } => {
                    if let Some(removed) = replaces {
                        rows.remove(&removed);
                    }
                    if !rows.contains_key(&session.locator) {
                        order.push(session.locator.clone());
                    }
                    rows.insert(session.locator.clone(), *session);
                }
                MobileCatalogChangeV1::Remove { locator } => {
                    rows.remove(&locator);
                }
            }
        }
        self.rows = order
            .into_iter()
            .filter_map(|key| rows.remove(&key))
            .collect();
        self.sync = page.sync_cursor;
        Ok(serde_json::to_value(&self.rows)?)
    }
}

pub struct Reader {
    client: Arc<Client>,
    source: ReaderSource,
    serial: AsyncMutex<()>,
    conversation_fetch: AsyncMutex<()>,
    refresh: ReadFlights<()>,
    position: Mutex<Position>,
    window: AtomicU64,
    closed: AtomicBool,
    feed_token: Mutex<Option<usize>>,
}

impl Reader {
    pub fn new(client: Arc<Client>, source: ReaderSource) -> Result<Arc<Self>> {
        ensure!(source.params.is_object(), "Invalid reader parameters");
        ensure!(source.operation.paged(), "Invalid reader operation");
        client.check_reader(&source.host, source.operation)?;
        if matches!(source.operation, Operation::Inbox | Operation::Sessions | Operation::DesktopTabs) {
            if let (Some(offer),Some(cache)) = (client.pairing_offer, client.reader_cache()) {
                cache.lock().expect("Station cache").bind_feeds(&source.host, &offer.to_string(), None)?;
            }
        }
        if matches!(
            source.operation,
            Operation::Conversation | Operation::History
        ) {
            let locator: MobileSessionLocatorV1 =
                serde_json::from_value(source.params["locator"].clone())?;
            locator.validate()?;
            ensure!(locator.host_node_id == source.host, "Session Host mismatch");
        }
        if matches!(source.operation, Operation::Notice | Operation::NoticeConversation) {
            ensure!(source.params["id"].is_string(), "Missing notification id");
        }
        if source.operation == Operation::NoticeConversation {
            source.operation.conversation_scope(&source.host, &source.params)?;
        }
        if let Some((id, _)) = source.operation.notice_key(&source.params) {
            ensure!(
                id.split_once('/').is_some_and(|(h, _)| h == source.host),
                "Notification Host mismatch"
            );
        }
        Ok(Arc::new(Self {
            client,
            source,
            serial: AsyncMutex::new(()),
            conversation_fetch: AsyncMutex::new(()),
            refresh: Mutex::default(),
            position: Mutex::default(),
            window: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            feed_token: Mutex::default(),
        }))
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Some(token) = self.feed_token.lock().expect("Station feed token").take() {
            self.client.cancel_feed(token);
        }
        self.window.fetch_add(1, Ordering::AcqRel);
    }

    fn alive(&self) -> Result<()> {
        ensure!(
            !self.closed.load(Ordering::Acquire) && !self.client.is_closed(),
            "Station reader closed"
        );
        Ok(())
    }

    fn catalog(&self) -> bool {
        self.source.operation == Operation::Sessions
            && self.source.params.as_object().is_some_and(|p| p.is_empty())
    }

    fn cached(&self, params: &Value) -> Result<Option<Value>> {
        let Some(cache) = self.client.reader_cache() else {
            return Ok(None);
        };
        let cache = cache.lock().expect("Station cache lock");
        let op = self.source.operation;
        let host = &self.source.host;
        if self.catalog() {
            return if params.get("page").is_none() {
                Ok(Some(serde_json::to_value(cache.catalog(host)?)?))
            } else {
                Ok(None)
            };
        }
        if op == Operation::Inbox && params.as_object().is_some_and(|p| p.is_empty()) {
            return Ok(Some(cache.cached_inbox(host)?));
        }
        if op.notice_key(params).is_some() {
            return op.cached_notice(&cache, host, params);
        }
        if let Some(key) = op.browse_key(params) {
            return cache.browse_page(host, &key);
        }
        if matches!(op, Operation::Conversation | Operation::NoticeConversation) {
            return cache.read_conversation_scope(host, &op.conversation_scope(host, params)?, params.get("before"), params["turn_id"].as_str());
        }
        if op != Operation::History { return Ok(None); }
        let locator: MobileSessionLocatorV1 = serde_json::from_value(params["locator"].clone())?;
        match op {
            Operation::History if params["frame"].is_null() => {
                let page = cache.terminal.history(&locator, params["before"]["page"].as_u64().unwrap_or(0).try_into()?)?;
                Ok(page.filter(|page| params["history_previous"].is_null() || page["history_previous"] == params["history_previous"]))
            }
            _ => Ok(None),
        }
    }

    async fn read(&self, params: &Value, cached_only: bool, fresh: bool) -> Result<Value> {
        self.alive()?;
        let immutable = self.source.operation == Operation::Notice;
        let mut offline_head = None;
        if cached_only || !fresh || immutable {
            if let Some(page) = self.cached(params)? {
                let stale_group = self.source.operation == Operation::Inbox && params["history"].is_string()
                    && params["before"].is_null() && page["items"].as_array().is_some_and(|rows|
                        !rows.iter().any(|row| row["id"] == params["history"]));
                if cached_only || !stale_group { return Ok(page); }
                offline_head = Some(page);
            }
            if cached_only {
                return Ok(Value::Null);
            }
        }
        let call = if self.source.operation == Operation::History && params["frame"].is_string() {
            Call::FrozenHistory {
                locator: serde_json::from_value(params["locator"].clone())?,
                frame: params["frame"].as_str().unwrap_or_default().to_owned(),
            }
        } else if self.catalog() {
            Call::SyncCatalog {
                page: params["page"].as_str().map(str::to_owned),
            }
        } else {
            Call::Host {
                operation: self.source.operation,
                params: params.clone(),
            }
        };
        match self.client.call(call).await {
            Err(error) if offline_head.is_some() && !matches!(error.to_string().split(':').next(),
                Some("permission_denied" | "grant_revoked" | "notice_unavailable")) => Ok(offline_head.unwrap()),
            reply => reply,
        }
    }

    fn display_page(&self, params: &Value, mut page: Value) -> Value {
        if self.source.operation == Operation::History && page.is_object() {
            page["number"] = json!(params["before"]["page"].as_u64().unwrap_or(0));
        }
        page
    }

    fn following(&self, params: &Value, page: &Value) -> Option<Value> {
        let (input, cursor) = match self.source.operation {
            Operation::Sessions if self.catalog() => ("page", &page["next"]),
            Operation::Sessions => ("page_cursor", &page["page"]["next_page_cursor"]),
            Operation::DesktopTabs => ("cursor", &page["next"]),
            Operation::Inbox | Operation::Conversation | Operation::NoticeConversation => ("before", &page["next"]),
            Operation::Notice => ("cursor", &page["reply"]["next"]),
            Operation::History => ("before", &page["before"]),
            _ => return None,
        };
        if cursor.is_null() || params[input] == *cursor {
            return None;
        }
        let mut params = self.source.params.clone();
        params[input] = cursor.clone();
        if matches!(self.source.operation, Operation::Conversation | Operation::NoticeConversation) {
            params.as_object_mut()?.remove("watch");
        }
        if self.source.operation == Operation::History {
            params.as_object_mut()?.remove("frame");
            params.as_object_mut()?.remove("fresh_window");
            if let Some(scope) = page["scope"].as_str() { params["cache_scope"] = json!(scope); }
            if page.get("history_previous").is_some() { params["history_previous"] = page["digest"].clone(); }
            if params["resume"].is_null() && page["resume"].is_string() {
                params["resume"] = page["resume"].clone();
            }
        }
        Some(params)
    }

    pub async fn call(self: &Arc<Self>, intent: ReaderIntent) -> Result<Value> {
        if matches!(intent, ReaderIntent::Refresh) {
            let reader = self.clone();
            return shared_read(
                &self.refresh,
                (),
                async move { reader.execute(intent).await },
            )
            .await;
        }
        self.execute(intent).await
    }

    async fn execute(&self, intent: ReaderIntent) -> Result<Value> {
        self.alive()?;
        match intent {
            ReaderIntent::Pause => {
                self.window.fetch_add(1, Ordering::AcqRel);
                return Ok(Value::Null);
            }
            ReaderIntent::TerminalWindow { rows, cached } => {
                return self.terminal_window(rows, cached).await;
            }
            ReaderIntent::Viewport { screens, anchor, remaining_screens, conversation } => {
                if let Some(request) = conversation {
                    return self.conversation_window(request).await;
                }
                let notice_history = self.source.operation == Operation::Inbox && self.source.params["history"].is_string();
                if let Some(remaining) = remaining_screens.filter(|_| notice_history) {
                    if remaining < screens.clamp(2, 6) {
                        return self.read_page(ReaderIntent::Advance).await;
                    }
                    let has_more = self.position.lock().expect("Station reader position").next.is_some();
                    return Ok(json!({"page":null,"has_more":has_more}));
                }
                let generation = self.window.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
                if notice_history {
                    let ids = {
                        let position = self.position.lock().expect("Station reader position");
                        let start = position.notice_ids.iter().position(|id| Some(id) == anchor.as_ref());
                        start.map(|offset| position.notice_ids.iter().skip(offset).take(screens.min(6))
                            .cloned().collect::<Vec<_>>()).unwrap_or_default()
                    };
                    for id in ids {
                        self.alive()?;
                        if self.window.load(Ordering::Acquire) != generation { break; }
                        let params = json!({"id":id});
                        let cached = match self.client.reader_cache() {
                            Some(cache) => Operation::Notice.cached_notice(&cache.lock().expect("Station cache lock"), &self.source.host, &params)?.is_some(),
                            None => false,
                        };
                        if !cached {
                            self.client.call(Call::Host { operation: Operation::Notice, params }).await?;
                        }
                    }
                    return Ok(Value::Null);
                }
                let mut next = self
                    .position
                    .lock()
                    .expect("Station reader position")
                    .next
                    .clone();
                for _ in 0..screens.min(6) {
                    self.alive()?;
                    if self.window.load(Ordering::Acquire) != generation {
                        break;
                    }
                    let Some(params) = next.take() else {
                        break;
                    };
                    let page = self.read(&params, false, false).await?;
                    next = self.following(&params, &page);
                }
                return Ok(Value::Null);
            }
            _ => {}
        }
        self.read_page(intent).await
    }

    async fn terminal_window(&self, rows: usize, cached: bool) -> Result<Value> {
        use polar_station_protocol::mobile_terminal_wire::MAX_HISTORY_BATCH_PAGES;
        ensure!(self.source.operation == Operation::History && self.source.params["frame"].is_null(),
            "Live window requires a terminal history reader");
        let _serial = self.serial.lock().await;
        let generation = self.window.load(Ordering::Acquire);
        let (mut next, mut started) = {
            let position = self.position.lock().expect("Station reader position");
            (if position.terminal_started { position.next.clone() } else { Some(self.source.params.clone()) }, position.terminal_started)
        };
        let goal = rows.clamp(1, 24 * 300);
        let mut pages = Vec::new();
        let mut lines = 0;
        let mut bytes = 0;
        while let Some(params) = next.as_ref() {
            self.alive()?;
            ensure!(self.window.load(Ordering::Acquire) == generation, "Station reader closed");
            let mut fetched = false;
            let local = if params["fresh_window"] == true { None } else { self.cached(params)? };
            let replies = if let Some(page) = local {
                vec![page]
            } else if cached || !pages.is_empty() {
                break;
            } else {
                fetched = true;
                let mut request = params.clone();
                request["batch"] = json!(goal.div_ceil(100).min(usize::from(MAX_HISTORY_BATCH_PAGES)));
                let reply = self.read(&request, false, true).await?;
                serde_json::from_value::<Vec<Value>>(reply["pages"].clone())?
            };
            ensure!(!replies.is_empty(), "Missing Station terminal history");
            for reply in replies {
                let params = next.as_ref().ok_or_else(|| anyhow::anyhow!("Unexpected Station terminal continuation"))?;
                let following = self.following(params, &reply);
                if let Some(text) = reply["text"].as_str() {
                    lines += text.lines().count();
                    bytes += text.len();
                }
                pages.push(self.display_page(params, reply));
                next = following;
            }
            started = true;
            if fetched || lines >= goal || bytes >= 192 * 1024 || pages.len() >= 24 { break; }
        }
        self.alive()?;
        ensure!(self.window.load(Ordering::Acquire) == generation, "Station reader closed");
        let mut position = self.position.lock().expect("Station reader position");
        position.next = next;
        position.terminal_started = started;
        Ok(json!({"page":pages, "has_more":position.next.is_some()}))
    }

    /// A local Conversation consumer owns its checkpoint. A canceled or trimmed batch
    /// may be reread without rewinding a sibling reader or losing the next cached page.
    async fn conversation_window(&self, request: ConversationWindow) -> Result<Value> {
        ensure!(matches!(self.source.operation, Operation::Conversation | Operation::NoticeConversation),
            "Conversation window requires a Conversation reader");
        let window = self.window.load(Ordering::Acquire);
        let mut next = {
            let mut position = self.position.lock().expect("Station reader position");
            if position.revision.as_str() != Some(request.revision.as_str()) {
                return Ok(json!(ConversationWindowReply { pages: Vec::new(), boundary: ConversationBoundary::Changed }));
            }
            position.advanced = true;
            position.conversation_head.clone()
        };
        if let Some(continuation) = request.continuation {
            let before: polar_station_session::ConversationCursor = serde_json::from_str(&continuation)?;
            ensure!(before.revision == request.revision, "cursor_expired: Conversation revision changed");
            let mut params = self.source.params.clone();
            params["before"] = serde_json::to_value(before)?;
            if let Some(object) = params.as_object_mut() { object.remove("watch"); }
            next = Some(params);
        }

        // Leave space for the envelope. Page sizes are measured after JSON escaping.
        let limit = request.byte_limit.unwrap_or(CONVERSATION_WINDOW_BYTES)
            .clamp(1024, CONVERSATION_WINDOW_BYTES.saturating_sub(128));
        let mut bytes = 0;
        let mut body_bytes = 0;
        let mut pages = Vec::new();
        let boundary = loop {
            self.alive()?;
            if self.window.load(Ordering::Acquire) != window || self.position.lock()
                .expect("Station reader position").revision.as_str() != Some(request.revision.as_str()) {
                return Ok(json!(ConversationWindowReply { pages: Vec::new(), boundary: ConversationBoundary::Changed }));
            }
            let Some(params) = next.as_ref() else { break ConversationBoundary::End };
            let cached = self.cached(params)?;
            let page = if let Some(page) = cached {
                page
            } else if request.fetch_missing && pages.is_empty() {
                // The head refresh holds a different lock. A cached caller never waits here.
                // Recheck SQLite after serialization to share the first successful gap fill.
                let _gap = self.conversation_fetch.lock().await;
                self.alive()?;
                if self.window.load(Ordering::Acquire) != window { break ConversationBoundary::Changed; }
                self.read(params, false, false).await?
            } else {
                break ConversationBoundary::Gap;
            };
            if page.is_null() { break ConversationBoundary::Gap; }
            if page["revision"].as_str() != Some(request.revision.as_str()) {
                break ConversationBoundary::Changed;
            }
            let following = self.following(params, &page);
            let page_body = page["parts"].as_array().into_iter().flatten()
                .filter_map(|part| part["text"].as_str()).map(str::len).sum::<usize>();
            let item = ConversationWindowPage {
                page,
                continuation: following.as_ref().map(|input| input["before"].to_string()),
            };
            let size = serde_json::to_vec(&item)?.len() + 1;
            ensure!(size < CONVERSATION_WINDOW_BYTES - 128, "Conversation page exceeds the local batch limit");
            // A small remaining budget may not fit a page. Deliver one complete page
            // on demand, so even a large JSON-escaped message makes forward progress.
            if !pages.is_empty() && (bytes + size > limit || body_bytes + page_body > 1024 * 1024) {
                break ConversationBoundary::More;
            }
            bytes += size;
            body_bytes += page_body;
            pages.push(item);
            next = following;
            if pages.len() % 8 == 0 { tokio::task::yield_now().await; }
        };
        self.alive()?;
        if self.window.load(Ordering::Acquire) != window || self.position.lock()
            .expect("Station reader position").revision.as_str() != Some(request.revision.as_str()) {
            return Ok(json!(ConversationWindowReply { pages: Vec::new(), boundary: ConversationBoundary::Changed }));
        }
        Ok(json!(ConversationWindowReply { pages, boundary }))
    }

    async fn read_page(&self, intent: ReaderIntent) -> Result<Value> {
        let requested = if matches!(intent, ReaderIntent::Advance) {
            Some(
                self.position
                    .lock()
                    .expect("Station reader position")
                    .next
                    .clone(),
            )
        } else {
            None
        };
        let _serial = self.serial.lock().await;
        self.alive()?;
        if self.source.operation == Operation::DesktopTabs
            && matches!(intent, ReaderIntent::Cached | ReaderIntent::Refresh | ReaderIntent::Opening)
        {
            return self.read_tab_window(intent).await;
        }
        if self.source.operation == Operation::Sessions && !self.catalog()
            && matches!(intent, ReaderIntent::Cached)
        {
            return self.read_cached_catalog_window();
        }
        if matches!(intent, ReaderIntent::Opening | ReaderIntent::OpeningCached) {
            let (mut next, loaded) = {
                let position = self.position.lock().expect("Station reader position");
                (position.next.clone(), position.opening_pages)
            };
            let limit = if self.source.operation == Operation::History {
                1
            } else {
                2
            };
            let generation = self.window.load(Ordering::Acquire);
            let mut pages = Vec::new();
            for _ in loaded..limit {
                let Some(params) = next.as_ref() else { break };
                let page = self
                    .read(params, matches!(intent, ReaderIntent::OpeningCached), false)
                    .await?;
                self.alive()?;
                if page.is_null() {
                    break;
                }
                let following = self.following(params, &page);
                pages.push(self.display_page(params, page));
                next = following;
                if self.window.load(Ordering::Acquire) != generation {
                    break;
                }
            }
            let mut position = self.position.lock().expect("Station reader position");
            position.next = next;
            position.opening_pages += pages.len();
            position.advanced |= !pages.is_empty();
            return Ok(json!({"page":pages,"has_more":position.next.is_some()}));
        }
        let mut advancing = matches!(intent, ReaderIntent::Advance);
        let mut params = if advancing {
            let position = self.position.lock().expect("Station reader position");
            if requested.as_ref() != Some(&position.next) {
                return Ok(json!({"page": null, "has_more":position.next.is_some()}));
            }
            let Some(next) = position.next.clone() else {
                if matches!(self.source.operation, Operation::Notice | Operation::Inbox) {
                    return Ok(json!({"page":null,"has_more":false}));
                }
                anyhow::bail!("End of Station history");
            };
            next
        } else {
            self.source.params.clone()
        };
        let scoped = self.source.operation == Operation::Sessions && !self.catalog();
        if scoped && matches!(intent, ReaderIntent::Refresh) {
            if let Some(since) = self
                .position
                .lock()
                .expect("Station reader position")
                .sync
                .clone()
            {
                params["since_cursor"] = json!(since);
            }
        }
        let result = self
            .read(
                &params,
                matches!(intent, ReaderIntent::Cached),
                matches!(intent, ReaderIntent::Refresh),
            )
            .await;
        let mut page = match result {
            // Inbox cursors include the Host's notice revision. Never reuse an
            // expired cursor or restart a notice's own history at the feed head.
            Err(error) if advancing && self.source.operation == Operation::Inbox
                && params.get("history").is_none()
                && error.to_string() == "invalid_request: Invalid notification cursor" =>
            {
                let expired = params["before"].clone();
                params = self.source.params.clone();
                let mut head = self.read(&params, false, true).await?;
                if head["next"] == expired {
                    return Err(error);
                }
                advancing = false;
                head["restarted"] = json!(true);
                head
            }
            other => other?,
        };
        if scoped && matches!(intent, ReaderIntent::Refresh)
            && !page["page"]["next_page_cursor"].is_null()
        {
            let previous_count = self.position.lock().expect("Station reader position").rows.len();
            let mut replacement: MobileCatalogPageV1 = serde_json::from_value(page["page"].clone())?;
            let mut seen = std::collections::BTreeSet::new();
            let delta = params["since_cursor"].is_string() && page["replace"] != true;
            while delta || replacement.changes.len() < previous_count {
                let Some(next) = replacement.next_page_cursor.take() else { break };
                self.alive()?;
                ensure!(seen.insert(next.clone()), "Invalid repeating Session catalog cursor");
                let mut query = self.source.params.clone();
                query["page_cursor"] = json!(next);
                let result = self.read(&query, false, true).await?;
                let next: MobileCatalogPageV1 = serde_json::from_value(result["page"].clone())?;
                replacement.changes.extend(next.changes);
                replacement.next_page_cursor = next.next_page_cursor;
                replacement.sync_cursor = next.sync_cursor;
            }
            page["page"] = serde_json::to_value(replacement)?;
        }
        self.alive()?;
        let mut position = self.position.lock().expect("Station reader position");
        if self.source.operation == Operation::DesktopTabs && !page["next"].is_null() {
            ensure!(
                page["next"]["offset"].as_u64()
                    > Some(params["cursor"]["offset"].as_u64().unwrap_or(0)),
                "cursor_expired: desktop tab offset"
            );
        }
        if self.source.operation == Operation::Inbox && params["history"].is_string() {
            if let Some(items) = page["items"].as_array() {
                if !advancing { position.notice_ids.clear(); }
                let host = self.source.host.as_str();
                position.notice_ids.extend(items.iter().filter_map(|row| row["id"].as_str())
                    .filter(|id| id.split_once('/').is_some_and(|(owner, _)| owner == host))
                    .map(str::to_owned));
            }
        }
        let preserve = !advancing
            && matches!(self.source.operation, Operation::Conversation | Operation::NoticeConversation)
            && position.advanced
            && position.revision == page["revision"]
            && !position.revision.is_null();
        if !advancing && matches!(self.source.operation, Operation::Conversation | Operation::NoticeConversation)
            && !page.is_null() && page["unchanged"] != true {
            position.conversation_head = self.following(&params, &page);
        }
        if !page.is_null() && !preserve && page["reply_unavailable"] != true {
            position.next = self.following(&params, &page);
            position.advanced = advancing;
            if !advancing {
                position.opening_pages = 0;
            }
            position.revision = page["revision"].clone();
        }
        let page = if scoped && !page.is_null() {
            let append =
                advancing || (params["since_cursor"].is_string() && page["replace"] != true);
            position.project_sessions(serde_json::from_value(page["page"].clone())?, append)?
        } else if self.source.operation == Operation::DesktopTabs && !page.is_null() {
            position.project_tabs(serde_json::from_value(page)?, advancing)
        } else {
            self.display_page(&params, page)
        };
        Ok(json!({"page":page,"has_more":position.next.is_some()}))
    }

    async fn read_tab_window(&self, intent: ReaderIntent) -> Result<Value> {
        let opening = matches!(intent, ReaderIntent::Opening);
        let cached = matches!(intent, ReaderIntent::Cached);
        let (mut next, mut projection, minimum) = {
            let position = self.position.lock().expect("Station reader position");
            (
                if opening { position.next.clone() } else { Some(self.source.params.clone()) },
                if opening { Position {
                    tabs: position.tabs.clone(),
                    rows: position.rows.clone(),
                    ..Position::default()
                } } else { Position::default() },
                if opening || cached { usize::MAX } else { position.tabs.len().max(1) },
            )
        };
        let window = self.window.load(Ordering::Acquire);
        let mut page = Value::Null;
        while let Some(params) = next.as_ref() {
            self.alive()?;
            ensure!(self.window.load(Ordering::Acquire) == window, "Station reader closed");
            let reply = self.read(params, cached, !cached).await?;
            if reply.is_null() {
                break;
            }
            let following = self.following(params, &reply);
            if let Some(following) = &following {
                ensure!(
                    following["cursor"]["offset"].as_u64() > Some(params["cursor"]["offset"].as_u64().unwrap_or(0)),
                    "cursor_expired: desktop tab offset"
                );
            }
            let append = !projection.tabs.is_empty();
            page = projection.project_tabs(serde_json::from_value(reply)?, append);
            next = following;
            if projection.tabs.len() >= minimum {
                break;
            }
        }
        self.alive()?;
        ensure!(self.window.load(Ordering::Acquire) == window, "Station reader closed");
        let mut position = self.position.lock().expect("Station reader position");
        if !page.is_null() {
            position.tabs = projection.tabs;
            position.rows = projection.rows;
            position.next = next;
        }
        Ok(json!({"page":page,"has_more":position.next.is_some()}))
    }

    fn read_cached_catalog_window(&self) -> Result<Value> {
        let mut next = Some(self.source.params.clone());
        let mut projection = Position::default();
        let mut page = Value::Null;
        while let Some(params) = next.as_ref() {
            self.alive()?;
            let Some(reply) = self.cached(params)? else { break };
            let following = self.following(params, &reply);
            ensure!(following.as_ref() != Some(params), "cursor_expired: Session catalog offset");
            let append = params["page_cursor"].is_string();
            page = projection.project_sessions(serde_json::from_value(reply["page"].clone())?, append)?;
            next = following;
        }
        let has_more = next.is_some();
        if !page.is_null() {
            projection.next = next;
            *self.position.lock().expect("Station reader position") = projection;
        }
        Ok(json!({"page":page,"has_more":has_more}))
    }
}


