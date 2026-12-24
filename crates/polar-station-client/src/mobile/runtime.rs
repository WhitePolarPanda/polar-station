//! Shared mobile client operations used by native Station bridges.
#[cfg(feature = "tunnel-io")]
pub mod managed;
mod recovery;
pub(super) mod feeds;
use super::cache::{CatalogQuery, MobileCache, SavedDraft};
use super::routes::{connect_routes, socket_addresses, ConnectedRoute};
use super::{MobileConnection, MobileProfile, PendingPairing, TerminalOutput};
use anyhow::{ensure, Context, Result};
use futures_util::future::{BoxFuture, FutureExt, WeakShared};
use polar_station_protocol::{
    mobile_pairing::MobileQrInvitation,
    mobile_wire::{
        MobileAddressV1, MobileInboxPageV1, MobileSessionOpenV1,
        MOBILE_ADDRESSES_METHOD, MOBILE_ADDRESS_LIMIT, MOBILE_CONVERSATION_METHOD,
        MOBILE_INBOX_METHOD, MOBILE_OPEN_METHOD, MOBILE_RECEIPT_METHOD, MOBILE_SEND_METHOD,
        MOBILE_SNAPSHOT_METHOD, MOBILE_TERMINAL_HISTORY_METHOD, MOBILE_TERMINAL_INPUT_METHOD,
    },
    MobileSessionLocatorV1,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, MutexGuard, Weak,
};
use tokio::sync::{watch, Mutex as AsyncMutex};
use zeroize::Zeroizing;

/// Number of adjacent screens to prepare for the current measured scroll and page latency.
pub fn read_ahead_screens(viewport: f64, speed_per_second: f64, latency_seconds: f64) -> u32 {
    screens_for_read_ahead(viewport, speed_per_second, latency_seconds, 2, 6)
}

pub fn terminal_read_ahead_screens(viewport: f64, speed_per_second: f64, latency_seconds: f64) -> u32 {
    screens_for_read_ahead(viewport, speed_per_second, latency_seconds, 8, 24)
}

fn screens_for_read_ahead(viewport: f64, speed_per_second: f64, latency_seconds: f64, minimum: u32, maximum: u32) -> u32 {
    if viewport <= 0.0 || ![viewport, speed_per_second, latency_seconds].into_iter().all(f64::is_finite) {
        return minimum;
    }
    (1.0 + (speed_per_second.abs() * latency_seconds.max(0.0) / viewport).ceil())
        .clamp(f64::from(minimum), f64::from(maximum)) as u32
}

/// Initial navigation hint until the Host confirms the current Session capabilities.
pub fn conversation_hint(kind: Option<&str>, notice_id: Option<&str>, has_turn: bool) -> bool {
    kind.map_or_else(
        || {
            has_turn
                || notice_id
                    .and_then(|id| id.split_once('/'))
                    .is_some_and(|(_, key)| key.starts_with("codex:"))
        },
        |kind| kind == "codex_plane",
    )
}

/// Convert native drag distance to one bounded terminal input using logical display units.
pub fn scroll_delta(distance: f64, line: f64, viewport: f64, page_keys: bool) -> (i32, f64) {
    if !distance.is_finite() || !line.is_finite() || !viewport.is_finite() || line <= 0.0 {
        return (0, 0.0);
    }
    let stride = if page_keys {
        (viewport * 0.85).max(line)
    } else {
        line
    };
    let limit = if page_keys { 1.0 } else { 6.0 };
    let steps = (distance / stride).trunc().clamp(-limit, limit) as i32;
    (steps, f64::from(steps) * stride)
}

/// Find a unique frozen screen in the bounded history plus the current visible screen.
fn align_frozen_history(history: &str, screen: &str, frozen: &str) -> Option<String> {
    let visible = |text: &str| text.trim_end_matches([' ', '\t', '\n', '\r']).len();
    let needle: Vec<_> = frozen[..visible(frozen)]
        .lines()
        .map(|s| s.trim_end_matches([' ', '\r']))
        .collect();
    if needle.is_empty() {
        return None;
    }
    let window: Vec<_> = history
        .lines()
        .chain(screen[..visible(screen)].lines())
        .collect();
    let mut positions = window
        .windows(needle.len())
        .enumerate()
        .filter(|(_, chunk)| {
            chunk
                .iter()
                .map(|s| s.trim_end_matches([' ', '\r']))
                .eq(needle.iter().copied())
        });
    let (index, _) = positions.next()?;
    positions
        .next()
        .is_none()
        .then(|| window[..index].join("\n"))
}

/// Each native handle owns a lease. The last release interrupts pending I/O.
pub struct Lease(pub Arc<Client>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Files,
    Browse,
    Detail,
}

#[derive(Deserialize)]
pub struct LeaseRequest {
    pub role: Role,
    pub host: String,
    pub offer: uuid::Uuid,
    pub generation: u64,
}

#[derive(Default)]
struct Slots {
    #[cfg(feature = "tunnel-rtc")]
    worker_session: Arc<Mutex<Weak<managed::PeerCell>>>,
    identity: Option<(String, uuid::Uuid)>,
    files: Option<(u64, Weak<Lease>)>,
    browse: Option<(u64, Weak<Lease>)>,
    detail: Option<(u64, Weak<Lease>)>,
}

impl Slots {
    fn release(slot: &mut Option<(u64, Weak<Lease>)>) {
        if let Some(lease) = slot.take().and_then(|(_, lease)| lease.upgrade()) {
            lease.0.close();
        }
    }
}

pub struct ConnectionPool {
    environment: recovery::Environment,
    cache: Option<Arc<Mutex<MobileCache>>>,
    #[cfg(feature = "tunnel-io")]
    managed: Option<managed::Binding>,
    slots: Arc<Mutex<Slots>>,
}

impl ConnectionPool {
    pub fn new(cache: Option<MobileCache>) -> Self {
        Self {
            cache: cache.map(|cache| Arc::new(Mutex::new(cache))),
            #[cfg(feature = "tunnel-io")]
            managed: None,
            slots: Arc::default(),
            environment: recovery::Environment::default(),
        }
    }

    pub fn local(&self) -> Arc<Lease> {
        let mut client = Client::new(self.cache.clone(), None, None);
        client.environment = self.environment.clone();
        Arc::new(Lease(Arc::new(client)))
    }

    pub fn acquire(&self, request: LeaseRequest) -> Arc<Lease> {
        self.acquire_configured(request, None)
    }

    pub fn acquire_configured(
        &self,
        request: LeaseRequest,
        route: Option<OpenRequest>,
    ) -> Arc<Lease> {
        let mut slots = self.slots.lock().expect("Station pool lock");
        let identity = (request.host, request.offer);
        if slots.identity.as_ref() != Some(&identity) {
            Slots::release(&mut slots.files);
            Slots::release(&mut slots.browse);
            Slots::release(&mut slots.detail);
            #[cfg(feature = "tunnel-io")]
            if let Some(binding) = &self.managed { binding.invalidate(); }
            #[cfg(feature = "tunnel-rtc")]
            { slots.worker_session = Default::default(); }
            slots.identity = Some(identity.clone());
        }
        #[cfg(feature = "tunnel-rtc")]
        let worker_session = slots.worker_session.clone();
        let slot = match request.role {
            Role::Files => &mut slots.files,
            Role::Browse => &mut slots.browse,
            Role::Detail => &mut slots.detail,
        };
        if slot.as_ref().is_some_and(|(generation, _)| *generation > request.generation) {
            let stale = self.local();
            stale.0.close();
            return stale;
        }
        if let Some(lease) = slot
            .as_ref()
            .filter(|(generation, _)| *generation == request.generation)
            .and_then(|(_, lease)| lease.upgrade())
            .filter(|lease| !lease.0.closed.load(Ordering::Acquire))
        {
            return lease;
        }
        Slots::release(slot);
        let mut client = Client::new(self.cache.clone(), Some(identity.clone()), Some(request.role));
        #[cfg(feature = "tunnel-io")]
        if let Some(binding) = self.managed.as_ref().filter(|b| b.matches(&identity)) {
            client.state.get_mut().managed = Some((binding.clone(), request.role));
        }
        client.environment = self.environment.clone();
        client.slots = Arc::downgrade(&self.slots);
        #[cfg(feature = "tunnel-rtc")]
        if self.managed.is_none() {
            if let (Some(cache),Some(route))=(&self.cache,&route) {
                if route.profile.host.host_node_id==identity.0 && route.profile.offer_id==identity.1 {
                    let binding = managed::Binding::for_worker(
                        cache.clone(),route.profile.clone(),worker_session,
                    );
                    client.state.get_mut().managed=Some((binding,request.role));
                }
            }
        }
        client.state.get_mut().configured = route;
        let lease = Arc::new(Lease(Arc::new(client)));
        *slot = Some((request.generation, Arc::downgrade(&lease)));
        lease
    }
}

impl Drop for ConnectionPool {
    fn drop(&mut self) {
        let mut slots = self.slots.lock().expect("Station pool lock");
        Slots::release(&mut slots.files);
        Slots::release(&mut slots.browse);
        Slots::release(&mut slots.detail);
    }
}

/// Cross-platform intents. Only this boundary translates a native request to the wire.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Operation {
    Sessions,
    DesktopTabs,
    Addresses,
    Inbox,
    Notice,
    NoticeTerminal,
    NoticeResume,
    NoticeConversation,
    NoticeSend,
    NoticeReceipt,
    OpenSession,
    Conversation,
    Snapshot,
    History,
    Receipt,
    SavedSnapshot,
    Send,
    KeyboardPack,
    QueryAnswer,
    Resize,
    Input,
}

impl Operation {
    pub(super) fn paged(self) -> bool {
        matches!(
            self,
            Self::Sessions
                | Self::DesktopTabs
                | Self::Inbox
                | Self::Notice
                | Self::NoticeConversation
                | Self::Conversation
                | Self::History
        )
    }

    fn decode_command<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let op = Self::deserialize(deserializer)?;
        if op.paged() {
            return Err(serde::de::Error::custom(
                "Paged queries require a Station reader",
            ));
        }
        Ok(op)
    }

    fn wire(self) -> &'static str {
        use polar_station_protocol::mobile_wire::*;
        match self {
            Self::Sessions => MOBILE_LIST_METHOD,
            Self::DesktopTabs => MOBILE_DESKTOP_TABS_METHOD,
            Self::Addresses => MOBILE_ADDRESSES_METHOD,
            Self::Inbox => MOBILE_INBOX_METHOD,
            Self::Notice => MOBILE_INBOX_DETAIL_METHOD,
            Self::NoticeTerminal => MOBILE_NOTICE_TERMINAL_METHOD,
            Self::NoticeResume => MOBILE_NOTICE_RESUME_METHOD,
            Self::NoticeConversation => MOBILE_NOTICE_CONVERSATION_METHOD,
            Self::NoticeSend => MOBILE_NOTICE_SEND_METHOD,
            Self::NoticeReceipt => MOBILE_NOTICE_RECEIPT_METHOD,
            Self::OpenSession => MOBILE_OPEN_METHOD,
            Self::Conversation => MOBILE_CONVERSATION_METHOD,
            Self::Snapshot => MOBILE_SNAPSHOT_METHOD,
            Self::SavedSnapshot => MOBILE_SAVED_SNAPSHOT_METHOD,
            Self::History => MOBILE_TERMINAL_HISTORY_METHOD,
            Self::Receipt => MOBILE_RECEIPT_METHOD,
            Self::Send => MOBILE_SEND_METHOD,
            Self::KeyboardPack => MOBILE_KEYBOARD_METHOD,
            Self::QueryAnswer => polar_station_protocol::mobile_wire::MOBILE_QUERY_ANSWER_METHOD,
            Self::Resize => MOBILE_TERMINAL_RESIZE_METHOD,
            Self::Input => MOBILE_TERMINAL_INPUT_METHOD,
        }
    }

    fn role(self) -> Role {
        match self {
            Self::Sessions | Self::DesktopTabs | Self::Addresses | Self::Inbox | Self::Notice | Self::NoticeTerminal | Self::NoticeResume | Self::NoticeSend | Self::NoticeReceipt => {
                Role::Browse
            }
            Self::OpenSession
            | Self::NoticeConversation
            | Self::Conversation
            | Self::Snapshot
            | Self::SavedSnapshot
            | Self::History
            | Self::Receipt
            | Self::Send
            | Self::KeyboardPack | Self::QueryAnswer
            | Self::Resize
            | Self::Input => Role::Detail,
        }
    }

    pub(super) fn conversation_scope(self, host: &str, params: &Value) -> Result<String> {
        if self == Self::NoticeConversation {
            let id = params["id"].as_str().context("Missing notification")?;
            let group = params["group"].as_str().unwrap_or(id);
            ensure!([id, group].iter().all(|key| key.split_once('/').is_some_and(|(h, _)| h == host)),
                "Conversation Host mismatch");
            return Ok(serde_json::to_string(group)?);
        }
        let locator: MobileSessionLocatorV1 = serde_json::from_value(params["locator"].clone())?;
        locator.validate()?;
        ensure!(locator.host_node_id == host, "Conversation Host mismatch");
        Ok(serde_json::to_string(&locator)?)
    }

    pub(super) fn notice_key(self, params: &Value) -> Option<(&str, Value)> {
        match self {
            Self::Inbox => Some((
                params["group"].as_str().or(params["history"].as_str())?,
                json!(["history", params["before"]]),
            )),
            Self::Notice => Some((params["id"].as_str()?, json!(["detail", params["cursor"]]))),
            _ => None,
        }
    }

    pub(super) fn cached_notice(self, cache: &MobileCache, host: &str, params: &Value) -> Result<Option<Value>> {
        let (group, key) = self.notice_key(params).context("Invalid notification scope")?;
        if let Some(page) = cache.notice_content(host, group, &key)? { return Ok(Some(page)); }
        // Previously a history page was stored under its opening notice. Its cursor
        // and Host still identify an exact cached page of that same notice's group.
        if let Some(anchor) = params["history"].as_str().filter(|id| *id != group) {
            return cache.notice_content(host, anchor, &key);
        }
        Ok(None)
    }

    pub(super) fn browse_key(self, params: &Value) -> Option<String> {
        match self {
            Self::DesktopTabs | Self::Sessions if params.get("since_cursor").is_none() => {}
            // Notification continuations are scope-bound and short lived.
            // Only the validated head in inbox_notice survives a disconnect.
            _ => return None,
        }
        Some(json!([self.wire(), params]).to_string())
    }

    fn retained_page(
        self,
        cache: &MobileCache,
        host: &str,
        params: &Value,
    ) -> Result<Option<Value>> {
        // The group head carries a live Session destination. Reader::read already
        // serves ordinary opens from disk; an explicit refresh must reach the Host.
        if ((self == Self::Inbox && params["history"].is_string()) || self == Self::NoticeConversation) && params["before"].is_null() {
            return Ok(None);
        }
        if self.notice_key(params).is_some() {
            return self.cached_notice(cache, host, params);
        }
        if matches!(self, Self::Conversation | Self::NoticeConversation) && !params["before"].is_null() {
            return cache.read_conversation_scope(host, &self.conversation_scope(host, params)?, params.get("before"), params["turn_id"].as_str());
        }
        Ok(None)
    }

    fn repeatable(self) -> bool {
        match self {
            Self::SavedSnapshot | Self::Send | Self::KeyboardPack | Self::QueryAnswer | Self::Resize | Self::Input | Self::NoticeResume | Self::NoticeSend => false,
            Self::Sessions
            | Self::DesktopTabs
            | Self::Addresses
            | Self::Inbox
            | Self::Notice
            | Self::NoticeReceipt
            | Self::NoticeTerminal
            | Self::NoticeConversation
            | Self::OpenSession
            | Self::Conversation
            | Self::Snapshot
            | Self::History
            | Self::Receipt => true,
        }
    }
}

#[derive(Eq, PartialEq, Hash)]
enum FeedHead {
    Inbox,
    Sessions,
    CatalogPage(String),
    Connect(String, uuid::Uuid),
    Page(Operation, String),
    File(String, std::path::PathBuf),
}

pub(super) type HeadRead = BoxFuture<'static, Result<Arc<Value>, Arc<anyhow::Error>>>;
pub(super) type ReadFlights<K> = Mutex<HashMap<K, WeakShared<HeadRead>>>;

#[derive(Debug)]
struct SharedReadError(Arc<anyhow::Error>);

impl std::fmt::Display for SharedReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for SharedReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref().as_ref())
    }
}

pub(super) async fn shared_read<K: Eq + std::hash::Hash>(
    flights: &ReadFlights<K>,
    head: K,
    operation: impl std::future::Future<Output = Result<Value>> + Send + 'static,
) -> Result<Value> {
    let read = {
        let mut heads = flights.lock().expect("Station refresh lock");
        heads.retain(|_, weak| weak.upgrade().is_some_and(|read| read.peek().is_none()));
        if let Some(read) = heads.get(&head).and_then(WeakShared::upgrade) {
            read
        } else {
            let read = async move { operation.await.map(Arc::new).map_err(Arc::new) }
                .boxed()
                .shared();
            heads.insert(head, read.downgrade().expect("new read"));
            read
        }
    };
    read.await
        .map(Arc::unwrap_or_clone)
        .map_err(|e| Arc::try_unwrap(e).unwrap_or_else(|shared| SharedReadError(shared).into()))
}

type LiveOutput = Arc<Mutex<Option<Arc<TerminalOutput>>>>;

pub struct Client {
    slots: Weak<Mutex<Slots>>,
    file_events: watch::Sender<Value>,
    reader_storage: Option<Arc<Mutex<MobileCache>>>,
    pairing_host: Option<String>,
    pub(super) pairing_offer: Option<uuid::Uuid>,
    role: Option<Role>,
    heads: ReadFlights<FeedHead>,
    state: AsyncMutex<State>,
    live_output: LiveOutput,
    cancel: watch::Sender<u64>,
    discovered: watch::Sender<Vec<MobileAddressV1>>,
    interactive: watch::Sender<u64>,
    feed_waiter: watch::Sender<Option<usize>>,
    closed: Arc<AtomicBool>,
    reconnect: recovery::Reconnect,
    environment: recovery::Environment,
}

#[derive(Default)]
struct State {
    closed: Arc<AtomicBool>,
    progress: Option<super::files::Progress>,
    preview_pin: Option<std::fs::File>,
    connected_path: u64,
    history_binding: Option<(MobileSessionLocatorV1, uuid::Uuid)>,
    configured: Option<OpenRequest>,
    reopen: Option<OpenRequest>,
    used: bool,
    expected_pairing: Option<(String, uuid::Uuid)>,
    qr: Option<MobileQrInvitation>,
    pending: Option<PendingPairing>,
    connection: Option<MobileConnection>,
    live_output: LiveOutput,
    host_id: Option<String>,
    activated: Option<(uuid::Uuid, Value)>,
    #[cfg(feature = "tunnel-io")]
    managed: Option<(managed::Binding, Role)>,
    route_timings: std::collections::BTreeMap<String, super::routes::DialTimings>,
    storage: Option<Arc<Mutex<MobileCache>>>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(untagged)]
pub enum DraftIdentity {
    Session(MobileSessionLocatorV1),
    NoticeGroup(String),
}

#[derive(Deserialize)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub enum Call {
    #[serde(rename = "files.browse")]
    FileBrowser(polar_station_protocol::mobile_file_wire::MobileFileBrowserV1),
    #[serde(rename = "files.live")]
    LiveFile(Box<polar_station_protocol::mobile_file_wire::MobileLiveFileHitV1>),
    #[serde(rename = "files.reference")]
    FileReference(Box<polar_station_protocol::mobile_file_wire::MobileFileReferenceV1>),
    #[serde(rename = "files.attachments")]
    FileAttachments {
        request: Box<polar_station_protocol::mobile_file_wire::MobileAttachmentRequestV1>,
        group: Option<String>,
    },
    #[serde(rename = "files.history")]
    FileHistory(polar_station_protocol::mobile_file_wire::MobileFileHistoryV1),
    #[serde(rename = "files.offline")]
    FileOffline { cache_root: std::path::PathBuf, id: Option<String> },
    #[serde(rename = "files.clear_previews")]
    FileClearPreviews { cache_root: std::path::PathBuf },
    #[serde(rename = "files.progress")]
    FileProgress { token:String, after:Option<u64> },
    #[serde(rename = "files.upload")]
    FileUpload { resume: Option<String>, token: Option<String>, path: std::path::PathBuf, platform: polar_station_protocol::mobile_file_wire::MobileFilePlatformV1 },
    #[serde(rename = "files.open")]
    FileOpen { token: Option<String>, source: polar_station_protocol::mobile_file_wire::MobileFileSourceV1, cache_root: std::path::PathBuf },
    #[serde(rename = "pair.scan")]
    PairScan { invitation: String },
    #[serde(rename = "pair.open_qr")]
    PairOpenQr {
        address: String,
        device_name: String,
    },
    #[serde(rename = "pair.confirm")]
    PairConfirm,
    #[serde(rename = "connection.open")]
    Open(OpenRequest),
    #[serde(rename = "connection.retry_delay")]
    RetryDelay { reset: bool },
    #[serde(rename = "connection.discovered")]
    Discovered { address: MobileAddressV1 },
    #[serde(rename = "addresses.list")]
    Addresses { host: String },
    #[serde(rename = "addresses.known")]
    KnownAddresses { host: String },
    #[serde(rename = "addresses.edit")]
    EditAddress {
        host: String,
        previous: Option<MobileAddressV1>,
        address: MobileAddressV1,
    },
    #[serde(rename = "host.names")]
    HostNames,
    #[serde(rename = "host.alias.save")]
    SaveHostAlias { host: String, name: String },
    #[serde(rename = "connection.close")]
    Close,
    #[serde(rename = "connection.dispose")]
    Dispose,
    #[serde(rename = "station.request")]
    Host {
        #[serde(deserialize_with = "Operation::decode_command")]
        operation: Operation,
        params: Value,
    },
    #[serde(rename = "terminal.open")]
    TerminalOpen {
        locator: MobileSessionLocatorV1,
        size: polar_station_protocol::TerminalSizeV1,
        resume: Option<String>,
    },
    #[serde(rename = "conversation.next")]
    ConversationNext,
    #[serde(rename = "terminal.next")]
    TerminalNext,
    #[serde(rename = "terminal.close")]
    TerminalClose { subscription_id: u64 },
    #[serde(skip_deserializing)]
    FrozenHistory {
        locator: MobileSessionLocatorV1,
        frame: String,
    },
    #[serde(skip_deserializing)]
    SyncCatalog { page: Option<String> },
    #[serde(rename = "cache.catalog.project")]
    ProjectCatalog(CatalogQuery),
    #[serde(rename = "cache.host.clear")]
    ClearHost { host: String },
    #[serde(rename = "cache.history")]
    TerminalHistory {
        locator: MobileSessionLocatorV1,
        page: u32,
    },
    #[serde(rename = "cache.snapshot.read")]
    CachedSnapshot {
        host: String,
        read: polar_station_protocol::mobile_wire::MobileSavedSnapshotRead,
        #[serde(default)]
        confirmed: bool,
    },
    #[serde(rename = "cache.snapshot.store")]
    StoreSnapshot { host: String, snapshot: Value },
    #[serde(rename = "cache.snapshot.focus")]
    FocusSnapshot { host: String, capture_id: uuid::Uuid },
    #[serde(rename = "cache.screen")]
    Screen { locator: MobileSessionLocatorV1 },
    #[serde(rename = "input.load")]
    LoadDraft { locator: DraftIdentity },
    #[serde(rename = "input.save")]
    SaveDraft {
        locator: DraftIdentity,
        draft: SavedDraft,
    },
}

#[derive(Clone, Deserialize)]
pub struct OpenRequest {
    pub profile: Arc<MobileProfile>,
    pub address: Option<MobileAddressV1>,
    #[serde(default)]
    pub discovered: Vec<MobileAddressV1>,
}

impl Call {
    fn repeatable_read(&self) -> Option<Self> {
        match self {
            Self::TerminalOpen {
                locator,
                size,
                resume,
            } => Some(Self::TerminalOpen {
                locator: locator.clone(),
                size: *size,
                resume: resume.clone(),
            }),
            Self::FrozenHistory { locator, frame } => Some(Self::FrozenHistory {
                locator: locator.clone(),
                frame: frame.clone(),
            }),
            Self::SyncCatalog { page } => Some(Self::SyncCatalog { page: page.clone() }),
            Self::Host { operation, params } if operation.repeatable() => Some(Self::Host {
                operation: *operation,
                params: params.clone(),
            }),
            _ => None,
        }
    }
}

fn lost_transport(error: &anyhow::Error) -> bool {
    error.is::<tokio_tungstenite::tungstenite::Error>()
        || error.is::<tokio::time::error::Elapsed>()
        || matches!(
            error.to_string().as_str(),
            "Station disconnected"
                | "Station is disconnected"
                | "Station connection must reconnect"
                | "Station terminal transport closed"
                | "Station connection closed or sent an unexpected frame"
        )
}

pub fn reconnectable(error: &anyhow::Error) -> bool {
    let message = error.to_string();
    if matches!(message.split(':').next(), Some("grant_revoked" | "mobile_version_mismatch" | "access_denied")) {
        return false;
    }
    matches!(message.split(':').next(), Some("transport_lost" | "terminal_backpressure" | "terminal_generation_changed" | "terminal_offset_changed"))
        || error.chain().any(|cause| cause.downcast_ref::<super::routes::RouteFailures>()
            .is_some_and(super::routes::RouteFailures::reconnectable))
}

impl Client {
    fn new(
        storage: Option<Arc<Mutex<MobileCache>>>,
        expected_pairing: Option<(String, uuid::Uuid)>,
        role: Option<Role>,
    ) -> Self {
        let live_output = LiveOutput::default();
        let closed = Arc::new(AtomicBool::new(false));
        Self {
            slots: Weak::new(),
            file_events: watch::channel(Value::Null).0,
            reader_storage: storage.clone(),
            pairing_host: expected_pairing.as_ref().map(|(host, _)| host.clone()),
            pairing_offer: expected_pairing.as_ref().map(|(_, offer)| *offer),
            role,
            heads: Mutex::default(),
            state: AsyncMutex::new(State {
                closed: closed.clone(),
                storage,
                expected_pairing,
                live_output: live_output.clone(),
                ..State::default()
            }),
            live_output,
            cancel: watch::channel(0).0,
            discovered: watch::channel(Vec::new()).0,
            interactive: watch::channel(0).0,
            feed_waiter: watch::channel(None).0,
            closed,
            reconnect: recovery::Reconnect::new(role),
            environment: recovery::Environment::default(),
        }
    }

    pub(super) fn reader_cache(&self) -> Option<&Arc<Mutex<MobileCache>>> {
        self.reader_storage.as_ref()
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(super) fn check_reader(&self, host: &str, operation: Operation) -> Result<()> {
        ensure!(
            !self.is_closed() && self.pairing_host.as_deref().is_none_or(|h| h == host),
            "Invalid reader Host"
        );
        ensure!(
            self.role.is_none_or(|role| role == operation.role()),
            "Wrong reader role"
        );
        Ok(())
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(mut state) = self.state.try_lock() {
            state.disconnect();
        }
        self.cancel
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    // Authorization is shared by all roles. A retired lease must not erase
    // data written by its replacement, even on a late authenticated denial.
    fn revoke_pairing(&self) -> Result<()> {
        let Some(slots) = self.slots.upgrade() else { return Ok(()) };
        let mut slots = slots.lock().expect("Station pool lock");
        let Some((host, offer)) = &slots.identity else { return Ok(()) };
        if self.is_closed() || self.pairing_host.as_ref() != Some(host) || self.pairing_offer != Some(*offer) {
            return Ok(());
        }
        let purge = self.reader_storage.as_ref().map(|cache| {
            cache.lock().expect("Station cache lock").purge_host(host)
        });
        Slots::release(&mut slots.files);
        Slots::release(&mut slots.browse);
        Slots::release(&mut slots.detail);
        slots.identity = None;
        purge.transpose()?;
        Ok(())
    }

    async fn offline(&self,state:&mut State,root:&std::path::Path,id:Option<&str>)->Result<Value>{
        use sha2::{Digest,Sha256};
        let (host,offer)=self.pairing_host.as_deref().zip(self.pairing_offer).context("Pairing required")?;
        let expected=format!("{:x}",Sha256::digest(host.as_bytes()));
        ensure!(root.file_name().and_then(|v|v.to_str())==Some(&expected),"Wrong preview Host");
        let cache=self.reader_storage.as_ref().context("Missing preview storage")?;
        let entries=cache.lock().expect("Station cache").preview_entries(host,offer,id)?;
        let mut list=Vec::new();
        for entry in entries {
            ensure!(!self.is_closed(),"Station request canceled");
            let file=match super::files::offline_file(root,&entry,id.is_some()).await {
                Ok(file)=>file,
                Err(e)=>{
                    if e.downcast_ref::<std::io::Error>().is_some_and(|v|v.kind()==std::io::ErrorKind::NotFound){
                        cache.lock().expect("Station cache").forget_previews(host,offer,Some(&entry))?;
                    }
                    if id.is_some(){return Err(e)}
                    continue
                }
            };
            if id.is_some(){
                let guard=cache.lock().expect("Station cache");
                ensure!(!self.is_closed() && guard.preview_entries(host,offer,id)?.first()==Some(&entry),
                    "Preview authorization changed");
                let value=serde_json::to_value(&file)?;
                state.preview_pin=Some(file.pin);
                return Ok(value)
            }
            list.push(entry.summary());
        }
        ensure!(id.is_none(),"Saved preview expired or unavailable");
        ensure!(!self.is_closed(),"Station request canceled");
        Ok(json!({"entries":list}))
    }

    pub async fn call(self: &Arc<Self>, input: Call) -> Result<Value> {
        let required = match &input {
            Call::Host { operation, .. } => Some(operation.role()),
            Call::FileOffline { .. } | Call::FileClearPreviews { .. } | Call::FileProgress { .. } | Call::FileUpload { .. } | Call::FileOpen { .. } | Call::LiveFile(_) | Call::FileReference(_) | Call::FileAttachments { .. } | Call::FileHistory(_) | Call::FileBrowser(_) => Some(Role::Files),
            Call::SyncCatalog { .. } => Some(Role::Browse),
            Call::TerminalOpen { .. }
            | Call::TerminalNext
            | Call::ConversationNext
            | Call::TerminalClose { .. }
            | Call::FrozenHistory { .. } => Some(Role::Detail),
            _ => None,
        };
        ensure!(
            self.role.is_none() || required.is_none() || self.role == required,
            "Wrong Station connection role"
        );
        if let Call::FileProgress {token,after}=input {
            let mut cancel=self.cancel.subscribe();
            ensure!(!self.closed.load(Ordering::Acquire),"Station request canceled");
            let mut events=self.file_events.subscribe();
            return tokio::select!{
                _=cancel.changed()=>Ok(Value::Null),
                _=tokio::time::sleep(std::time::Duration::from_secs(90))=>Ok(Value::Null),
                event=events.wait_for(|v| v["token"]==token && (v["finished"]==true || v["bytes"].as_u64()!=after))=>Ok(event?.clone()),
            };
        }
        let head = match &input {
            Call::Open(route)
                if route.address.is_none()
                    && self.pairing_host.as_deref() == Some(&route.profile.host.host_node_id) =>
            {
                FeedHead::Connect(
                    route.profile.host.host_node_id.clone(),
                    route.profile.offer_id,
                )
            }
            // A Files lease is scoped to one Host, pairing and generation.
            // Only concurrent reads share a result. A subsequent open must
            // validate the current version and authorization again.
            Call::FileOpen { source, cache_root, .. } if self.role == Some(Role::Files) => {
                FeedHead::File(serde_json::to_string(source)?, cache_root.clone())
            }
            Call::SyncCatalog { page: None } => FeedHead::Sessions,
            Call::SyncCatalog { page: Some(page) } => FeedHead::CatalogPage(page.clone()),
            Call::Host {
                operation: Operation::Inbox,
                params,
            } if params.as_object().is_some_and(|p| p.is_empty()) => FeedHead::Inbox,
            Call::Host { operation, params }
                if operation.repeatable()
                    && !matches!(operation, Operation::OpenSession | Operation::Receipt) =>
            {
                FeedHead::Page(*operation, serde_json::to_string(params)?)
            }
            _ => return self.dispatch(input).await,
        };
        let owner = self.clone();
        shared_read(
            &self.heads,
            head,
            async move { owner.dispatch(input).await },
        )
        .await
    }

    async fn dispatch(&self, input: Call) -> Result<Value> {
        if matches!(input, Call::Close | Call::Dispose) {
            if matches!(input, Call::Dispose) {
                self.closed.store(true, Ordering::Release);
            }
            self.cancel
                .send_modify(|generation| *generation = generation.wrapping_add(1));
            let mut state = self.state.lock().await;
            state.history_binding = None;
            state.disconnect();
            return Ok(Value::Null);
        }
        ensure!(
            !self.closed.load(Ordering::Acquire),
            "Station request canceled"
        );
        if let Call::RetryDelay { reset } = input {
            if reset {
                self.recovered();
                return Ok(json!(0));
            }
            return Ok(json!(self.retry_delay().as_millis() as u64));
        }
        if let Call::Discovered { address } = input {
            ensure!(address.validate(), "Invalid Station address");
            let authority = address.authority();
            self.discovered.send_if_modified(|routes| {
                if routes.len() >= MOBILE_ADDRESS_LIMIT
                    || routes
                        .iter()
                        .any(|route| route.authority().eq_ignore_ascii_case(&authority))
                {
                    return false;
                }
                routes.push(address);
                true
            });
            return Ok(Value::Null);
        }
        let waiting_for_output = matches!(input, Call::TerminalNext | Call::ConversationNext);
        let idle = if matches!(input, Call::ConversationNext) {
            Value::Bool(false)
        } else {
            Value::Null
        };
        let mut interactive = self.interactive.subscribe();
        let output = self.live_output.lock().expect("Live subscription lock").clone();
        let resize = match &input {
            Call::Host { operation: Operation::Resize, params } => {
                let current = output.as_ref().filter(|stream| params["subscription_id"].as_u64() == Some(stream.id))
                    .context("terminal_retired: The original Live subscription ended")?;
                Some((current.clone(), current.request_resize()))
            }
            _ => None,
        };
        let mut cancel = self.cancel.subscribe();
        // A control RPC can receive terminal output before its reply. The
        // consumer must be able to drain it while that RPC owns the socket.
        let mut state = if let Some(output) = output.filter(|_| matches!(input, Call::TerminalNext)) {
            tokio::select! {
                biased;
                _ = cancel.changed() => anyhow::bail!("Station request canceled"),
                bytes = output.next() => {
                    if bytes["reason"] == "grant_revoked" {
                        self.revoke_pairing()?;
                    }
                    return Ok(bytes);
                },
                lock = self.state.lock() => lock,
            }
        } else if waiting_for_output {
            self.state.lock().await
        } else {
            // Join the mutex FIFO before waking an idle stream. Otherwise a
            // rescheduled feed could miss the signal and wait ahead of us.
            let lock = self.state.lock();
            tokio::pin!(lock);
            match futures_util::poll!(&mut lock) {
                std::task::Poll::Ready(state) => state,
                std::task::Poll::Pending => {
                    self.interactive.send_modify(|value| *value = value.wrapping_add(1));
                    lock.await
                }
            }
        };
        if self.closed.load(Ordering::Acquire) || cancel.has_changed().unwrap_or(true) {
            anyhow::bail!("Station request canceled");
        }
        if let Some((stream, revision)) = &resize {
            ensure!(state.connection.as_ref().and_then(MobileConnection::terminal_output)
                .is_some_and(|current| Arc::ptr_eq(&current, stream)),
                "terminal_retired: The original Live subscription ended");
            if stream.latest_resize.load(Ordering::Relaxed) != *revision {
                return Ok(json!({"applied":false,"revision":revision}));
            }
        }
        if let Call::FileOffline {cache_root,id} = input {
            return Box::pin(self.offline(&mut state,&cache_root,id.as_deref())).await;
        }
        if let Call::FileClearPreviews { cache_root } = input {
            let host = self.pairing_host.clone().context("Files pairing unavailable")?;
            // This caller has dismissed its own viewer. Other leases retain
            // shared directory locks. No RPC or connection is needed.
            state.preview_pin = None;
            let scope=host.clone();
            tokio::task::spawn_blocking(move || super::files::clear_previews(&scope, &cache_root)).await??;
            if let (Some(cache),Some(offer))=(&self.reader_storage,self.pairing_offer) {
                cache.lock().expect("Station cache").forget_previews(&host,offer,None)?;
            }
            return Ok(Value::Null);
        }
        state.progress=match &input{
            Call::FileUpload {token,..}|Call::FileOpen{token,..}=>token.as_ref().map(|token|super::files::Progress{token:token.clone(),events:self.file_events.clone()}),
            _=>None
        };
        let result = tokio::select! {
            biased;
            _ = cancel.changed() => {
                state.disconnect();
                anyhow::bail!("Station request canceled")
            },
            // Keep the largest request (including SFTP) out of every caller's
            // future, particularly the nested Reader and feed operations.
            reply = Box::pin(state.execute(input, self.discovered.subscribe(), self.environment())) => {
                if let Some((_, revision)) = resize {
                    reply.map(|_| json!({"applied":true,"revision":revision}))
                } else {
                    reply
                }
            },
            _ = interactive.changed(), if waiting_for_output => Ok(idle),
        };
        state.progress=None;
        if result.as_ref().is_err_and(|e| e.to_string().starts_with("grant_revoked")) {
            state.disconnect();
            drop(state);
            self.revoke_pairing()?;
        } else if self.is_closed() {
            state.disconnect();
            anyhow::bail!("Station request canceled");
        }
        result
    }
}

impl State {
    fn resume_for(&self, locator: &MobileSessionLocatorV1) -> Option<uuid::Uuid> {
        self.history_binding
            .as_ref()
            .filter(|(target, _)| target == locator)
            .map(|(_, token)| *token)
    }

    fn disconnect(&mut self) {
        self.qr = None;
        self.pending = None;
        self.connection = None;
        self.host_id = None;
        self.activated = None;
        self.reopen = None;
        self.used = false;
    }

    async fn attachments(
        &mut self,
        mut request: polar_station_protocol::mobile_file_wire::MobileAttachmentRequestV1,
        group: Option<String>,
    ) -> Result<Value> {
        use polar_station_protocol::mobile_file_wire::{
            MobileAttachmentActionV1 as Action, MobileChatSourceV1, MOBILE_FILE_ATTACHMENTS_METHOD,
        };
        let host = self.host_id.as_deref().context("Files Host unavailable")?;
        let offer = self
            .activated
            .as_ref()
            .context("Files pairing unavailable")?
            .0;
        let identity = match &request.source {
            MobileChatSourceV1::Session(locator) => {
                ensure!(locator.host_node_id == host, "Submission Host mismatch");
                DraftIdentity::Session(locator.clone())
            }
            MobileChatSourceV1::Notice(id) => {
                let group = group.unwrap_or_else(|| id.clone());
                ensure!(
                    [id, &group]
                        .iter()
                        .all(|id| id.split_once('/').is_some_and(|(h, _)| h == host)),
                    "Notification Host mismatch"
                );
                DraftIdentity::NoticeGroup(group)
            }
        };
        let mut connection = self
            .connection
            .take()
            .context("Files connection unavailable")?;
        let intent = {
            let mut cache = self.cache()?;
            let mut draft = cache.draft(&identity)?;
            match &request.action {
                Action::Cancel { .. } => None,
                Action::Review { files, .. } => {
                    ensure!(
                        draft.attachment_offer == Some(offer)
                            && draft.pending.is_none()
                            && draft.attachments.iter().map(|a| &a.source).eq(files),
                        "The draft changed. Review its files again."
                    );
                    None
                }
                Action::Confirm { items, text } => {
                    let intent = items
                        .last()
                        .context("Missing attachment review")?
                        .id
                        .clone();
                    ensure!(
                        draft.attachment_offer == Some(offer)
                            && draft.text == *text
                            && draft.attachments.len() == items.len(),
                        "The draft changed. Review again."
                    );
                    if draft.pending.is_some() {
                        ensure!(
                            draft.pending_files == *items,
                            "An earlier submission is pending"
                        );
                        request.action = Action::Check {
                            items: items.clone(),
                        };
                    } else {
                        draft.pending = Some(intent.clone());
                        draft.pending_files = items.clone();
                        cache.save_draft(&identity, &draft)?;
                    }
                    Some(intent)
                }
                Action::Check { items } => {
                    ensure!(
                        draft.attachment_offer == Some(offer)
                            && !items.is_empty()
                            && draft.pending_files == *items,
                        "The pending review changed"
                    );
                    draft.pending
                }
            }
        };
        let reply = connection
            .call(
                MOBILE_FILE_ATTACHMENTS_METHOD,
                serde_json::to_value(request)?,
            )
            .await?;
        if let Some(intent) = intent {
            let mut cache = self.cache()?;
            let mut draft = cache.draft(&identity)?;
            if draft.pending.as_deref() == Some(&intent) && draft.attachment_offer == Some(offer) {
                match reply["disposition"].as_str() {
                    Some("confirmed") => draft = SavedDraft::default(),
                    Some("rejected") => {
                        draft.pending = None;
                        draft.pending_files.clear();
                    }
                    _ => return Ok(reply),
                }
                cache.save_draft(&identity, &draft)?;
            }
        }
        Ok(reply)
    }

    fn cache(&self) -> Result<MutexGuard<'_, MobileCache>> {
        let cache = self
            .storage
            .as_ref()
            .context("Station storage is unavailable")?
            .lock()
            .expect("Station cache lock");
        Self::verify_cache(&cache, &self.closed, &self.activated, &self.host_id)?;
        Ok(cache)
    }

    fn verify_cache(
        cache: &MobileCache, closed: &AtomicBool, activated: &Option<(uuid::Uuid, Value)>, host_id: &Option<String>,
    ) -> Result<()> {
        ensure!(!closed.load(Ordering::Acquire), "Station request canceled");
        if let (Some((offer, grant)), Some(host)) = (activated, host_id) {
            cache.verify_owner(host, &offer.to_string(), grant["grant_revision"].as_u64().context("Missing grant revision")?)?;
        }
        Ok(())
    }

    async fn execute(
        &mut self,
        input: Call,
        hints: watch::Receiver<Vec<MobileAddressV1>>,
        environment: &polar_system_events::SystemEvents,
    ) -> Result<Value> {
        let path = environment.snapshot();
        let terminal_output = matches!(&input, Call::TerminalNext);
        let watching = terminal_output || matches!(input, Call::ConversationNext);
        if watching && !path.offline && self.connected_path != path.path_revision {
            if let Some(connection) = &mut self.connection {
                if let Err(error) = connection.probe_path().await {
                    self.connection = None;
                    anyhow::bail!("transport_lost: {error}");
                }
            }
            self.connected_path = path.path_revision;
        }
        let network = matches!(
            &input,
            Call::FrozenHistory { .. }
                | Call::FileBrowser(_) | Call::LiveFile(_) | Call::FileReference(_) | Call::FileAttachments { .. } | Call::FileHistory(_) | Call::FileUpload { .. } | Call::FileOpen { .. }
                | Call::Host { .. }
                | Call::SyncCatalog { .. }
                | Call::TerminalOpen { .. }
        );
        if network && self.connection.is_some() && self.storage.is_some() && self.cache().is_err() {
            self.connection = None;
        }
        let opening = matches!(input, Call::Open(_)) || (network && self.connection.as_ref().is_none_or(|connection| connection.unusable));
        if opening {
            ensure!(!path.suspended && !path.offline, "transport_lost: waiting for network");
            self.connected_path = path.path_revision;
        }
        if network && self.connection.as_ref().is_none_or(|connection| connection.unusable) {
            if let Some(route) = self.configured.clone().or_else(|| self.reopen.clone()) {
                self.call(Call::Open(route), hints.clone()).await?;
            }
        }
        let retry = if self.used {
            input.repeatable_read()
        } else {
            None
        };
        let mut result = self.call(input, hints.clone()).await;
        if terminal_output && result.as_ref().is_err_and(lost_transport) {
            self.connection = None;
            anyhow::bail!("transport_lost: {}", result.unwrap_err());
        }
        if network && result.as_ref().is_err_and(lost_transport) {
            self.connection = None;
            let path = environment.snapshot();
            if path.offline || path.suspended { anyhow::bail!("transport_lost: waiting for network"); }
            if let (Some(read), Some(route)) = (retry, self.reopen.take()) {
                self.connected_path = path.path_revision;
                if let Err(error) = self.call(Call::Open(route), hints.clone()).await {
                    if error.to_string().starts_with("grant_revoked")
                        || error.to_string().starts_with("mobile_version_mismatch")
                    {
                        return Err(error);
                    }
                    let message = format!("transport_lost: {error}");
                    return Err(error.context(message));
                }
                result = self.call(read, hints).await;
            }
            if let Err(error) = &result {
                if lost_transport(error) {
                    self.disconnect();
                    anyhow::bail!("transport_lost: {error}");
                }
            }
        }
        if result
            .as_ref()
            .is_err_and(|error| error.to_string().starts_with("grant_revoked"))
        {
            if let (None, Some(storage), Some(host)) = (&self.expected_pairing, &self.storage, &self.host_id) {
                storage
                    .lock()
                    .expect("Station cache lock")
                    .purge_host(host)?;
            }
            self.disconnect();
        }
        if result
            .as_ref()
            .is_err_and(|e| e.to_string().starts_with("grant_revoked"))
        {
            self.history_binding = None;
        }
        if network && result.is_ok() {
            if let Some(connection) = &self.connection {
                if let Some(locator) = connection.detail_locator() {
                    self.history_binding = connection
                        .history_token
                        .map(|token| (locator.clone(), token));
                }
            }
            self.used = true;
        }
        result
    }

    async fn call(
        &mut self,
        input: Call,
        hints: watch::Receiver<Vec<MobileAddressV1>>,
    ) -> Result<Value> {
        match input {
            Call::LiveFile(request) => {
                let mut connection = self.connection.take().context("Files connection unavailable")?;
                connection.call(polar_station_protocol::mobile_file_wire::MOBILE_FILE_LIVE_METHOD, serde_json::to_value(request)?).await
            }
            Call::FileReference(request) => {
                let mut connection = self.connection.take().context("Files connection unavailable")?;
                connection.call(polar_station_protocol::mobile_file_wire::MOBILE_FILE_REFERENCE_METHOD, serde_json::to_value(request)?).await
            }
            Call::FileBrowser(request) => {
                let mut connection = self.connection.take().context("Files connection unavailable")?;
                connection.call(polar_station_protocol::mobile_file_wire::MOBILE_FILE_BROWSER_METHOD, serde_json::to_value(request)?).await
            }
            Call::FileAttachments { request, group } => {
                Box::pin(self.attachments(*request, group)).await
            }
            Call::FileHistory(request) => {
                let mut connection = self.connection.take().context("Files connection unavailable")?;
                let mut page = connection.call(polar_station_protocol::mobile_file_wire::MOBILE_FILE_HISTORY_METHOD, serde_json::to_value(&request)?).await?;
                if let Some(storage) = &self.storage {
                    let host = self.host_id.as_deref().context("Files Host unavailable")?;
                    let offer = self.activated.as_ref().context("Files pairing unavailable")?.0;
                    let cache = storage.lock().expect("Station cache lock");
                    if let Some(id) = request.receipt_id.filter(|_| page["receipt_name"].is_string()) {
                        cache.confirm_upload(host, offer, &id)?;
                    }
                    page["pending_uploads"] = Value::Array(cache.pending_uploads(host, offer)?);
                }
                Ok(page)
            }
            Call::FileUpload { path, platform,resume,.. } => {
                let connection = self.connection.take().context("Files connection unavailable")?;
                let host = self.host_id.as_deref().context("Files Host unavailable")?;
                let offer = self.activated.as_ref().context("Files pairing unavailable")?.0;
                let ready = super::files::upload_on(connection, &path, platform, resume, self.progress.as_ref(), |receipt| {
                    if let Some(storage) = &self.storage {
                        storage.lock().expect("Station cache lock")
                            .remember_upload(host, offer, &receipt.id, &receipt.name)?;
                    }
                    Ok(())
                }).await?;
                if let Some(storage) = &self.storage {
                    storage.lock().expect("Station cache lock").confirm_upload(host, offer, &ready.id)?;
                }
                Ok(serde_json::to_value(ready)?)
            }
            Call::FileOpen { source, cache_root, .. } => {
                let connection = self.connection.take().context("Files connection unavailable")?;
                let offer = self.activated.as_ref().context("Files pairing unavailable")?.0;
                let copy=super::files::open_on(connection, offer, source, &cache_root,self.progress.as_ref()).await?;
                if let (Some(storage),Some(host),Some((_,activation)))=(&self.storage,&self.host_id,&self.activated) {
                    let revision=activation["grant_revision"].as_u64().context("Missing grant revision")?;
                    let expires=activation["expires_at_ms"].as_i64().context("Missing grant expiry")?;
                    let mut cache = storage.lock().expect("Station cache");
                    ensure!(!self.closed.load(Ordering::Acquire), "Station request canceled");
                    cache.index_preview(host,offer,revision,expires,&copy)?;
                }
                let value=serde_json::to_value(&copy)?;
                self.preview_pin=Some(copy.pin);
                Ok(value)
            }
            Call::PairScan { invitation } => {
                let invitation = Zeroizing::new(invitation);
                self.pending = None;
                self.qr = None;
                let qr = MobileQrInvitation::parse(&invitation)
                    .context("Scan the new QR from Polar Station on the computer")?;
                let reply = json!({"offer_id": qr.offer_id(), "addresses": qr.addresses()});
                self.qr = Some(qr);
                Ok(reply)
            }
            Call::PairOpenQr {
                address,
                device_name,
            } => {
                let qr = self
                    .qr
                    .as_ref()
                    .context("Scan a Station invitation first")?;
                let address = socket_addresses(&address)
                    .await?
                    .into_iter()
                    .next()
                    .context("The pairing address has no reachable IP")?;
                let pending = PendingPairing::connect_qr(address, qr, device_name).await?;
                let reply = json!({"host":pending.host.host_name,"node_id":pending.host.host_node_id,
                    "authorization":pending.host.authorization});
                self.pending = Some(pending);
                Ok(reply)
            }
            Call::PairConfirm => {
                let pending = self.pending.take().context("No Station Host to approve")?;
                let mut profile = pending.approve().await?;
                if let Some(qr) = self.qr.take() {
                    for mut address in qr.addresses().iter().cloned() {
                        address.port = profile.host.service_port;
                        if !profile.addresses.contains(&address) {
                            profile.addresses.push(address);
                        }
                    }
                }
                Ok(serde_json::to_value(profile)?)
            }
            Call::Open(request) => {
                let OpenRequest {
                    profile,
                    address,
                    discovered,
                } = &request;
                ensure!(
                    self.expected_pairing
                        .as_ref()
                        .is_none_or(|(host, offer)| host == &profile.host.host_node_id
                            && *offer == profile.offer_id),
                    "Station lease belongs to another pairing"
                );
                if address.is_none()
                    && self.storage.as_ref().is_none_or(|_| self.cache().is_ok())
                    && self
                        .connection
                        .as_ref()
                        .is_some_and(|connection| !connection.unusable)
                    && self.host_id.as_ref() == Some(&profile.host.host_node_id)
                {
                    if let Some((offer, value)) = &self.activated {
                        if *offer == profile.offer_id {
                            return Ok(value.clone());
                        }
                    }
                }
                self.activated = None;
                self.connection = None;
                let host = &profile.host.host_node_id;
                let mut saved = Vec::new();
                if let Some(cache) = &self.storage {
                    let cache = cache.lock().expect("Station cache lock");
                    saved.extend(cache.connected_lan(host)?);
                    saved.extend(cache.addresses(host)?);
                    saved.extend(cache.known_addresses(host)?);
                }
                let connected =
                    connect_routes(profile, address.clone(), saved, discovered.clone(), hints, &self.route_timings,
                        #[cfg(feature="tunnel-io")] self.managed.as_ref())
                        .await;
                if let (None, Err(error)) = (&self.expected_pairing, &connected) {
                    if error.to_string().starts_with("grant_revoked") {
                        if let Some(cache) = &mut self.storage {
                            cache
                                .lock()
                                .expect("Station cache lock")
                                .purge_host(&profile.host.host_node_id)?;
                        }
                    }
                }
                let ConnectedRoute {
                    connection,
                    address,
                    grant_revision,
                    expires_at_ms,
                    mut learned,
                    timings, kind, channel_ms,
                    #[cfg(feature = "tunnel-rtc")] worker,
                } = connected?;
                if address.is_some() && self.route_timings.len() >= polar_station_protocol::mobile_wire::MOBILE_ADDRESS_LIMIT {
                    self.route_timings.pop_first();
                }
                ensure!(!self.closed.load(Ordering::Acquire), "Station request canceled");
                if let Some(address) = &address {
                    self.route_timings.insert(address.authority(), timings.clone());
                    learned.insert(0, address.clone());
                }
                if let Some(cache) = &mut self.storage {
                    let mut cache = cache.lock().expect("Station cache lock");
                    ensure!(!self.closed.load(Ordering::Acquire), "Station request canceled");
                    cache.bind_feeds(host,&profile.offer_id.to_string(),Some(grant_revision))?;
                    if let Some(address) = &address {
                        #[cfg(feature = "tunnel-rtc")]
                        cache.remember_worker(host,&profile.offer_id.to_string(),grant_revision,expires_at_ms,worker.as_deref())?;
                        cache.remember_connected_lan(host, address)?;
                        cache.remember_addresses(host, learned)?;
                    }
                }
                self.host_id = Some(profile.host.host_node_id.clone());
                self.connection = Some(connection);
                let mut result = json!({"host":profile.host.host_name,"node_id":profile.host.host_node_id,
                    "route":{"kind":kind},"address":address,"grant_revision":grant_revision,"expires_at_ms":expires_at_ms});
                if let Some(channel_ms) = channel_ms {
                    result["managed_timings"] = json!({"channel_ms":channel_ms, "tls_ms":timings.tls_ms,
                        "websocket_ms":timings.websocket_ms, "activate_ms":timings.activate_ms});
                } else {
                    result["timings"] = json!(timings);
                }
                self.activated = Some((profile.offer_id, result.clone()));
                self.reopen = Some(request);
                self.used = false;
                Ok(result)
            }
            Call::Discovered { .. } => unreachable!("Discovery hints bypass connection I/O"),
            Call::RetryDelay { .. } => unreachable!("Retry delays bypass connection I/O"),
            Call::Addresses { host } => Ok(serde_json::to_value(self.cache()?.addresses(&host)?)?),
            Call::HostNames => {
                let cache = self.cache()?;
                Ok(json!({"computers": cache.computer_names()?, "aliases": cache.host_aliases()?}))
            }
            Call::SaveHostAlias { host, name } => Ok(serde_json::to_value(
                self.cache()?.save_host_alias(&host, &name)?,
            )?),
            Call::KnownAddresses { host } => {
                Ok(serde_json::to_value(self.cache()?.known_addresses(&host)?)?)
            }
            Call::EditAddress {
                host,
                previous,
                address,
            } => Ok(serde_json::to_value(self.cache()?.edit_address(
                &host,
                previous.as_ref(),
                address,
            )?)?),
            Call::Host {
                operation: operation @ (Operation::Send | Operation::Receipt | Operation::NoticeSend | Operation::NoticeReceipt),
                mut params,
            } => {
                use polar_station_session::{DeliveryStatus, SubmissionDisposition};
                let notice = matches!(operation, Operation::NoticeSend | Operation::NoticeReceipt);
                let host = self.host_id.as_deref().context("Station is disconnected")?;
                let identity = if notice {
                    let id = params["id"].as_str().context("Missing notification")?;
                    let group = params["group"].as_str().unwrap_or(id);
                    ensure!([id, group].iter().all(|id| id.split_once('/').is_some_and(|(h, _)| h == host)), "Notification Host mismatch");
                    DraftIdentity::NoticeGroup(group.to_owned())
                } else {
                    let locator: MobileSessionLocatorV1 = serde_json::from_value(params["locator"].clone())?;
                    ensure!(host == locator.host_node_id, "Submission Host mismatch");
                    DraftIdentity::Session(locator)
                };
                params.as_object_mut().context("Invalid submission")?.remove("group");
                let intent = params["intent_id"].as_str().context("Missing submission intent")?.to_owned();
                let mut send = matches!(operation, Operation::Send | Operation::NoticeSend);
                if send {
                    let text = params["text"].as_str().context("Missing submission text")?.to_owned();
                    let mut cache = self.cache()?;
                    let draft = cache.draft(&identity)?;
                    ensure!(draft.attachments.is_empty(), "Review the attached files before sending");
                    if let Some(pending) = draft.pending {
                        ensure!(
                            pending == intent && draft.text == text,
                            "An earlier submission is still pending"
                        );
                        send = false;
                        params.as_object_mut().unwrap().remove("text");
                    } else {
                        cache.save_draft(
                            &identity,
                            &SavedDraft {
                                text,
                                pending: Some(intent.clone()),
                                ..Default::default()
                            },
                        )?;
                    }
                }
                let connection = self
                    .connection
                    .as_mut()
                    .context("Station is disconnected")?;
                let result = connection
                    .call(
                        match (notice, send) {
                            (true, true) => Operation::NoticeSend.wire(), (true, false) => Operation::NoticeReceipt.wire(),
                            (false, true) => MOBILE_SEND_METHOD, (false, false) => MOBILE_RECEIPT_METHOD,
                        },
                        params,
                    )
                    .await;
                let reply = result?;
                ensure!(
                    reply["intent_id"].as_str() == Some(&intent),
                    "Submission receipt identity mismatch"
                );
                let disposition = if reply["state"] == "accepted" {
                    SubmissionDisposition::Confirmed
                } else {
                    serde_json::from_value::<DeliveryStatus>(reply["state"].clone())
                        .map(SubmissionDisposition::from)
                        .unwrap_or(SubmissionDisposition::Unconfirmed)
                };
                let mut cache = self.cache()?;
                let mut draft = cache.draft(&identity)?;
                if draft.pending.as_deref() == Some(&intent)
                    && disposition != SubmissionDisposition::Unconfirmed
                {
                    draft.pending = None;
                    if disposition == SubmissionDisposition::Confirmed {
                        draft.text.clear();
                    }
                    cache.save_draft(&identity, &draft)?;
                }
                Ok(json!({"disposition":disposition}))
            }
            Call::FrozenHistory { locator, frame } => {
                let connection = self
                    .connection
                    .as_mut()
                    .context("Station is disconnected")?;
                let open = connection
                    .call(MOBILE_OPEN_METHOD, json!({"locator":locator, "screen":{}}))
                    .await?;
                let before = open["screen"]["text"]
                    .as_str()
                    .context("Frozen terminal screen unavailable")?;
                let mut page = connection
                    .call(MOBILE_TERMINAL_HISTORY_METHOD, json!({"locator":locator}))
                    .await?;
                let after = connection
                    .call(MOBILE_SNAPSHOT_METHOD, json!({"locator":locator}))
                    .await?;
                ensure!(after["text"] == before, "Terminal position changed");
                let text = align_frozen_history(
                    page["text"].as_str().context("Missing terminal history")?,
                    before,
                    &frame,
                )
                .context("Earlier output could not be matched to this snapshot.")?;
                if let Some(scope) = open["history_scope"].as_str() {
                    if let Ok(cache) = self.cache() {
                        let _ = cache.terminal.bind(&locator, scope);
                        let _ = cache.terminal.store_history(&locator, scope, 0, &page);
                    }
                }
                page["text"] = json!(text);
                Ok(page)
            }
            Call::Host {
                operation: Operation::Sessions,
                mut params,
            } if params["since_cursor"].is_string() => {
                let connection = self
                    .connection
                    .as_mut()
                    .context("Station is disconnected")?;
                let mut changes = Vec::new();
                let mut cursors = std::collections::HashSet::new();
                loop {
                    let next = connection
                        .call(Operation::Sessions.wire(), params.clone())
                        .await;
                    let mut reply = match next {
                        Err(error) if error.to_string().starts_with("cursor_expired") => {
                            let fields = params.as_object_mut().context("Invalid catalog query")?;
                            fields.remove("since_cursor");
                            fields.remove("page_cursor");
                            let mut first =
                                connection.call(Operation::Sessions.wire(), params).await?;
                            first["replace"] = json!(true);
                            return Ok(first);
                        }
                        other => other?,
                    };
                    let page = &mut reply["page"];
                    changes.append(
                        page["changes"]
                            .as_array_mut()
                            .context("Invalid catalog changes")?,
                    );
                    let Some(cursor) = page["next_page_cursor"].as_str() else {
                        page["changes"] = Value::Array(changes);
                        return Ok(reply);
                    };
                    ensure!(
                        cursors.insert(cursor.to_owned()),
                        "Invalid repeating catalog cursor"
                    );
                    params
                        .as_object_mut()
                        .context("Invalid catalog query")?
                        .remove("since_cursor");
                    params["page_cursor"] = json!(cursor);
                }
            }
            Call::Host { operation: Operation::SavedSnapshot, params } => {
                let read: polar_station_protocol::mobile_wire::MobileSavedSnapshotRead =
                    serde_json::from_value(params.clone())?;
                let connection = self.connection.as_mut().context("Station is disconnected")?;
                let reply = connection.call(Operation::SavedSnapshot.wire(), params).await?;
                if !reply.is_null() {
                    let host = self.host_id.as_deref().context("Station is disconnected")?;
                    let cache = self.cache()?;
                    cache.terminal.store_snapshot(host, &reply)?;
                    cache.terminal.link_snapshot(host, &read, &reply)?;
                }
                Ok(reply)
            }
            Call::Host {
                operation,
                mut params,
            } => {
                if let (Some(cache), Some(host)) = (&self.storage, &self.host_id) {
                    if let Some(page) = operation.retained_page(
                        &cache.lock().expect("Station cache lock"),
                        host,
                        &params,
                    )? {
                        return Ok(page);
                    }
                }
                let mut retained_screen = None;
                if matches!(operation, Operation::OpenSession | Operation::History) {
                    let locator: MobileSessionLocatorV1 =
                        serde_json::from_value(params["locator"].clone())?;
                    let restart = params
                        .as_object_mut()
                        .and_then(|p| p.remove("restart_history"))
                        == Some(Value::Bool(true));
                    if restart {
                        self.history_binding = None;
                    }
                    if let Some(token) = self.resume_for(&locator) {
                        params["resume"] = json!(token);
                    }
                    if operation == Operation::OpenSession
                        && !restart
                        && params["screen"].is_object()
                    {
                        retained_screen = self
                            .cache()
                            .ok()
                            .and_then(|c| c.screen(&locator).ok().flatten());
                        if let Some(revision) = retained_screen
                            .as_ref()
                            .and_then(|s| s["revision"].as_str())
                        {
                            params["screen"]["if_revision"] = json!(revision);
                        }
                    }
                }
                let method = operation.wire();
                if method == MOBILE_INBOX_METHOD
                    && params.get("before").is_none()
                    && params.get("history").is_none()
                {
                    if let (Some(cache), Some(host)) = (&self.storage, &self.host_id) {
                        if let Some(cursor) = cache
                            .lock()
                            .expect("Station cache lock")
                            .inbox_cursor(host)?
                        {
                            params["since"] = Value::String(cursor);
                        }
                    }
                }
                let conversation_scope = if matches!(operation, Operation::Conversation | Operation::NoticeConversation) {
                    Some(operation.conversation_scope(self.host_id.as_deref().context("Station Host is unavailable")?, &params)?)
                } else { None };
                let cached_head = if let (Some(scope), Some(cache), Some(host)) = (&conversation_scope, &self.storage, &self.host_id) {
                    if params["before"].is_null() {
                        let saved = cache.lock().expect("Station cache lock").read_conversation_scope(host, scope, None, params["turn_id"].as_str())?;
                        if let Some(fingerprint) = saved.as_ref().and_then(|p| p.get("fingerprint")) {
                            params["if_fingerprint"] = fingerprint.clone();
                        }
                        saved
                    } else { None }
                } else { None };
                let history = if method == MOBILE_TERMINAL_HISTORY_METHOD {
                    let locator: MobileSessionLocatorV1 =
                        serde_json::from_value(params["locator"].clone())?;
                    let page = params["before"]["page"]
                        .as_u64()
                        .and_then(|value| u32::try_from(value).ok())
                        .unwrap_or(0);
                    let saved = self.storage.as_ref().and_then(|cache| {
                        cache
                            .lock()
                            .expect("Station cache lock")
                            .terminal
                            .history(&locator, page)
                            .ok()
                            .flatten()
                    });
                    if let Some(saved) = &saved {
                        params["cache_scope"] = saved["scope"].clone();
                        params["if_digest"] = saved["digest"].clone();
                    }
                    Some((locator, page, saved))
                } else {
                    None
                };
                let conn = self
                    .connection
                    .as_mut()
                    .context("Station is disconnected")?;
                let mut wire = params.clone();
                if matches!(operation, Operation::NoticeConversation | Operation::Inbox) {
                    if let Some(fields) = wire.as_object_mut() { fields.remove("group"); }
                }
                let subscribing = operation == Operation::KeyboardPack && wire["action"] == "watch";
                let mut reply = conn.call(method, wire).await;
                if subscribing && reply.is_ok() { conn.keyboard_subscribed = true; }
                if let Ok(open) = &mut reply {
                    if operation == Operation::OpenSession
                        && params["screen"].is_object()
                        && open["capabilities"]["terminal"] == true
                        && open["screen_error"].is_null()
                        && !(params["screen"]["conversation_first"] == true
                            && open["capabilities"]["conversation"] == true)
                        && open["screen"].is_null()
                    {
                        open["screen"] = match retained_screen.filter(|s| {
                            s["scope"] == open["history_scope"] && s["revision"].is_string()
                        }) {
                            Some(screen) => screen,
                            None => {
                                conn.call(
                                    MOBILE_SNAPSHOT_METHOD,
                                    json!({"locator":params["locator"]}),
                                )
                                .await?
                            }
                        };
                    }
                }
                let mut cache = self
                    .storage
                    .as_ref()
                    .map(|cache| cache.lock().expect("Station cache lock"));
                if let (Ok(_), Some(cache)) = (&reply, cache.as_deref()) {
                    Self::verify_cache(cache, &self.closed, &self.activated, &self.host_id)?;
                }
                match (&reply, cache.as_deref_mut(), &self.host_id) {
                    (Ok(value), Some(cache), _) if method == MOBILE_TERMINAL_HISTORY_METHOD => {
                        let (locator, page, saved) = history.context("Missing history request")?;
                        if let Some(pages) = value["pages"].as_array() {
                            for (index, reply) in pages.iter().enumerate() {
                                if let Some(scope) = reply["scope"].as_str() {
                                    let _ = cache.terminal.bind(&locator, scope);
                                    let _ = cache.terminal.store_history(&locator, scope, page + index as u32, reply);
                                }
                            }
                        }
                        if value["unchanged"] == true {
                            let mut saved = saved.context("Missing terminal cache page")?;
                            saved["resume"] = value["resume"].clone();
                            return Ok(saved);
                        }
                        if let Some(scope) = value["scope"].as_str() {
                            let _ = cache.terminal.bind(&locator, scope);
                            let _ = cache.terminal.store_history(&locator, scope, page, value);
                        }
                    }
                    (Ok(value), Some(cache), _) if method == MOBILE_TERMINAL_INPUT_METHOD => {
                        if let (Some(history), Some(page), Some(locator)) = (
                            value.get("history"),
                            params["event"]["scroll"]["page"]
                                .as_u64()
                                .and_then(|v| u32::try_from(v).ok()),
                            conn.detail_locator(),
                        ) {
                            if let Some(scope) = history["scope"].as_str() {
                                let _ = cache.terminal.store_history(locator, scope, page, history);
                            }
                        }
                    }
                    (Ok(value), Some(cache), Some(host))
                        if conversation_scope.is_some() =>
                    {
                        if value["unchanged"] == true {
                            let mut head = cached_head
                                .context("The cached conversation page is unavailable")?;
                            head["queries"] = value["queries"].clone();
                            head["activity"] = value["activity"].clone();
                            head["can_reply"] = value["can_reply"].clone();
                            return Ok(head);
                        }
                        let before = params.get("before").filter(|cursor| !cursor.is_null());
                        let mut page = value.clone();
                        polar_station_protocol::mobile_wire::expand_conversation_head(
                            &mut page,
                            cached_head.as_ref(),
                        )
                        .context("Invalid conversation page reference")?;
                        let queries = page.as_object_mut().and_then(|o| o.remove("queries"));
                        cache.write_conversation_scope(
                            host, conversation_scope.as_ref().unwrap(),
                            before,
                            params["turn_id"].as_str(),
                            &page,
                        )?;
                        if let Some(queries) = queries { page["queries"] = queries; }
                        return Ok(page);
                    }
                    (Ok(value), Some(cache), Some(host)) if method == MOBILE_ADDRESSES_METHOD &&
                        self.activated.as_ref().is_some_and(|(_, route)| route["address"].is_object()) => {
                        cache.remember_addresses(host, serde_json::from_value(value.clone())?)?;
                    }
                    (Ok(value), Some(cache), Some(host))
                        if matches!(operation, Operation::Notice)
                            || (operation == Operation::Inbox
                                && params.get("history").is_some()) =>
                    {
                        let (notice, key) = operation
                            .notice_key(&params)
                            .context("Invalid notification scope")?;
                        let content = if operation == Operation::Inbox {
                            let page: MobileInboxPageV1 = serde_json::from_value(value.clone())?;
                            ensure!(page.cursor.is_none(), "Invalid notification history cursor");
                            cache.apply_inbox(host, page)?
                        } else { value.clone() };
                        if content["reply_unavailable"] != true {
                            cache.store_notice_content(host, notice, &key, &content)?;
                        }
                        return Ok(content);
                    }
                    (Ok(value), Some(cache), Some(host)) if method == MOBILE_INBOX_METHOD => {
                        let page: MobileInboxPageV1 = serde_json::from_value(value.clone())?;
                        let result = cache.apply_inbox(host, page)?;
                        if let Some(key) = operation.browse_key(&params) {
                            cache.store_browse_page(host, &key, &result)?;
                        }
                        return Ok(result);
                    }
                    (Ok(value), Some(cache), Some(host))
                        if matches!(operation, Operation::Sessions | Operation::DesktopTabs) =>
                    {
                        if let Some(key) = operation.browse_key(&params) {
                            cache.store_browse_page(host, &key, value)?;
                        }
                    }
                    (Ok(value), Some(cache), Some(host))
                        if method == MOBILE_SNAPSHOT_METHOD || method == MOBILE_OPEN_METHOD =>
                    {
                        let input: MobileSessionOpenV1 = serde_json::from_value(params)?;
                        ensure!(
                            input.locator.host_node_id == *host,
                            "Snapshot Host mismatch"
                        );
                        let snapshot = if method == MOBILE_SNAPSHOT_METHOD {
                            Some(value)
                        } else {
                            value.get("screen")
                        };
                        if method == MOBILE_OPEN_METHOD {
                            cache.retain_conversation_revision(
                                &input.locator,
                                value["conversation_revision"].as_str(),
                            )?;
                        }
                        if let Some(scope) = value["history_scope"].as_str() {
                            let _ = cache.terminal.bind(&input.locator, scope);
                        }
                        if let Some(snapshot) = snapshot {
                            let mut snapshot = snapshot.clone();
                            if let Some(scope) = &conn.history_scope {
                                snapshot["scope"] = json!(scope);
                            }
                            cache.store_screen(&input.locator, &snapshot)?;
                        }
                    }
                    (Err(error), Some(cache), Some(host))
                        if method == MOBILE_CONVERSATION_METHOD =>
                    {
                        let input: polar_station_protocol::mobile_wire::MobileConversationReadV1 =
                            serde_json::from_value(params)?;
                        ensure!(
                            input.locator.host_node_id == *host,
                            "Conversation Host mismatch"
                        );
                        match error.to_string().split(':').next() {
                            Some("target_changed" | "session_ended" | "permission_denied") => {
                                cache.retain_conversation_revision(&input.locator, None)?;
                            }
                            Some("conversation_unavailable") => {
                                if let Some(turn) = input.turn_id {
                                    cache.forget_turn(&input.locator, &turn)?;
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
                reply
            }
            Call::TerminalOpen {
                locator,
                size,
                resume,
            } => {
                let resume = self
                    .resume_for(&locator)
                    .map(|token| token.to_string())
                    .or(resume);
                let connection = self.connection.as_mut().context("Station is disconnected")?;
                let reply = connection.open_terminal(json!({"locator":locator,"size":size,"resume":resume})).await?;
                *self.live_output.lock().expect("Live subscription lock") = connection.terminal_output();
                Ok(reply)
            }
            Call::ConversationNext => {
                self.connection
                    .as_mut()
                    .context("Station is disconnected")?
                    .conversation_next()
                    .await
            }
            Call::TerminalNext => {
                self.connection
                    .as_mut()
                    .context("Station is disconnected")?
                    .terminal_next()
                    .await
            }
            Call::TerminalClose { subscription_id } => {
                if let Some(connection) = &mut self.connection {
                    connection
                        .close_terminal_if_current(subscription_id)
                        .await?;
                }
                Ok(Value::Null)
            }
            Call::SyncCatalog { page } => {
                let connection = self
                    .connection
                    .as_mut()
                    .context("Station is disconnected")?;
                let cache = self
                    .storage
                    .as_mut()
                    .context("Station storage is unavailable")?;
                let since = if page.is_none() {
                    cache
                        .lock()
                        .expect("Station cache lock")
                        .catalog_cursor(&connection.host_node_id)?
                } else {
                    None
                };
                let incremental = since.is_some() || page.is_some();
                let verify = |cache: &MobileCache| Self::verify_cache(cache, &self.closed, &self.activated, &self.host_id);
                let mut reply = connection.sync_catalog_checked(cache, since, page, verify).await;
                if incremental
                    && reply
                        .as_ref()
                        .is_err_and(|error| error.to_string().starts_with("cursor_expired"))
                {
                    reply = connection.sync_catalog_checked(cache, None, None, verify).await;
                }
                reply
            }
            Call::ProjectCatalog(query) => {
                Ok(serde_json::to_value(self.cache()?.project_catalog(query)?)?)
            }
            Call::ClearHost { host } => {
                self.cache()?.purge_host(&host)?;
                Ok(Value::Null)
            }
            Call::CachedSnapshot { host, read, confirmed } => Ok(self.cache()?.terminal
                .saved_snapshot(&host, &read, confirmed)?.unwrap_or(Value::Null)),
            Call::StoreSnapshot { host, snapshot } => {
                self.cache()?.terminal.store_snapshot(&host, &snapshot)?;
                Ok(Value::Null)
            }
            Call::FocusSnapshot { host, capture_id } => {
                self.cache()?.terminal.focus_snapshot(&host, &capture_id)?;
                Ok(Value::Null)
            }
            Call::TerminalHistory { locator, page } => Ok(self
                .cache()?
                .terminal
                .history(&locator, page)?
                .unwrap_or(Value::Null)),
            Call::Screen { locator } => Ok(self.cache()?.screen(&locator)?.unwrap_or(Value::Null)),
            Call::LoadDraft { locator } => {
                Ok(serde_json::to_value(self.cache()?.draft(&locator)?)?)
            }
            Call::SaveDraft { locator, draft } => {
                let mut cache = self.cache()?;
                ensure!(cache.draft(&locator)?.pending.is_none(), "Check the pending delivery first");
                cache.save_draft(&locator, &draft)?;
                Ok(Value::Null)
            }
            Call::FileOffline { .. } | Call::FileClearPreviews { .. } | Call::FileProgress {..} | Call::Close | Call::Dispose => unreachable!(),
        }
    }
}


