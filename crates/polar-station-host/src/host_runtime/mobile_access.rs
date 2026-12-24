//! Local-owner enrollment and mutually authenticated Station mobile access.

use polar_station_runtime::services::inbox_service::{MobileInboxRecord, terminal_notice_instance};
use super::{session_management::{agent_context_for_session, pane_fingerprint, Backend}, AppState};
use crate::discovery::{mobile_service_info, DiscoveryAdvertisement};
use crate::host_identity::{CredentialStore, PlatformCredentialStore};
use anyhow::{ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use polar_identity::signed_identity::NodeIdSignatureVerifier;
use polar_identity::{IdentityKeypair, NodeId, SignatureBytes, SignatureVerifier};
use polar_local_access_contract::{
    LocalExtensionRequestV1, LocalExtensionResponseV1, LocalExtensionResultV1,
};
use polar_pki::{NodeTransportCa, PlaneCertRole, RealmCertificateSigningRequest};
use polar_station_client::pairing_frames::{
    read_json, read_protected, write_json, write_protected,
};
use polar_station_protocol::{
    mobile_pairing::{MobilePairingExchange, MobileQrInvitation},
    mobile_terminal_wire as terminal_wire, mobile_wire::*,
    ExecutionTarget, ExecutionTargetDescriptor, HostDescriptor, MobileCatalogResultV1, MobileCatalogSnapshotV1,
    MobileObservedSessionV1, MobileSessionCatalogReadV1, MobileSessionLocatorV1,
    MobileSessionReadScope, MobileStationSessionV1, ProtocolError, SessionKeyV1, SessionLifecycleV1,
    TerminalBridgeFrameV1, TerminalSizeV1,
};
use polar_station_session::{PaneView, SessionBackend, SessionReference, SessionView};
use polar_station_runtime::services::session_lifecycle::TmuxSessionBinding;
use polar_station_runtime::services::session_lifecycle::PublishedSession;
use polar_station_runtime::services::storage::{ActiveMobileGrant, MobileGrantRecord, MobileStores};
use rand_core::{OsRng, RngCore};
use rustls_pki_types::{pem::PemObject, CertificateDer};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, VecDeque},
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc, OnceLock, Weak,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{broadcast, mpsc, watch, Mutex, Semaphore},
    time::{timeout, Instant},
};
use tokio_rustls::{rustls, TlsAcceptor};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        handshake::server::{ErrorResponse, Request, Response},
        protocol::WebSocketConfig,
        Message,
    },
};
use uuid::Uuid;

mod snapshots;
mod mobile_feeds;


#[cfg(feature = "tunnel-rtc")]
pub(super) mod managed;
#[cfg(feature = "tunnel-rtc")]
mod rendezvous;
#[cfg(unix)]
mod files;
#[cfg(all(unix, feature = "codex-control"))]
mod reference;
use zeroize::Zeroizing;

#[cfg(feature = "tunnel-io")]
type MobileIo = polar_tunnel::BoxIo;
#[cfg(not(feature = "tunnel-io"))]
type MobileIo = TcpStream;

type MobileSocket = tokio_tungstenite::WebSocketStream<tokio_rustls::server::TlsStream<MobileIo>>;

const OFFER_DURATION: Duration = Duration::from_secs(180);
const HANDSHAKE_DURATION: Duration = Duration::from_secs(10);
const LIVE_OUTPUT_STALL_TIMEOUT: Duration = Duration::from_secs(20);
const STORE_SERVICE: &str = "com.polarealm.PolarStation.Mobile";
const RETAINED_CATALOGS: usize = 8;

#[derive(Serialize, Deserialize)]
struct StoredIdentity {
    seed: [u8; 32],
    authority: NodeTransportCa,
}

impl Drop for StoredIdentity {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.seed.zeroize();
    }
}

fn load_identity(host_id: &str) -> Result<StoredIdentity> {
    let store = PlatformCredentialStore;
    if let Some(bytes) = store.load(STORE_SERVICE, host_id)? {
        let identity = serde_json::from_str(&Zeroizing::new(bytes))?;
        return Ok(identity);
    }
    let mut seed = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(seed.as_mut());
    let signer = IdentityKeypair::from_seed_bytes(&seed);
    let identity = StoredIdentity {
        seed: *seed,
        authority: NodeTransportCa::generate(&signer.node_id().to_hex())?,
    };
    store.save(
        STORE_SERVICE,
        host_id,
        &Zeroizing::new(serde_json::to_string(&identity)?),
    )?;
    Ok(identity)
}

struct Invitation {
    id: Uuid,
    
    deadline: Instant,
    activate_by_ms: i64,
    authorization: MobileAuthorizationV1,
    attempts: AtomicU8,
    status: watch::Sender<MobileOwnerStatusV1>,
    decision: watch::Sender<Option<bool>>,
    canceled: watch::Sender<bool>,
}

enum EnrollmentSecret {
    Code(Zeroizing<String>),
    Qr(MobileQrInvitation),
}

struct RetainedCatalog {
    scope: String,
    source: (u64, u64, u64),
    snapshot: Arc<MobileCatalogSnapshotV1>,
}

struct PublishedMobileSession {
    row: MobileStationSessionV1,
    runtime_id: Option<String>,
    observed: Option<MobileObservedSessionV1>,
    original_agent_id: Option<String>,
}

impl PublishedMobileSession {
    fn matches(&self, target: &ExecutionTarget, reference: &str) -> bool {
        let key = &self.row.locator.session_key;
        &key.execution_target == target
            && (key.tmux_session_id == reference || self.runtime_id.as_deref() == Some(reference))
    }
}

#[derive(Default)]
struct CatalogHistory {
    revision: u64,
    retained: VecDeque<RetainedCatalog>,
}

struct ConversationWatch {
    changes: broadcast::Receiver<(String, String)>,
    endpoint: String,
    thread: String,
    grant_revision: u64,
    grant_id: String,
}

impl ConversationWatch {
    async fn changed(&mut self) {
        while let Ok((endpoint, thread)) = self.changes.recv().await {
            if self.endpoint == endpoint && self.thread == thread { break; }
        }
    }
}

enum MobileReply {
    #[cfg(feature = "codex-control")]
    Conversation(Value, ConversationWatch),
    Json(Value),
    Detail(Value, Box<DetailBinding>),
    Catalog(MobileCatalogResultV1),
}

#[derive(Clone)]
struct DetailBinding {
    session: TmuxSessionBinding,
    locator: MobileSessionLocatorV1,
    pane: Option<polar_station_session::SessionReference>,
    grant_id: String,
    grant_revision: u64,
}

#[derive(Clone)]
struct DetailHistory {
    token: Uuid,
    binding: DetailBinding,
    next: Option<MobileTerminalHistoryCursorV1>,
    last: Option<(u32, Vec<u8>)>,
    last_batch: Option<(terminal_wire::HistoryBatchRequest, Vec<u8>)>,
}

struct ResumableHistory {
    expires: Option<Instant>,
    certificate: String,
    detail: DetailHistory,
}

impl ResumableHistory {
    fn budget_bytes(&self) -> usize {
        4096 + self.detail.last.as_ref().map_or(0, |(_, data)| data.len())
            + self.detail.last_batch.as_ref().map_or(0, |(_, data)| data.len())
    }
}

// The terminal owns this binding. Files can only borrow it for the same grant.
struct LiveFileBinding {
    id: Uuid,
    offset: std::sync::atomic::AtomicU64,
    #[cfg(feature = "codex-control")]
    detail: DetailBinding,
    #[cfg(feature = "codex-control")]
    reference: SessionReference,
}

struct LiveTerminal {
    id: u64,
    files: Arc<LiveFileBinding>,
    output: mpsc::Receiver<Vec<u8>>,
    reader: tokio::task::JoinHandle<()>,
    control: Arc<Mutex<(tokio::net::unix::OwnedWriteHalf, TerminalSizeV1)>>,
    reference: polar_station_session::SessionReference,
    writable: bool,
    scroll_mode: MobileScrollMode,
}

impl Drop for LiveTerminal {
    fn drop(&mut self) {
        self.files.offset.store(u64::MAX, Ordering::Release);
        self.reader.abort();
    }
}

struct NoticeCacheEntry {
    key: String,
    expires: u64,
    body: Box<[u8]>,
}

pub(super) struct MobileAccess {
    #[cfg(feature = "tunnel-rtc")]
    rendezvous: OnceLock<polar_station_client::pairing_frames::rendezvous::Endpoint>,
    keyboards: tokio::sync::OnceCell<Arc<super::mobile_keyboards::Keyboards>>,
    bind_ip: IpAddr,
    port: u16,
    host: HostDescriptor,
    signer: IdentityKeypair,
    node_id: String,
    server_name: String,
    ca: NodeTransportCa,
    tls: TlsAcceptor,
    stores: MobileStores,
    state: OnceLock<Weak<AppState>>,
    invitation: Mutex<Option<Arc<Invitation>>>,
    history: Mutex<CatalogHistory>,
    live_files: Mutex<Vec<Weak<LiveFileBinding>>>,
    resumable_history: Mutex<VecDeque<ResumableHistory>>,
    
    
    inbox_history: Mutex<VecDeque<NoticeCacheEntry>>,
    inbox_waiters: tokio::sync::Semaphore,
    cursor_key: Zeroizing<[u8; 32]>,
    slots: Arc<Semaphore>,
    _advertisement: Option<DiscoveryAdvertisement>,
    revocations: broadcast::Sender<()>,
}

impl MobileAccess {
    pub(super) async fn open(
        bind_ip: IpAddr,
        database: MobileStores,
        host: &HostDescriptor,
    ) -> Result<(Arc<Self>, TcpListener)> {
        let host_id = host.host_id.clone();
        let identity = tokio::task::spawn_blocking(move || load_identity(&host_id)).await??;
        let (access,listener)=Self::open_with_identity(bind_ip, database, host, identity).await?;
        #[cfg(feature = "tunnel-rtc")]
        rendezvous::configure(&access).await;
        Ok((access,listener))
    }

    async fn open_with_identity(
        bind_ip: IpAddr,
        database: MobileStores,
        host: &HostDescriptor,
        identity: StoredIdentity,
    ) -> Result<(Arc<Self>, TcpListener)> {
        let signer = IdentityKeypair::from_seed_bytes(&identity.seed);
        let node_id = signer.node_id().to_hex();
        ensure!(
            identity.authority.node_id_hex() == node_id,
            "Station mobile CA identity mismatch"
        );
        let server_name = format!("polar-{}.local", &node_id[..16]);
        let (certificate, key) = identity
            .authority
            .issue_provider_server_cert(&server_name)?;
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from(
            identity.authority.cert_der().to_owned(),
        ))?;
        let crypto = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            crypto.clone(),
        )
        .build()?;
        let tls = rustls::ServerConfig::builder_with_provider(crypto)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![CertificateDer::from(certificate)], key.into())?;
        let listener = TcpListener::bind((bind_ip, if bind_ip.is_loopback() { 0 } else { MOBILE_SERVICE_PORT })).await?;
        let listener_address = listener.local_addr()?;
        let port = listener_address.port();
        let discovery = (!bind_ip.is_loopback())
            .then(|| {
                advertise(
                    MOBILE_WSS_SERVICE,
                    &node_id[..16],
                    &server_name,
                    listener_address,
                    &[("node_id", node_id.as_str())],
                )
            })
            .and_then(|result| result.map_err(|error| tracing::warn!(%error, "Station mobile discovery unavailable")).ok());
        let mut cursor_key = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(cursor_key.as_mut());
        Ok((
            Arc::new(Self {
                #[cfg(feature = "tunnel-rtc")]
                rendezvous: OnceLock::new(),
                keyboards: Default::default(),
                bind_ip,
                port,
                host: host.clone(),
                signer,
                node_id,
                server_name,
                ca: identity.authority.clone(),
                tls: TlsAcceptor::from(Arc::new(tls)),
                stores: database,
                state: OnceLock::new(),
                invitation: Mutex::new(None),
                history: Mutex::default(),
                live_files: Mutex::default(),
                resumable_history: Mutex::default(),
                
                
                inbox_history: Mutex::default(),
                inbox_waiters: tokio::sync::Semaphore::new(16),
                cursor_key,
                slots: Arc::new(Semaphore::new(16)),
                _advertisement: discovery,
                revocations: broadcast::channel(32).0,
            }),
            listener,
        ))
    }

    pub(super) fn attach(self: &Arc<Self>, state: Weak<AppState>) {
        if let Some(host) = state.upgrade() {
            let sink = self.snapshot_sink();
            host.inbox.attach_snapshot_sink(sink.clone());
            #[cfg(feature = "codex-control")]
            if let Some(codex) = &host.codex {
                let _ = codex.snapshot_sink.set(sink);
            }
        }
        let _ = self.state.set(state);
    }

    pub(super) async fn serve(self: Arc<Self>, listener: TcpListener) -> Result<()> {
        let mut connections = tokio::task::JoinSet::new();
        #[cfg(feature = "tunnel-rtc")]
        if self.rendezvous.get().is_some() {
            connections.spawn(rendezvous::run(self.clone(), None));
        }
        loop {
            tokio::select! {
                Some(_) = connections.join_next() => {}
                connection = listener.accept() => {
                    let (stream, _) = connection?;
                    let Ok(slot) = self.slots.clone().try_acquire_owned() else { continue };
                    let access = self.clone();
                    connections.spawn(async move {
                        let _slot = slot;
                        let _ = access.connection(stream).await;
                    });
                }
            }
        }
    }

    async fn connection(&self, stream: TcpStream) -> Result<()> {
        stream.set_nodelay(true)?;
        #[cfg(feature = "tunnel-io")]
        let stream: MobileIo = Box::new(stream);
        self.serve_over(stream, None).await
    }

    async fn serve_over(&self, stream: MobileIo, expected: Option<ActiveMobileGrant>) -> Result<()> {
        let stream = timeout(HANDSHAKE_DURATION, self.tls.accept(stream)).await??;
        let peer = stream
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|chain| chain.first())
            .context("missing Station mobile client certificate")?;
        let certificate = fingerprint(peer.as_ref());
        if let Some(binding) = &expected {
            ensure!(self.mobile_grant(&certificate).await.as_ref().ok() == Some(binding),
                "Station channel does not match the paired device");
        }
        let config = WebSocketConfig {
            max_message_size: Some(MOBILE_MAX_MESSAGE_BYTES),
            max_frame_size: Some(MOBILE_MAX_MESSAGE_BYTES),
            ..Default::default()
        };
        let ws = timeout(
            HANDSHAKE_DURATION,
            accept_hdr_async_with_config(stream, upgrade_mobile, Some(config)),
        )
        .await??;
        let mut detail = None;
        let result = self.mobile_messages(ws, &certificate, &mut detail, expected.as_ref()).await;
        if let Some(detail) = detail {
            self.remember_history(&certificate, &detail, Some(Instant::now() + Duration::from_secs(120))).await;
        }
        result
    }

    async fn remember_history(&self, certificate: &str, detail: &DetailHistory, expires: Option<Instant>) {
        if detail.last.is_none() {
            return;
        }
        let now = Instant::now();
        let mut retained = self.resumable_history.lock().await;
        retained.retain(|entry| entry.expires.is_none_or(|expires| expires > now) && entry.detail.token != detail.token);
        retained.push_back(ResumableHistory {
            expires, certificate: certificate.to_owned(), detail: detail.clone(),
        });
        while retained.len() > 32 || retained.iter().map(ResumableHistory::budget_bytes).sum::<usize>() > 512 * 1024 {
            retained.pop_front();
        }
    }

    async fn forget_history(&self, detail: &mut Option<DetailHistory>) {
        if let Some(previous) = detail.take() {
            self.resumable_history.lock().await.retain(|entry| entry.detail.token != previous.token);
        }
    }

    // Wait for the target and the peer concurrently. Keep any pipelined RPCs in wire
    // order. Session sends run separately so an accepted intent still records its receipt.
    async fn while_connected<T>(
        ws: &mut MobileSocket,
        pending: &mut VecDeque<Message>,
        operation: impl std::future::Future<Output = T>,
    ) -> Result<Option<T>> {
        tokio::pin!(operation);
        loop {
            tokio::select! {
                result = &mut operation => return Ok(Some(result)),
                frame = ws.next() => match frame.transpose()? {
                    None | Some(Message::Close(_)) => return Ok(None),
                    Some(Message::Ping(payload)) => {
                        timeout(HANDSHAKE_DURATION, ws.send(Message::Pong(payload))).await??;
                    }
                    Some(Message::Pong(_)) => {}
                    Some(frame) => {
                        ensure!(pending.len() < 8, "too many pipelined Station mobile requests");
                        pending.push_back(frame);
                    }
                }
            }
        }
    }

    async fn mobile_messages(
        &self,
        mut ws: MobileSocket,
        certificate: &str,
        detail: &mut Option<DetailHistory>,
        expected: Option<&ActiveMobileGrant>,
    ) -> Result<()> {
        let mut awaiting_activation = expected.is_some();
        let deadline = tokio::time::Instant::now() + HANDSHAKE_DURATION;
        let mut pending = VecDeque::new();
        #[cfg(unix)]
        let mut file_eligible = false;
        let mut terminal: Option<LiveTerminal> = None;
        #[cfg(feature = "codex-control")]
        let mut previous_head = Value::Null;
        let mut conversation_watch: Option<ConversationWatch> = None;
        let mut feeds = None;
        let mut keyboard_watch: Option<watch::Receiver<Arc<polar_station_client::keyboard::pack::Pack>>> = None;
        let mut terminal_revision = 0_u64;
        let mut revocations = self.revocations.subscribe();
        loop {
            let frame = tokio::select! {
                _ = tokio::time::sleep_until(deadline), if awaiting_activation => {
                    anyhow::bail!("Station channel activation timed out");
                }
                ready = mobile_feeds::Subscription::ready(&mut feeds) => {
                    ready?;
                    if let Some(frame) = feeds.as_mut().expect("active subscription").frame(self, certificate).await? {
                        timeout(HANDSHAKE_DURATION, ws.send(Message::Text(frame))).await??;
                    }
                    continue;
                }
                message=async {
                    if let Some(frame) = pending.pop_front() { Some(Ok(frame)) } else { ws.next().await }
                } => {
                    let Some(message) = message else { break };
                    message?
                }
                _=async {
                    if let Some(rx)=keyboard_watch.as_mut() { let _=rx.changed().await; }
                    else { std::future::pending::<()>().await; }
                }=>{
                    if self.mobile_grant(certificate).await.is_err(){break}
                    let pack=keyboard_watch.as_mut().unwrap().borrow_and_update().clone();
                    let event=json!({"version":MOBILE_VERSION,"kind":"keyboard.changed","pack":*pack});
                    timeout(HANDSHAKE_DURATION,ws.send(Message::Text(event.to_string()))).await??;
                    continue;
                }
                bytes=async {
                    match &mut terminal {
                        Some(terminal)=>terminal.output.recv().await,
                        None=>std::future::pending().await,
                    }
                } => {
                    if let Some(bytes) = bytes {
                        let live = terminal.as_mut().expect("active Terminal subscription");
                        let size = bytes.len() as u64;
                        let offset = live.files.offset.load(Ordering::Acquire);
                        let frame = terminal_wire::encode_output(live.id, 1, offset, &bytes)?;
                        live.files.offset.store(offset + size, Ordering::Release);
                        timeout(LIVE_OUTPUT_STALL_TIMEOUT, ws.send(Message::Binary(frame))).await??;
                        continue;
                    }
                    terminal = None;
                    timeout(HANDSHAKE_DURATION, ws.send(Message::Text(
                        json!({"version":MOBILE_VERSION,"kind":"terminal.retired"}).to_string()
                    ))).await??;
                    continue;
                }
                _=async {
                    match conversation_watch.as_mut() {
                        Some(watch) => watch.changed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    let watch = conversation_watch.take().expect("armed conversation watch");
                    let grant = self.mobile_grant(certificate).await.map_err(|_| anyhow::anyhow!("grant revoked"))?;
                    if grant.revision != watch.grant_revision || grant.grant_id != watch.grant_id { break; }
                    timeout(HANDSHAKE_DURATION, ws.send(Message::Text(
                        json!({"version":MOBILE_VERSION,"kind":"conversation.changed"}).to_string()
                    ))).await??;
                    continue;
                }
                _=revocations.recv() => {
                    let grants=self.stores.grants.clone();
                    let peer=certificate.to_owned();
                    if tokio::task::spawn_blocking(move||grants.lookup(&peer,now_ms())).await??.is_none() {
                        *detail = None;
                        self.resumable_history.lock().await.retain(|entry| entry.certificate != certificate);
                        if terminal.is_some() {
                            let _ = timeout(HANDSHAKE_DURATION, ws.send(Message::Text(
                                json!({"version":MOBILE_VERSION,"kind":"terminal.retired","reason":"grant_revoked"}).to_string()
                            ))).await;
                        }
                        let _=timeout(HANDSHAKE_DURATION,ws.close(None)).await;
                        break;
                    }
                    continue;
                }
                _=tokio::time::sleep(Duration::from_secs(30)) => {
                    timeout(HANDSHAKE_DURATION,ws.send(Message::Ping(Vec::new()))).await??;
                    continue;
                }
            };
            let json = match frame {
                Message::Binary(frame) => {
                    ensure!(!awaiting_activation, "Station channel requires activation");
                    #[cfg(unix)]
                    { file_eligible = false; }
                    if matches!(frame.first(), Some(&terminal_wire::DETAIL | &terminal_wire::DETAIL_AUTO | &terminal_wire::DETAIL_CLOSE)) {
                        conversation_watch = None;
                    }
                    let operation = self.compact_terminal(certificate, &mut terminal, detail, &frame);
                    let Some(response) = Self::while_connected(&mut ws, &mut pending, operation).await? else { break };
                    let bytes = match response {
                        Ok(reply) => reply,
                        Err(error) => {
                            let revoked = error.code == "grant_revoked";
                            let bytes = terminal_wire::encode_error(&error)?;
                            if revoked {
                                *detail = None;
                                self.resumable_history.lock().await.retain(|entry| entry.certificate != certificate);
                                timeout(HANDSHAKE_DURATION, ws.send(Message::Binary(bytes))).await??;
                                break;
                            }
                            bytes
                        }
                    };
                    timeout(HANDSHAKE_DURATION, ws.send(Message::Binary(bytes))).await??;
                    continue;
                }
                Message::Text(text) => text,
                Message::Ping(bytes) => {
                    ws.send(Message::Pong(bytes)).await?;
                    continue;
                }
                Message::Pong(_) => continue,
                Message::Close(_) => break,
                _ => anyhow::bail!("unsupported Station mobile frame"),
            };
            let request: MobileRpcRequestV1 = serde_json::from_str(&json)?;
            ensure!(
                request.version == MOBILE_VERSION
                    && request.request_id.len() <= 128
                    && !request.request_id.is_empty(),
                "invalid Station mobile request"
            );
            if let Some(grant) = expected {
                if awaiting_activation {
                    ensure!(request.method == MOBILE_ACTIVATE_METHOD, "Station channel requires activation");
                    let activation: MobileActivationV1 = serde_json::from_value(request.params.clone())?;
                    ensure!(activation.offer_id.to_string() == grant.grant_id
                        && self.mobile_grant(certificate).await.as_ref().ok() == Some(grant),
                        "Station channel pairing changed");
                } else {
                    ensure!(request.method != MOBILE_ACTIVATE_METHOD, "Station channel already activated");
                }
            }
            #[cfg(unix)]
            if request.method == polar_station_protocol::mobile_file_wire::MOBILE_FILE_METHOD {
                ensure!(file_eligible && pending.is_empty() && terminal.is_none() && detail.is_none()
                    && feeds.is_none() && keyboard_watch.is_none() && conversation_watch.is_none(),
                    "Files requires a dedicated activated connection");
                return Box::pin(self.file_connection(ws, certificate, request)).await;
            }
            let response = match request.method.as_str() {
                #[cfg(unix)]
                polar_station_protocol::mobile_file_wire::MOBILE_FILE_ATTACHMENTS_METHOD |
                polar_station_protocol::mobile_file_wire::MOBILE_FILE_LIVE_METHOD |
                polar_station_protocol::mobile_file_wire::MOBILE_FILE_REFERENCE_METHOD |
                polar_station_protocol::mobile_file_wire::MOBILE_FILE_HISTORY_METHOD |
                polar_station_protocol::mobile_file_wire::MOBILE_FILE_BROWSER_METHOD if file_eligible => {
                    Box::pin(self.file_query(certificate, &request)).await.map(MobileReply::Json)
                }
                MOBILE_FEEDS_METHOD => self.watch_feeds(certificate, &request, &mut feeds).await,
                MOBILE_KEYBOARD_METHOD => self.keyboard_request(
                    certificate, &request.params, &mut keyboard_watch,
                ).await.map(MobileReply::Json),
                MOBILE_TERMINAL_OPEN_METHOD => {
                    conversation_watch = None;
                    terminal = None;
                    terminal_revision = terminal_revision
                        .checked_add(1)
                        .context("Terminal subscriptions exhausted")?;
                    let opening = self.open_terminal(certificate, &request, terminal_revision, detail.as_ref().map(|detail| &detail.binding));
                    let Some(response) = Self::while_connected(&mut ws, &mut pending, opening).await? else { break };
                    match response {
                        Ok(live) => {
                            let size = live.control.lock().await.1;
                            let writable = live.writable;
                            let scroll_mode = live.scroll_mode;
                            let live_id = live.files.id;
                            terminal = Some(live);
                            let legacy = std::env::var_os("POLAR_STATION_MOBILE_KEYBOARD").is_some() && std::env::var_os("POLAR_STATION_KEYBOARDS").is_none();
                            let keyboard = if legacy && writable { mobile_keyboard_file().await } else { None };
                            Ok(MobileReply::Json(
                                json!({"live_id":live_id,"subscription_id":terminal_revision,"generation":1,"columns":size.columns,"rows":size.rows,"writable":writable,"extended_keys":true,"keyboard_packs":!legacy,"keyboard":keyboard,"scroll_mode":scroll_mode}),
                            ))
                        }
                        Err(error) => Err(error),
                    }
                }
                MOBILE_TERMINAL_CLOSE_METHOD => {
                    terminal = None;
                    Ok(MobileReply::Json(Value::Null))
                }
                MOBILE_TERMINAL_INPUT_METHOD if request.params["event"].get("scroll").is_some() =>
                    Err(ProtocolError::new("invalid_request", "Station scrolling uses a binary input frame", false)),
                MOBILE_TERMINAL_RESIZE_METHOD | MOBILE_TERMINAL_INPUT_METHOD => {
                    let operation = self.live_control(certificate, terminal.as_ref(), &request);
                    let Some(response) = Self::while_connected(&mut ws, &mut pending, operation).await? else { break };
                    response.map(MobileReply::Json)
                }
                MOBILE_OPEN_METHOD | MOBILE_SNAPSHOT_METHOD | MOBILE_SAVED_SNAPSHOT_METHOD | MOBILE_CONVERSATION_METHOD | MOBILE_RECEIPT_METHOD
                | MOBILE_INBOX_METHOD | MOBILE_INBOX_DETAIL_METHOD | MOBILE_NOTICE_CONVERSATION_METHOD | MOBILE_NOTICE_TERMINAL_METHOD => {
                    let read = self.dispatch(certificate, &request);
                    let Some(response) = Self::while_connected(&mut ws, &mut pending, read).await? else { break };
                    response
                }
                _ => self.dispatch(certificate, &request).await,
            };
            if awaiting_activation {
                ensure!(response.is_ok(), "Station channel activation rejected");
                awaiting_activation = false;
            }
            #[cfg(unix)]
            { file_eligible = request.method == MOBILE_ACTIVATE_METHOD && response.is_ok(); }
            let reply = match response {
                #[cfg(feature = "codex-control")]
                Ok(MobileReply::Conversation(mut value, watch)) => {
                    if value["unchanged"] != true {
                        let old = std::mem::replace(&mut previous_head, value.clone());
                        compact_conversation_head(&mut value, &old, request.params["if_fingerprint"].as_str());
                    }
                    conversation_watch = Some(watch);
                    MobileRpcResultV1::Result(value)
                }
                Ok(MobileReply::Json(result) | MobileReply::Detail(result, _)) => MobileRpcResultV1::Result(result),
                Ok(MobileReply::Catalog(catalog)) => {
                    let frame = catalog
                        .encode_binary(&request.request_id)
                        .context("Invalid Station catalog response")?;
                    timeout(HANDSHAKE_DURATION, ws.send(Message::Binary(frame))).await??;
                    continue;
                }
                Err(error) => MobileRpcResultV1::Error(error),
            };
            let revoked =
                matches!(&reply, MobileRpcResultV1::Error(error) if error.code == "grant_revoked");
            let wire = serde_json::to_string(&MobileRpcResponseV1 {
                version: MOBILE_VERSION,
                request_id: request.request_id,
                payload: reply,
            })?;
            ensure!(
                wire.len() <= MOBILE_MAX_MESSAGE_BYTES,
                "Station mobile response too large"
            );
            timeout(HANDSHAKE_DURATION, ws.send(Message::Text(wire))).await??;
            if revoked {
                *detail = None;
                self.resumable_history.lock().await.retain(|entry| entry.certificate != certificate);
                break;
            }
        }
        Ok(())
    }

    async fn compact_terminal(
        &self, certificate: &str, live: &mut Option<LiveTerminal>, detail: &mut Option<DetailHistory>,
        frame: &[u8],
    ) -> Result<Vec<u8>, ProtocolError> {
        let invalid = || ProtocolError::new("invalid_request", "Invalid Station terminal request", false);
        let (&tag, body) = frame.split_first().ok_or_else(invalid)?;
        if tag == terminal_wire::DETAIL_CLOSE && body.is_empty() {
            self.forget_history(detail).await;
            *live = None;
            return Ok(vec![terminal_wire::DETAIL_CLOSED]);
        }
        if matches!(tag, terminal_wire::DETAIL | terminal_wire::DETAIL_AUTO) {
            let input = terminal_wire::DetailRequest::decode(body, &self.node_id, tag == terminal_wire::DETAIL_AUTO).map_err(|_| invalid())?;
            let request = MobileRpcRequestV1 {
                version: MOBILE_VERSION, request_id: "detail".into(), method: MOBILE_OPEN_METHOD.into(),
                params: json!({"locator": input.locator, "screen": {"if_revision": input.if_revision, "conversation_first": input.conversation_first}}),
            };
            let MobileReply::Detail(mut reply, binding) = self.dispatch(certificate, &request).await? else {
                return Err(unavailable());
            };
            let resume = if let Some(token) = input.resume {
                let mut retained = self.resumable_history.lock().await;
                let now = Instant::now();
                retained.retain(|entry| entry.expires.is_none_or(|expires| expires > now));
                if detail.as_ref().is_some_and(|current| current.token == token && detail_binding_matches(&current.binding, &binding)) {
                    detail.take()
                } else {
                    let index = retained.iter().position(|entry| {
                        entry.certificate == certificate && entry.detail.token == token
                            && detail_binding_matches(&entry.detail.binding, &binding)
                    });
                    index.and_then(|index| retained.remove(index)).map(|entry| {
                        let mut restored = entry.detail;
                        // A concurrent connection can still be shutting down. Its
                        // old token must not overwrite the new connection's cursor.
                        restored.token = polar_identity::generation::new_uuid_v7();
                        restored
                    })
                }
            } else { None };
            let resumed = resume.is_some();
            let current = resume.unwrap_or(DetailHistory {
                token: polar_identity::generation::new_uuid_v7(), binding: *binding, next: None, last: None, last_batch: None,
            });
            if live.as_ref().is_some_and(|live| Some(&live.reference) != current.binding.pane.as_ref()) {
                *live = None;
            }
            reply["history_resume"] = json!(current.token);
            if let Some(pane) = &current.binding.pane {
                let identity = serde_json::to_vec(&(&current.binding.grant_id, current.binding.grant_revision, pane))
                    .map_err(|_| unavailable())?;
                reply["history_scope"] = json!(fingerprint(&identity));
            }
            if input.resume.is_some() && !resumed {
                reply["history_expired"] = json!(true);
            }
            self.forget_history(detail).await;
            self.remember_history(certificate, &current, None).await;
            *detail = Some(current);
            return terminal_wire::encode_detail_reply(reply).map_err(|_| unavailable());
        }

        let current = detail.as_mut().ok_or_else(history_expired)?;
        let state = self.state.get().and_then(Weak::upgrade).ok_or_else(unavailable)?;
        let grant = self.mobile_grant(certificate).await?;
        if grant.grant_id != current.binding.grant_id || grant.revision != current.binding.grant_revision {
            return Err(revoked());
        }
        let permission: MobileAuthorizationV1 = serde_json::from_str(&grant.authorization).map_err(|_| revoked())?;
        if !permission.validate() || !permission.read.contains(&current.binding.locator.session_key.execution_target) {
            return Err(denied());
        }
        let backend = Backend { state: state.as_ref().clone() };
        if tag == terminal_wire::HISTORY_BATCH {
            let request = terminal_wire::decode_history_batch_request(body).map_err(|_| invalid())?;
            if let Some((_, reply)) = current.last_batch.as_ref().filter(|(previous, _)| *previous == request) {
                let pane = current.binding.pane.as_ref().ok_or_else(history_expired)?;
                backend.panes().validate_mobile_terminal(pane).await?;
                return Ok(reply.clone());
            }
            let (first, count) = (request.page, request.count);
            let mut staged = current.clone();
            if let Some(checkpoint) = &request.checkpoint {
                let expected = staged.last.as_ref().and_then(|(page, _)| page.checked_add(1));
                if expected.is_none() {
                    staged.next = Some(checkpoint.clone());
                } else if expected != Some(first) || staged.next.as_ref() != Some(checkpoint) {
                    return Err(history_expired());
                }
            }
            let mut pages = Vec::with_capacity(usize::from(count));
            for index in 0..count {
                pages.push(serve_history(&backend, &mut staged, first + u32::from(index)).await?);
                if staged.next.is_none() { break; }
            }
            let reply = terminal_wire::encode_history_batch(&pages, staged.next.as_ref()).map_err(|_| unavailable())?;
            staged.last_batch = Some((request, reply.clone()));
            *current = staged;
            self.remember_history(certificate, current, None).await;
            return Ok(reply);
        }
        if tag == terminal_wire::HISTORY {
            let (page, digest) = terminal_wire::decode_history_request(body).map_err(|_| invalid())?;
            let reply = serve_history(&backend, current, page).await?;
            self.remember_history(certificate, current, None).await;
            return Ok(if digest.is_some_and(|digest| terminal_wire::history_digest(&reply) == digest) {
                vec![terminal_wire::HISTORY_UNCHANGED]
            } else { reply });
        }

        let input = terminal_wire::ScrollRequest::decode(tag, body).map_err(|_| invalid())?;
        let live = live.as_ref().ok_or_else(history_expired)?;
        let pane = current.binding.pane.as_ref().ok_or_else(history_expired)?;
        if &live.reference != pane || !live.writable || !permission.write.contains(&current.binding.locator.session_key.execution_target) {
            return Err(denied());
        }
        let event = MobileTerminalEventV1::Scroll {
            steps: input.steps, column: input.column, row: input.row, mode: input.mode,
        };
        let size = live.control.lock().await.1;
        if !(1..=size.columns).contains(&input.column) || !(1..=size.rows).contains(&input.row) {
            return Err(ProtocolError::new("invalid_input", "Invalid terminal scroll point", false));
        }
        let applied = apply_live_input(&backend, live, event).await?;
        if let MobileTerminalInputResultV1::ModeChanged(mode) = applied {
            return Ok(vec![terminal_wire::SCROLL_MODE, mode as u8]);
        }
        if matches!(applied, MobileTerminalInputResultV1::History) {
            if let Some(page) = input.page {
                let reply = serve_history(&backend, current, page).await?;
            self.remember_history(certificate, current, None).await;
            return Ok(reply);
            }
            Ok(vec![terminal_wire::SCROLL_HISTORY])
        } else {
            Ok(vec![terminal_wire::SCROLL_APPLIED])
        }
    }

    async fn keyboard_request(
        &self,
        certificate: &str,
        args: &Value,
        subscription: &mut Option<watch::Receiver<Arc<polar_station_client::keyboard::pack::Pack>>>,
    ) -> Result<Value, ProtocolError> {
        self.mobile_grant(certificate).await?;
        let store = self.keyboards.get_or_try_init(|| async {
            tokio::task::spawn_blocking(super::mobile_keyboards::Keyboards::open)
                .await.map_err(|_| unavailable())?
                .map(Arc::new).map_err(|_| unavailable())
        }).await?.clone();
        let watching = args["action"] == "watch";
        let receiver = watching.then(|| store.subscribe());
        let args = args.clone();
        let grants = self.stores.grants.clone();
        let peer = certificate.to_owned();
        let reply = tokio::task::spawn_blocking(move || {
            grants.lookup(&peer, now_ms()).map_err(|_| unavailable())?.ok_or_else(revoked)?;
            store.apply(&args).map_err(|error| {
                ProtocolError::new("keyboard_invalid", error.to_string(), false)
            })
        }).await.map_err(|_| unavailable())??;
        if watching { *subscription = receiver; }
        Ok(reply)
    }

    async fn mobile_grant(&self, certificate: &str) -> Result<ActiveMobileGrant, ProtocolError> {
        let grants = self.stores.grants.clone();
        let certificate = certificate.to_owned();
        tokio::task::spawn_blocking(move || grants.lookup(&certificate, now_ms()))
            .await.map_err(|_| unavailable())?.map_err(|_| unavailable())?.ok_or_else(revoked)
    }

    async fn live_control(&self, certificate: &str, terminal: Option<&LiveTerminal>, request: &MobileRpcRequestV1) -> Result<Value, ProtocolError> {
        let live = terminal.ok_or_else(unavailable)?;
        if !live.writable { return Err(denied()); }
        let grants = self.stores.grants.clone();
        let certificate = certificate.to_owned();
        let grant = tokio::task::spawn_blocking(move || grants.lookup(&certificate, now_ms()))
            .await.map_err(|_| unavailable())?.map_err(|_| unavailable())?.ok_or_else(revoked)?;
        let authorization: MobileAuthorizationV1 = serde_json::from_str(&grant.authorization).map_err(|_| unavailable())?;
        if !authorization.validate() || !authorization.write.iter().any(|target| target.as_str() == live.reference.target_id) { return Err(denied()); }
        if request.method == MOBILE_TERMINAL_RESIZE_METHOD {
            let input: MobileTerminalResizeV1 = params(request)?;
            if live.id != input.subscription_id || input.size.validate().is_err() { return Err(denied()); }
            let mut control = live.control.lock().await;
            if control.1 != input.size {
                crate::local_ipc::write_terminal_bridge_frame(&mut control.0, &TerminalBridgeFrameV1::Resize(input.size))
                    .await.map_err(|_| unavailable())?;
                control.1 = input.size;
            }
        } else {
            let input: MobileTerminalInputV1 = params(request)?;
            if live.id != input.subscription_id { return Err(denied()); }
            let state = self.state.get().and_then(Weak::upgrade).ok_or_else(unavailable)?;
            let backend = Backend { state: state.as_ref().clone() };
            return Ok(json!(apply_live_input(&backend, live, input.event).await?));
        }
        Ok(Value::Null)
    }

    async fn open_terminal(
        &self,
        certificate: &str,
        request: &MobileRpcRequestV1,
        id: u64,
        detail: Option<&DetailBinding>,
    ) -> Result<LiveTerminal, ProtocolError> {
        use crate::host::terminal_runtime::{serve_mobile_bridge, TerminalServices};
        use polar_station_protocol::{PaneContentBindingV1, TerminalBridgeHelloV1};
        let certificate = certificate.to_owned();
        let grants = self.stores.grants.clone();
        let grant = tokio::task::spawn_blocking(move || grants.lookup(&certificate, now_ms()))
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?
            .ok_or_else(revoked)?;
        let allowed: MobileAuthorizationV1 =
            serde_json::from_str(&grant.authorization).map_err(|_| unavailable())?;
        let detail = detail.ok_or_else(history_expired)?;
        if detail.grant_id != grant.grant_id || detail.grant_revision != grant.revision {
            return Err(revoked());
        }
        let locator = &detail.locator;
        let MobileTerminalOpenV1 { size } = params(request)?;
        let target = &locator.session_key.execution_target;
        if !allowed.validate()
            || !allowed.read.contains(target)
            || locator.host_node_id != self.node_id || size.validate().is_err()
        {
            return Err(denied());
        }
        let state = self
            .state
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(unavailable)?;
        let (mut row, session, revision, epoch) = self.selected_session(&state, locator).await?;
        if detail.session != session { return Err(history_expired()); }
        let reference = self.bind_input_pane(&state, &mut row, &session, revision, &epoch).await?;
        if detail.pane.as_ref().is_some_and(|bound| bound != &reference) {
            return Err(history_expired());
        }
        let bound_reference = row.input_pane().ok_or_else(unavailable)?.reference.clone();
        let writable = allowed.write.contains(target);
        let (serving, mobile) = tokio::net::UnixStream::pair().map_err(|_| unavailable())?;
        let (mut reading, writing) = mobile.into_split();
        let control = Arc::new(Mutex::new((writing, size)));
        let hello = TerminalBridgeHelloV1 {
            portable_binding_version: None,
            protocol_version: polar_station_protocol::PROTOCOL_VERSION,
            session_runtime_api_version: polar_station_protocol::SESSION_RUNTIME_API_VERSION,
            recovery_feedback: false,
            initial_content_generation: 1,
            consumer_id: format!("mobile-{}", polar_identity::generation::new_uuid_v7()),
            consumer_generation: 1,
            terminal_size: size,
            terminal_type: "xterm-256color".into(),
            locale: None,
            initial_binding: Some(PaneContentBindingV1 {
                execution_target: target.clone(),
                tmux_session_id: row.session_id.clone(),
                source: None,
            }),
        };
        let services = TerminalServices {
            workspace_name: None,
            targets: state.targets.clone(),
            ssh_connections: state.ssh_connections.clone(),
            session_lifecycle: state.session_lifecycle.clone(),
            sessions: state.sessions.clone(),
            terminal_consumers: state.terminal_consumers.clone(),
        };
        tokio::spawn(async move {
            if let Err(error) = serve_mobile_bridge(serving, services, hello, bound_reference, writable).await {
                tracing::debug!(%error, "Station mobile terminal detached");
            }
        });
        let (send, output) = mpsc::channel(16);
        let initial_control = control.clone();
        let reader = tokio::spawn(async move {
            let mut focused = false;
            while let Ok(Some(frame)) =
                crate::local_ipc::read_terminal_bridge_frame(&mut reading).await
            {
                match frame {
                    TerminalBridgeFrameV1::Output(bytes) => {
                        for chunk in bytes.chunks(MOBILE_TERMINAL_CHUNK) {
                            if send.send(chunk.to_vec()).await.is_err() {
                                return;
                            }
                        }
                    }
                    TerminalBridgeFrameV1::ControlStatus(status) if writable => {
                        use polar_station_protocol::TerminalControlPhaseV1 as Phase;
                        if status.phase == Phase::Observed {
                            if let Some(actual) = status.geometry {
                                tracing::debug!(subscription_id=id, columns=actual.window_columns,
                                    rows=actual.window_rows, "Mobile tmux window size confirmed");
                            }
                        } else if status.phase == Phase::Failed && status.geometry.is_none() {
                            // Do not keep feeding a clipped desktop viewport after
                            // the guarded claim and its bounded retry both failed.
                            tracing::warn!(subscription_id=id, "Mobile tmux size takeover failed");
                            break;
                        }
                    }
                    TerminalBridgeFrameV1::Status(status) if writable && !focused && status.lifecycle == polar_station_protocol::TerminalConsumerLifecycleV1::Ready => {
                        let mut control = initial_control.lock().await;
                        let size = control.1;
                        if crate::local_ipc::write_terminal_bridge_frame(&mut control.0, &TerminalBridgeFrameV1::Focus { focused: true, binding_generation: 1, size }).await.is_err() {
                            break;
                        }
                        focused = true;
                    }
                    TerminalBridgeFrameV1::Status(status)
                        if !matches!(
                            status.lifecycle,
                            polar_station_protocol::TerminalConsumerLifecycleV1::Connecting
                                | polar_station_protocol::TerminalConsumerLifecycleV1::Ready
                        ) =>
                    {
                        break
                    }
                    _ => {}
                }
            }
        });
        let scroll_mode = Backend { state: state.as_ref().clone() }
            .panes().mobile_terminal_scroll_mode(&reference).await.unwrap_or(MobileScrollMode::History);
        let files = Arc::new(LiveFileBinding {
            id: polar_identity::generation::new_uuid_v7(),
            offset: Default::default(),
            #[cfg(feature = "codex-control")]
            detail: detail.clone(),
            #[cfg(feature = "codex-control")]
            reference: reference.clone(),
        });
        let mut active = self.live_files.lock().await;
        active.retain(|binding| binding.strong_count() != 0);
        active.push(Arc::downgrade(&files));
        Ok(LiveTerminal {
            id,
            files,
            output,
            reader,
            control,
            reference,
            writable,
            scroll_mode,
        })
    }

    async fn dispatch(
        &self,
        certificate: &str,
        request: &MobileRpcRequestV1,
    ) -> Result<MobileReply, ProtocolError> {
        if request.method == MOBILE_ACTIVATE_METHOD {
            let grants = self.stores.grants.clone();
            let certificate = certificate.to_owned();
            let input: MobileActivationV1 = params(request)?;
            let id = input.offer_id;
            let grant = tokio::task::spawn_blocking(move || {
                grants.activate(&id.to_string(), &certificate, now_ms())
            })
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?
            .ok_or_else(revoked)?;
            if let Some(invite) = self
                .invitation
                .lock()
                .await
                .as_ref()
                .filter(|invite| invite.id == id)
            {
                invite
                    .status
                    .send_replace(MobileOwnerStatusV1::Activated { offer_id: id });
            }
            let activated = json!({
                "grant_id": grant.grant_id,
                "grant_revision": grant.revision,
                "expires_at_ms": grant.expires_at_ms,
                "addresses": pairing_addresses(self.bind_ip, self.port),
            });
            #[cfg(feature = "tunnel-rtc")]
            if let Some(endpoint) = self.rendezvous.get() {
                let mut reply = activated;
                reply["rendezvous"] = json!(endpoint.authority());
                return Ok(MobileReply::Json(reply));
            }
            return Ok(MobileReply::Json(activated));
        }
        let grant = self.mobile_grant(certificate).await?;
        let permission: MobileAuthorizationV1 =
            serde_json::from_str(&grant.authorization).map_err(|_| unavailable())?;
        if !permission.validate() {
            return Err(revoked());
        }
        if request.method == MOBILE_ADDRESSES_METHOD {
            return Ok(MobileReply::Json(json!(pairing_addresses(self.bind_ip, self.port))));
        }
        let state = self
            .state
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(unavailable)?;
        let backend = Backend {
            state: state.as_ref().clone(),
        };
        match request.method.as_str() {
            #[cfg(feature = "codex-control")]
            MOBILE_QUERY_ANSWER_METHOD => {
                let input: MobileQueryAnswerV1 = params(request)?;
                let locator = input.locator;
                let target = &locator.session_key.execution_target;
                if locator.host_node_id != self.node_id || !permission.read.contains(target)
                    || !permission.write.contains(target) { return Err(denied()); }
                let (entry, _, _, _) = self.selected_session(&state, &locator).await?;
                let binding = backend.original_codex_binding(&entry).await?;
                let service = state.codex.as_ref().ok_or_else(unavailable)?;
                service.answer_mobile_question(&binding, &input.token, &input.answers).await
                    .map_err(|code| ProtocolError::new(code, "Question expired or delivery unconfirmed", false))?;
                Ok(MobileReply::Json(json!("submitted")))
            }
            MOBILE_SAVED_SNAPSHOT_METHOD => {
                let result = self.read_saved_snapshot(&state, &permission.read, params(request)?).await?;
                let current = self.mobile_grant(certificate).await?;
                if current.grant_id != grant.grant_id || current.revision != grant.revision {
                    return Err(revoked());
                }
                Ok(MobileReply::Json(result))
            }
            MOBILE_LIST_METHOD => {
                self.list(&state, &grant, &permission.read, params(request)?, false)
                    .await
                    .map(MobileReply::Catalog)
            }
            MOBILE_DESKTOP_TABS_METHOD => self
                .desktop_tabs(&state, &permission.read, params(request)?)
                .await
                .map(MobileReply::Json),
            MOBILE_INBOX_METHOD => self
                .inbox(&state, &grant, &permission, params(request)?)
                .await
                .and_then(|page| serde_json::to_value(page).map_err(|_| unavailable()))
                .map(MobileReply::Json),
            MOBILE_INBOX_DETAIL_METHOD => {
                let input: MobileInboxDetailReadV1 = params(request)?;
                state.inbox.check_notice(&self.node_id,&input.id,
                    permission.read.iter().map(|t|t.as_str().to_owned()).collect()).await?;
                state.inbox.mobile_notice_detail(&self.node_id, input).await
                    .and_then(|page|serde_json::to_value(page).map_err(|_| unavailable()))
                    .map(MobileReply::Json)
            }
            #[cfg(feature = "codex-control")]
            MOBILE_NOTICE_CONVERSATION_METHOD | MOBILE_NOTICE_TERMINAL_METHOD | MOBILE_NOTICE_RESUME_METHOD | MOBILE_NOTICE_SEND_METHOD | MOBILE_NOTICE_RECEIPT_METHOD => {
                use polar_station_protocol::{CodexCommandV1, CodexResultV1, ControlCenterErrorV1};
                let failure = |e: ControlCenterErrorV1| {
                    let retryable = e.code != crate::host::codex_control::CodexControlService::HISTORY_MIGRATION_REQUIRED;
                    ProtocolError::new(e.code, e.message, retryable)
                };
                let id = request.params["id"].as_str().ok_or_else(unavailable)?;
                let (origin, target) = self.notice_origin(&state, id, &permission).await?;
                let writable = permission.write.contains(&target);
                let service = state.codex.as_ref().ok_or_else(unavailable)?;
                let current = self.mobile_grant(certificate).await?;
                if current.grant_id != grant.grant_id || current.revision != grant.revision { return Err(revoked()); }
                match request.method.as_str() {
                    MOBILE_NOTICE_CONVERSATION_METHOD => {
                        let input: MobileNoticeConversationV1 = params(request)?;
                        let head = input.before.is_none();
                        let watch = if head && input.watch {
                            let (endpoint, changes) = service.watch_original_endpoint(&origin.owner_host_id, &origin.endpoint_id)
                                .await.map_err(|code| ProtocolError::new(code, "Could not watch the original conversation.", true))?;
                            Some(ConversationWatch { changes, endpoint, thread: origin.thread_id.clone(),
                                grant_revision: grant.revision, grant_id: grant.grant_id.clone() })
                        } else { None };
                        let CodexResultV1::ThreadPage { page } = service.end_rpc("mobile-notice-reader", &origin.owner_host_id,
                            CodexCommandV1::ReadThreadPage { turn_id: None, endpoint_id: origin.endpoint_id, thread_id: origin.thread_id, before: input.before, watch: watch.is_some() })
                            .await.map_err(failure)? else { return Err(unavailable()); };
                        let current = self.mobile_grant(certificate).await?;
                        if current.grant_id != grant.grant_id || current.revision != grant.revision { return Err(revoked()); }
                        let mut value = conversation_projection(page, head, input.if_fingerprint.as_deref(), true)?;
                        if head { value["can_reply"] = json!(writable); }
                        Ok(match watch { Some(watch) => MobileReply::Conversation(value, watch), None => MobileReply::Json(value) })
                    }
                    MOBILE_NOTICE_SEND_METHOD | MOBILE_NOTICE_RECEIPT_METHOD => {
                        let scope = serde_json::to_vec(&(&origin.owner_host_id, &origin.endpoint_id, &origin.execution_target_id, &origin.thread_id)).map_err(|_| unavailable())?;
                        let principal = format!("station-mobile:{}:{}", grant.grant_id, fingerprint(&scope));
                        let command = if request.method == MOBILE_NOTICE_SEND_METHOD {
                            if !writable { return Err(denied()); }
                            let input: MobileNoticeSendV1 = params(request)?;
                            CodexCommandV1::SubmitThreadText { endpoint_id: origin.endpoint_id, thread_id: origin.thread_id,
                                intent_id: input.intent_id, text: input.text }
                        } else {
                            let input: MobileNoticeReceiptV1 = params(request)?;
                            CodexCommandV1::GetReceipt { intent_id: input.intent_id }
                        };
                        let result = service.end_rpc(&principal, &origin.owner_host_id, command).await.map_err(failure)?;
                        codex_submission_receipt(result).map(MobileReply::Json)
                    }
                    _ => {
                        let _: MobileNoticeActionV1 = params(request)?;
                        let resume = request.method == MOBILE_NOTICE_RESUME_METHOD;
                        if resume && !writable { return Err(denied()); }
                        let destination = service.notice_terminal(&origin, resume).await.map_err(failure)?;
                        let Some(published) = destination else {
                            return Ok(MobileReply::Json(json!({"closed":true,"can_resume":writable})));
                        };
                        let configured = state.targets.get(target.as_str()).ok_or_else(changed_session)?;
                        let (locator, _) = published_locator(&self.node_id, state.sessions.epoch(), &target,
                            configured.configuration_revision(), &published);
                        Ok(MobileReply::Json(json!({"locator":locator})))
                    }
                }
            }
            MOBILE_RECEIPT_METHOD => {
                let receipt: MobileSubmissionReceiptV1 = params(request)?;
                let target = &receipt.locator.session_key.execution_target;
                if receipt.locator.validate().is_err()
                    || receipt.locator.host_node_id != self.node_id
                    || !permission.read.contains(target)
                {
                    return Err(denied());
                }
                let principal = submission_principal(&grant, &receipt.locator);
                if let Some(state) = backend
                    .mobile_delivery_state(&principal, target.as_str(), &receipt.intent_id)
                    .await
                {
                    return Ok(MobileReply::Json(
                        json!({"state":state,"intent_id":receipt.intent_id}),
                    ));
                }
                #[cfg(feature = "codex-control")]
                if let Ok(polar_station_protocol::CodexResultV1::Receipt {
                    receipt: Some(saved),
                }) = self
                    .codex(
                        &state,
                        &principal,
                        polar_station_protocol::CodexCommandV1::GetReceipt {
                            intent_id: receipt.intent_id.clone(),
                        },
                    )
                    .await
                {
                    let status = if saved.status == polar_station_protocol::CodexSubmissionStatusV1::Rejected {
                        "failed_before_write"
                    } else if saved.clear_input {
                        "accepted"
                    } else {
                        "delivery_unknown"
                    };
                    return Ok(MobileReply::Json(
                        json!({"state":status,"intent_id":receipt.intent_id,"turn_id":saved.turn_id}),
                    ));
                }
                Ok(MobileReply::Json(
                    json!({"state":"delivery_unknown","intent_id":receipt.intent_id}),
                ))
            }
            MOBILE_OPEN_METHOD | MOBILE_SNAPSHOT_METHOD | MOBILE_SEND_METHOD | MOBILE_CONVERSATION_METHOD => {
                let started = Instant::now();
                let (locator, submission, screen_request, conversation) = match request.method.as_str() {
                    MOBILE_SEND_METHOD => {
                        let input: MobileSubmitV1 = params(request)?;
                        (input.locator.clone(), Some(input), None, None)
                    }
                    MOBILE_CONVERSATION_METHOD => {
                        let input: MobileConversationReadV1 = params(request)?;
                        (input.locator, None, None, Some((input.before, input.if_fingerprint, input.watch, input.turn_id)))
                    }
                    _ => {
                        let input: MobileSessionOpenV1 = params(request)?;
                        (input.locator, None, input.screen, None)
                    }
                };
                if locator.host_node_id != self.node_id
                    || !permission
                        .read
                        .contains(&locator.session_key.execution_target)
                {
                    return Err(denied());
                }
                let (mut entry, session, revision, epoch) = self.selected_session(&state, &locator).await?;
                if let Some((before, if_fingerprint, watch, turn)) = conversation {
                    let first_page = before.is_none();
                    #[cfg(not(feature = "codex-control"))]
                    { let _ = (before, if_fingerprint, first_page, watch, turn); return Err(unavailable()); }
                    #[cfg(feature = "codex-control")]
                    {
                        let binding = backend.original_codex_binding(&entry).await?;
                        let service = state.codex.as_ref().ok_or_else(unavailable)?;
                        let watch = (watch && first_page && turn.is_none()).then(|| ConversationWatch {
                            changes: service.subscribe_conversation_changes(), endpoint: binding.endpoint_id.clone(),
                            thread: binding.thread_id.clone(), grant_revision: grant.revision, grant_id: grant.grant_id.clone(),
                        });
                        let page = match turn.as_deref() {
                            Some(turn) => service.read_conversation_turn(&binding, turn, before).await,
                            None => service.read_conversation(&binding, before).await,
                        }.map_err(crate::host::codex_control::CodexControlService::conversation_read_error)?;
                        let (current_entry, current_session, current_revision, _) = self.selected_session(&state, &locator).await?;
                        if session != current_session || revision != current_revision || backend.original_codex_binding(&current_entry).await? != binding {
                            return Err(changed_session());
                        }
                        let current = self.mobile_grant(certificate).await?;
                        if current.grant_id != grant.grant_id || current.revision != grant.revision {
                            return Err(revoked());
                        }
                        let mut value = conversation_projection(page, first_page, if_fingerprint.as_deref(), turn.is_none())?;
                        tracing::info!(target: "polar_station_operation", component="Mobile", event="conversation_page_ready",
                            elapsed_ms=started.elapsed().as_millis() as u64, first_page);
                        if first_page {
                            value["can_reply"] = json!(permission.write.contains(&locator.session_key.execution_target));
                        }
                        if turn.is_some() {
                                value["binding_revision"] = json!(
                                    polar_station_runtime::services::codex_control::CodexControlService::conversation_revision(&binding)
                                        .map_err(|_| unavailable())?
                                );
                        }
                        if let Some(watch) = watch {
                            value["activity"] = json!(service.conversation_activity(&binding).await);
                            if permission.write.contains(&locator.session_key.execution_target) {
                                value["queries"] = json!(service.mobile_questions(&binding).await);
                            }
                            return Ok(MobileReply::Conversation(value, watch));
                        }
                        return Ok(MobileReply::Json(value));
                    }
                }
                let conversation_revision = backend.bound_conversation_revision(&entry).await;
                let conversation = conversation_revision.is_some();
                let require_conversation = screen_request.as_ref().is_some_and(|screen| screen.conversation_only);
                if require_conversation && !conversation {
                    return Err(ProtocolError::new("conversation_unavailable", "The original conversation is unavailable", false));
                }
                let conversation_only = conversation && request.method == MOBILE_OPEN_METHOD
                    && screen_request.as_ref().is_none_or(|screen| screen.conversation_first || screen.conversation_only);
                let pane = if conversation_only {
                    None
                } else {
                    Some(self.bind_input_pane(&state, &mut entry, &session, revision, &epoch).await?)
                };
                if request.method == MOBILE_SNAPSHOT_METHOD {
                    let pane = entry.input_pane().ok_or_else(unavailable)?;
                    let (raw, mode) = backend.panes().mobile_screen(&pane.reference, false).await?;
                    let mut screen = screen_snapshot(&raw);
                    screen["scroll_mode"] = json!(mode);
                    return Ok(MobileReply::Json(screen));
                }
                if let Some(send) = submission {
                    if !permission
                        .write
                        .contains(&send.locator.session_key.execution_target)
                    {
                        return Err(denied());
                    }
                    return self
                        .submit(&state, &backend, &grant, &entry, send)
                        .await
                        .map(MobileReply::Json);
                }
                let lifecycle = state.sessions.session_lifecycle(&locator.session_key).await.unwrap_or(SessionLifecycleV1::Ready);
                let mut row = session_summary_with_lifecycle(locator.clone(), &entry, lifecycle);
                row.target_label = state.session_targets(Some(&permission.read)).into_iter()
                    .find(|target| target.id == locator.session_key.execution_target)
                    .map(|target| target.display_name);
                row.preview = entry
                    .agent
                    .as_ref()
                    .and_then(|agent| agent.preview.as_deref())
                    .map(|text| bounded(text, 192));
                let terminal = conversation_only || entry.input_pane().is_some();
                let reply = terminal
                    && permission
                        .write
                        .contains(&locator.session_key.execution_target);
                let mut result = json!({"session":row,"capabilities":{"terminal":terminal,"reply":reply,"conversation":conversation},
                    "conversation_revision":conversation_revision});
                if let (Some(screen_request), Some(pane)) = (screen_request.as_ref(), entry.input_pane()) {
                    if !conversation_only {
                        match backend.panes().mobile_screen(&pane.reference, false).await {
                            Ok((raw, mode)) => {
                                let mut screen = screen_snapshot(&raw);
                                screen["scroll_mode"] = json!(mode);
                                result["scroll_mode"] = json!(mode);
                                if screen["revision"].as_str() != screen_request.if_revision.as_deref() {
                                    result["screen"] = screen;
                                }
                            }
                            Err(error) => result["screen_error"] = json!(error.message),
                        }
                    }
                }
                tracing::info!(target: "polar_station_operation", component="Mobile", event="session_detail_ready",
                    elapsed_ms=started.elapsed().as_millis() as u64, conversation_only);
                Ok(MobileReply::Detail(result, Box::new(DetailBinding {
                    locator, pane, session,
                    grant_id: grant.grant_id, grant_revision: grant.revision,
                })))
            }
            _ => Err(ProtocolError::new(
                "method_not_allowed",
                "Unknown Station mobile method",
                false,
            )),
        }
    }

    async fn inbox(
        &self,
        state: &AppState,
        grant: &ActiveMobileGrant,
        permission: &MobileAuthorizationV1,
        input: MobileInboxReadV1,
    ) -> Result<MobileInboxPageV1, ProtocolError> {
        let invalid = || ProtocolError::new("invalid_request","Invalid notification cursor",false);
        if input.history.is_some() || input.since.as_ref().is_some_and(|s| s.len() != 64 || input.before.is_some()) {
            return Err(invalid());
        }
        let _permit = self.inbox_waiters.try_acquire().map_err(|_| unavailable())?;
        let mut pages = self.inbox_history.lock().await;
        let now = now_ms().max(0) as u64;
        pages.retain(|entry| entry.expires > now);
        let revision = state.inbox.notice_revision().await?;
        let hosts = state.session_targets(Some(&permission.read));
        let scope = fingerprint(&serde_json::to_vec(&(&self.node_id,&grant.grant_id,grant.revision,&permission.read,revision,&hosts))
            .map_err(|_|unavailable())?);
        let before = input.before.as_ref().map(|p| {
            if p.created_at_ms > i64::MAX as u64 || p.created_at_ms.saturating_add(NOTICE_RETENTION_MS) <= now ||
                !p.matches_scope(&self.cursor_key,&scope) {
                return Err(invalid());
            }
            let key = p.id.strip_prefix(&self.node_id).and_then(|s|s.strip_prefix('/')).ok_or_else(invalid)?;
            let id = key.strip_prefix("terminal:").or_else(||key.strip_prefix("codex:")?.rsplit_once(':').map(|(_,id)|id)).ok_or_else(invalid)?;
            Ok((p.created_at_ms,id.to_owned()))
        }).transpose()?;
        let key = input.before.as_ref().map(|p|p.token.clone()).unwrap_or_else(||scope.clone());
        let unchanged = |mut page:MobileInboxPageV1| {
            if page.cursor.is_some() && page.cursor == input.since {
                page.items.clear();
                page.replace = false;
            }
            page
        };
        if let Some(entry) = pages.iter().find(|entry|entry.key==key) {
            return serde_json::from_slice(&entry.body).map(unchanged).map_err(|_| unavailable());
        }
        let targets = permission.read.iter().map(|t|t.as_str().to_owned()).collect();
        let (records,more,read_revision) = state.inbox.mobile_notice_page(targets,before).await?;
        if revision != read_revision { return Err(unavailable()); }
        let mut page = MobileInboxPageV1 {
            items:records.iter().map(|record|mobile_inbox_item(&[],record,&self.node_id,&hosts)).collect(),
            removed:Vec::new(),next:None,cursor:None,replace:true,
        };
        let body = loop {
            if more || page.items.len() < records.len() {
                let last = page.items.last().ok_or_else(unavailable)?;
                page.next = Some(MobileInboxPositionV1::issue(&self.cursor_key,&scope,last.created_at_ms,last.id.clone()));
            }
            if input.before.is_none() {
                page.cursor = Some(fingerprint(&serde_json::to_vec(&(&scope,&page.items)).map_err(|_|unavailable())?));
            }
            let encoded = serde_json::to_vec(&page).map_err(|_|unavailable())?;
            if encoded.len() <= 32*1024 { break encoded.into_boxed_slice(); }
            page.items.pop().ok_or_else(unavailable)?;
        };
        let expires = page.items.last().map_or(u64::MAX,|row|row.created_at_ms.saturating_add(NOTICE_RETENTION_MS));
        if pages.len() >= 8 { pages.pop_front(); }
        pages.push_back(NoticeCacheEntry{key,expires,body});
        Ok(unchanged(page))
    }

    async fn submit(
        &self,
        state: &AppState,
        backend: &Backend,
        grant: &ActiveMobileGrant,
        entry: &polar_station_session::SessionView,
        input: MobileSubmitV1,
    ) -> Result<Value, ProtocolError> {
        use polar_station_input::generic::{Destination, GenericDrafts, Submission};
        let principal = submission_principal(grant, &input.locator);
        let destination = if entry.kind == "codex_plane" {
            #[cfg(feature = "codex-control")]
            {
                Destination::from(backend.original_codex_binding(entry).await?)
            }
            #[cfg(not(feature = "codex-control"))]
            {
                return Err(unavailable());
            }
        } else {
            Destination::Terminal(
                entry
                    .input_pane()
                    .ok_or_else(unavailable)?
                    .reference
                    .clone(),
            )
        };
        let invalid = |reason: String| ProtocolError::new("input_unavailable", &reason, false);
        let mut draft = GenericDrafts::default();
        let view = draft
            .observe(
                "mobile".into(),
                "session".into(),
                "mobile-submission".into(),
                destination,
            )
            .map_err(invalid)?;
        let view = draft.edit(&view.lease, input.text).map_err(invalid)?;
        match draft
            .prepare(&view.lease, input.intent_id, true)
            .map_err(invalid)?
        {
            Submission::Terminal(request) => {
                let receipt = backend
                    .send(&principal, request)
                    .await
                    .map_err(|_| unavailable())?;
                Ok(json!({"state":receipt.state,"intent_id":receipt.intent_id}))
            }
            Submission::Codex { command, .. } => {
                #[cfg(feature = "codex-control")]
                {
                    codex_submission_receipt(self.codex(state, &principal, command).await?)
                }
                #[cfg(not(feature = "codex-control"))]
                {
                    let _ = (state, command);
                    Err(unavailable())
                }
            }
        }
    }

    #[cfg(feature = "codex-control")]
    async fn codex(
        &self,
        state: &AppState,
        principal: &str,
        command: polar_station_protocol::CodexCommandV1,
    ) -> Result<polar_station_protocol::CodexResultV1, ProtocolError> {
        let service = state.codex.as_ref().ok_or_else(unavailable)?;
        let request = polar_station_protocol::CodexRequestEnvelopeV1 {
            protocol_version: polar_station_protocol::PROTOCOL_VERSION,
            api: polar_station_protocol::CodexApiV1::CodexV1,
            request_id: polar_identity::generation::new_uuid_v7().to_string(),
            owner_host_id: self.host.host_id.clone(),
            command,
        };
        Ok(service.dispatch(principal, true, request).await.result)
    }

    async fn desktop_tabs(
        &self,
        state: &AppState,
        allowed: &BTreeSet<ExecutionTarget>,
        input: MobileDesktopTabsReadV1,
    ) -> Result<Value, ProtocolError> {
        use polar_station_protocol::{
            WorkspaceApiV1, WorkspaceCommandV1, WorkspaceRequestEnvelopeV1,
            WorkspaceResultV1, WorkspaceScopeV1, PROTOCOL_VERSION,
        };
        let offset = input.cursor.as_ref().map_or(0, |cursor| cursor.offset);
        let reply = state.frontends.relay_workspace(
            state.host.platform,
            WorkspaceRequestEnvelopeV1 {
                protocol_version: PROTOCOL_VERSION,
                api: WorkspaceApiV1::WorkspaceV1,
                request_id: polar_identity::generation::new_uuid_v7().to_string(),
                scope: WorkspaceScopeV1::Catalog,
                expected_catalog_revision: None,
                expected_workspace_revision: None,
                command: WorkspaceCommandV1::GetSessionTabs { offset },
            },
        ).await;
        let WorkspaceResultV1::SessionTabs { projection } = reply.result else {
            return Err(ProtocolError::new(
                "desktop_workspace_unavailable",
                "Open Polar Station on the desktop and try again",
                true,
            ));
        };
        if input.cursor.as_ref().is_some_and(|cursor| {
            cursor.revision != reply.revision || cursor.workspace_id != projection.workspace_id
        }) {
            return Err(ProtocolError::new("cursor_expired", "The desktop tabs changed. Reload the list", true));
        }
        if projection.tabs.len() > 12 || projection.next_offset.is_some_and(|next| next <= offset) {
            return Err(unavailable());
        }

        let feed = state.sessions.snapshot().await;
        let catalog = self.published_catalog(state, allowed, &feed).await;
        let mut rows = std::collections::BTreeMap::new();
        let mut tabs = Vec::new();
        for tab in projection.tabs {
            if tab.number == 0 || tab.bindings.len() > 9 { return Err(unavailable()); }
            let mut sessions = Vec::new();
            let mut redacted = false;
            for binding in &tab.bindings {
                if !allowed.contains(&binding.execution_target) {
                    redacted = true;
                    continue;
                }
                if binding.validate().is_err() { continue; }
                if let Some(entry) = mobile_tab_session(&catalog, binding) {
                    let key = entry.row.locator.session_key.clone();
                    if !sessions.contains(&key) { sessions.push(key.clone()); }
                    rows.entry(key).or_insert_with(|| entry.row.clone());
                }
            }
            tabs.push(MobileDesktopTabV1 {
                number: tab.number,
                title: if redacted { format!("Tab {}", tab.number) } else { bounded(&tab.title, 96) },
                current: tab.current,
                sessions,
            });
        }
        let page = MobileDesktopTabPageV1 {
            workspace_title: bounded(&projection.workspace_title, 96),
            tabs,
            rows: rows.into_values().collect(),
            next: projection.next_offset.map(|offset| MobileDesktopTabCursorV1 {
                offset, revision: reply.revision, workspace_id: projection.workspace_id,
            }),
        };
        serde_json::to_value(page).map_err(|_| unavailable())
    }

    async fn selected_terminal(
        &self, state: &AppState, locator: &MobileSessionLocatorV1,
    ) -> Result<(PublishedSession, u64, String), ProtocolError> {
        locator.validate().map_err(|_| changed_session())?;
        let key = &locator.session_key;
        let id = key.execution_target.as_str();
        let target = state.targets.get(id).ok_or_else(changed_session)?;
        let revision = target.configuration_revision();
        let selected = state.session_lifecycle.published_session(id, revision, &key.tmux_session_id).await;
        let Some(mut published) = selected else {
            if locator.observed.is_none() {
                if let Some(record) = state.session_lifecycle.record_for(id, &key.tmux_session_id).await {
                    if record.status == polar_station_workspace::SessionRecoveryStatus::Ended {
                        return Err(ProtocolError::new("session_ended", "The original Session ended", false));
                    }
                    return Err(ProtocolError::new("target_offline", "Original target is unavailable", true));
                }
            }
            return Err(changed_session());
        };
        let binding = published.binding.as_ref().ok_or_else(changed_session)?;
        let epoch = state.sessions.epoch();
        if let Some(observed) = &locator.observed {
            if published.fact.recovery_status.is_some() || observed.host_epoch != epoch || observed.target_revision != revision
                || observed.server_generation != fingerprint(binding.server_generation.as_bytes())
                || observed.session_created != binding.created_unix_seconds { return Err(changed_session()); }
        } else if published.fact.recovery_status.is_none() {
            return Err(changed_session());
        }
        state.session_lifecycle.confirm_publication(
            id, revision, &state.ssh_connections, std::slice::from_mut(&mut published),
        ).await;
        if !published.available || state.targets.get(id).is_none_or(|t| t.configuration_revision() != revision) {
            return Err(ProtocolError::new("target_offline", "Original target is unavailable", true));
        }
        Ok((published, revision, epoch.to_owned()))
    }

    async fn selected_session(
        &self, state: &AppState, locator: &MobileSessionLocatorV1,
    ) -> Result<(SessionView, TmuxSessionBinding, u64, String), ProtocolError> {
        let (published, revision, epoch) = self.selected_terminal(state, locator).await?;
        let binding = published.binding.as_ref().ok_or_else(changed_session)?;
        let entry = published_entry(&published, &[])?;
        #[cfg(feature = "codex-control")]
        let entry = super::session_management::with_agent_context(state, entry).await;
        Ok((entry, binding.clone(), revision, epoch))
    }

    async fn bind_input_pane(
        &self, state: &AppState, entry: &mut SessionView, expected: &TmuxSessionBinding, revision: u64, epoch: &str,
    ) -> Result<SessionReference, ProtocolError> {
        let (terminal_identity, pane) = self.observe_input_pane(state, &entry.target_id, expected, revision, epoch).await?;
        entry.panes.push(pane);
        Ok(terminal_identity)
    }

    async fn observe_input_pane(
        &self, state: &AppState, target_id: &str, expected: &TmuxSessionBinding, revision: u64, epoch: &str,
    ) -> Result<(SessionReference, PaneView), ProtocolError> {
        let target = state.targets.get(target_id).filter(|t| t.configuration_revision() == revision).ok_or_else(changed_session)?;
        let gate = target.operation_gate();
        let _guard = gate.read().await;
        let (actual, pane, generation) = state.panes().active_pane(&target,expected).await?;
        if &actual != expected || !pane.active || pane.dead || pane.pid.is_none_or(|pid| pid == 0)
            || state.targets.get(target_id).is_none_or(|t| t.configuration_revision() != revision) {
            return Err(changed_session());
        }
        let reference = SessionReference {
            source_host_id: self.host.host_id.clone(), host_epoch: epoch.to_owned(), target_id: target_id.to_owned(),
            target_revision: revision, server_generation: fingerprint(actual.server_generation.as_bytes()),
            session_id: actual.session_id, session_created: actual.created_unix_seconds, pane_id: pane.id.clone(),
            pane_incarnation: SessionReference::input_fingerprint(&pane.id, pane.pid, &generation, pane.active, actual.managed_marker.as_deref()),
        };
        let terminal_identity = SessionReference { pane_incarnation: pane_fingerprint(&pane, ""), ..reference.clone() };
        Ok((terminal_identity, PaneView { active: true, available: true, working_directory: pane.current_path, reference }))
    }

    async fn published_catalog(
        &self,
        state: &AppState,
        allowed: &BTreeSet<ExecutionTarget>,
        feed: &polar_station_protocol::SessionFeedSnapshotV1,
    ) -> Vec<PublishedMobileSession> {
        #[cfg(feature = "codex-control")]
        let agents = if let Some(codex) = &state.codex {
            codex.session_catalog(&mut []).await
        } else { Vec::new() };
        #[cfg(not(feature = "codex-control"))]
        let agents = Vec::new();
        let mut rows = Vec::new();
        for descriptor in state.session_targets(Some(allowed)) {
            let Some(target) = state.targets.get(descriptor.id.as_str()) else { continue };
            let target_revision = target.configuration_revision();
            let mut published = state.session_lifecycle.published_sessions(descriptor.id.as_str(), target_revision).await;
            state.session_lifecycle.confirm_publication(
                descriptor.id.as_str(), target_revision, &state.ssh_connections, &mut published,
            ).await;
            if state.targets.get(descriptor.id.as_str()).is_none_or(|t| t.configuration_revision() != target_revision) {
                continue;
            }
            rows.extend(published.into_iter().filter_map(|published| {
                let entry = published_entry(&published, &agents).ok()?;
                let (locator, observed) = published_locator(&self.node_id, &feed.epoch, &descriptor.id, target_revision, &published);
                locator.validate().ok()?;
                let runtime_id = published.binding.map(|binding| binding.session_id);
                let mut row = session_summary(locator, &entry, feed);
                row.target_label = Some(descriptor.display_name.clone());
                if !published.available {
                    row.lifecycle = SessionLifecycleV1::Unavailable;
                    row.status = "unavailable".into();
                }
                Some(PublishedMobileSession { row, runtime_id, observed, original_agent_id: entry.original_agent_id })
            }));
        }
        rows
    }

    async fn list(
        &self,
        state: &AppState,
        grant: &ActiveMobileGrant,
        allowed: &BTreeSet<ExecutionTarget>,
        input: MobileSessionCatalogReadV1,
        reuse_capture: bool,
    ) -> Result<MobileCatalogResultV1, ProtocolError> {
        let epoch = state.sessions.epoch();
        let scope = MobileSessionReadScope {
            host_node_id: &self.node_id,
            grant_id: &grant.grant_id,
            grant_revision: grant.revision,
            host_epoch: epoch,
            status_filter: input.status_filter.as_deref(),
            view: input.view.as_ref(),
        };
        let history_key = fingerprint(&serde_json::to_vec(&(epoch, allowed)).map_err(|_| unavailable())?);
        let mut history = self.history.lock().await;
        // Sample before reading any source. A commit during capture changes
        // the stamp and leaves the receivers armed for the next batch.
        let source = (state.sessions.revision().await, state.session_lifecycle.catalog_revision(),
            state.application_state.revision());
        let current = reuse_capture && history.retained.iter().rev()
            .find(|item|item.scope == history_key).is_some_and(|item|item.source == source);
        if input.page_cursor.is_none() && !current {
            let feed = state.sessions.snapshot().await;
            #[cfg(feature = "codex-control")]
            let completions = if let Some(codex) = &state.codex {
                codex.latest_success_by_thread().await.map_err(|_| unavailable())?
            } else {
                std::collections::BTreeMap::new()
            };
            #[cfg(not(feature = "codex-control"))]
            let completions = std::collections::BTreeMap::<(String, String), u64>::new();
            let mut rows: Vec<_> = self.published_catalog(state, allowed, &feed).await.into_iter()
                .map(|entry| {
                    let mut row = entry.row;
                    if row.kind == "codex_plane" {
                        row.completed_at_ms = entry.original_agent_id
                            .and_then(|thread| completions.get(&(row.locator.session_key.execution_target.to_string(), thread)).copied());
                    }
                    row
                }).collect();
            rows.sort_by(|a, b| a.locator.session_key.cmp(&b.locator.session_key));
            if history
                .retained
                .iter()
                .rev()
                .find(|item| item.scope == history_key)
                .is_none_or(|item| !item.snapshot.matches_rows(&rows))
            {
                history.revision = history.revision.checked_add(1).ok_or_else(unavailable)?;
                let snapshot = MobileCatalogSnapshotV1::new(history.revision, rows)
                    .map_err(|_| unavailable())?;
                history.retained.push_back(RetainedCatalog {
                    scope: history_key.clone(),
                    source,
                    snapshot: Arc::new(snapshot),
                });
                while history.retained.len() > RETAINED_CATALOGS {
                    history.retained.pop_front();
                }
            } else if let Some(item) = history.retained.iter_mut().rev().find(|item|item.scope == history_key) {
                item.source = source;
            }
        }
        let snapshots: Vec<_> = history
            .retained
            .iter()
            .filter(|item| item.scope == history_key)
            .map(|item| Arc::clone(&item.snapshot))
            .collect();
        drop(history);
        let page =
            MobileCatalogSnapshotV1::read(&snapshots, &input, &scope, allowed, &self.cursor_key)
                .map_err(|error| match error {
                    polar_station_protocol::MobileSessionCursorError::InvalidRequest => {
                        ProtocolError::new(
                            "invalid_request",
                            "Invalid Station catalog request",
                            false,
                        )
                    }
                    _ => ProtocolError::new(
                        "cursor_expired",
                        "Refresh the current Station catalog",
                        false,
                    ),
                })?;
        Ok(MobileCatalogResultV1 {
            host_node_id: self.node_id.clone(),
            host_label: self.host.host_name.clone(),
            page,
        })
    }

    async fn begin(
        self: &Arc<Self>,
        code: String,
        authorization: MobileAuthorizationV1,
    ) -> Result<MobileOwnerStatusV1> {
        let code = Zeroizing::new(code);
        ensure!(
            code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()),
            "Invalid pairing code"
        );
        let id = polar_identity::generation::new_uuid_v7();
        self.register_invitation(id, EnrollmentSecret::Code(code), authorization)
            .await
    }

    async fn register_invitation(
        self: &Arc<Self>,
        id: Uuid,
        secret: EnrollmentSecret,
        authorization: MobileAuthorizationV1,
    ) -> Result<MobileOwnerStatusV1> {
        let mut slot = self.invitation.lock().await;
        ensure!(
            slot.as_ref().is_none_or(|current| current.id != id),
            "Station invitation has already been registered"
        );
        let listener = TcpListener::bind((self.bind_ip, 0)).await?;
        let listener_address = listener.local_addr()?;
        let port = listener_address.port();
        let id_text = id.to_string();
        let advertisement = (!self.bind_ip.is_loopback())
            .then(|| {
                advertise(
                    MOBILE_PAIR_SERVICE,
                    &id_text[..12],
                    &self.server_name,
                    listener_address,
                    &[("offer_id", id_text.as_str())],
                )
            })
            .and_then(|result| result.map_err(|error| tracing::warn!(%error, "Station pairing discovery unavailable")).ok());
        let waiting = MobileOwnerStatusV1::Waiting {
            offer_id: id,
            addresses: pairing_addresses(self.bind_ip, port),
            service_port: self.port,
        };
        let (decision, _) = watch::channel(None);
        let invitation = Arc::new(Invitation {
            id,
            
            deadline: Instant::now() + OFFER_DURATION,
            activate_by_ms: now_ms().saturating_add(OFFER_DURATION.as_millis() as i64),
            authorization,
            attempts: AtomicU8::new(0),
            status: watch::channel(waiting.clone()).0,
            decision,
            canceled: watch::channel(false).0,
        });
        if let Some(old) = slot.replace(invitation.clone()) {
            self.cancel_pending(&old).await?;
        }
        drop(slot);
        let access = Arc::downgrade(self);
        tokio::spawn(async move {
            let _advertisement = advertisement;
            let mut canceled = invitation.canceled.subscribe();
            while invitation.attempts.load(Ordering::Relaxed) < 5 {
                let connection = tokio::select! {
                    _ = canceled.wait_for(|value| *value) => break,
                    next = tokio::time::timeout_at(invitation.deadline, listener.accept()) => next,
                };
                let Ok(Ok((stream, _))) = connection else {
                    break;
                };
                let Some(access) = access.upgrade() else {
                    break;
                };
                let enrolled = tokio::select! {
                    _ = canceled.wait_for(|value| *value) => break,
                    result = tokio::time::timeout_at(invitation.deadline, access.enroll(stream, &invitation, &secret)) => result,
                };
                if enrolled.is_ok_and(|result| result.is_ok()) {
                    break;
                }
                invitation.attempts.fetch_add(1, Ordering::Relaxed);
                if !matches!(
                    *invitation.status.borrow(),
                    MobileOwnerStatusV1::Waiting { .. }
                ) {
                    break;
                }
            }
            invitation.status.send_if_modified(|status| {
                if matches!(
                    status,
                    MobileOwnerStatusV1::Approved { .. } | MobileOwnerStatusV1::Activated { .. }
                ) {
                    return false;
                }
                *status = MobileOwnerStatusV1::Denied { offer_id: id };
                true
            });
        });
        Ok(waiting)
    }

    async fn cancel_pending(&self, invitation: &Invitation) -> Result<()> {
        invitation.canceled.send_replace(true);
        invitation.status.send_if_modified(|status| {
            if matches!(status, MobileOwnerStatusV1::Activated { .. }) {
                return false;
            }
            *status = MobileOwnerStatusV1::Denied {
                offer_id: invitation.id,
            };
            true
        });
        let grants = self.stores.grants.clone();
        let id = invitation.id.to_string();
        tokio::task::spawn_blocking(move || grants.cancel_pending(&id)).await??;
        Ok(())
    }

    async fn enroll(
        &self,
        mut stream: TcpStream,
        invitation: &Invitation,
        secret: &EnrollmentSecret,
    ) -> Result<()> {
        let mut channel = timeout(HANDSHAKE_DURATION, async {
            let hello: MobilePairHelloV1 = read_json(&mut stream).await?;
            ensure!(
                hello.version == MOBILE_VERSION && hello.offer_id == invitation.id,
                "invalid Station invitation"
            );
            let (share, exchange) = match secret {
                EnrollmentSecret::Code(code) => MobilePairingExchange::host(code, invitation.id)?,
                EnrollmentSecret::Qr(invite) => MobilePairingExchange::host_qr(invite)?,
            };
            let confirmation = exchange.finish(&hello.public_share)?;
            write_json(
                &mut stream,
                &MobilePairChallengeV1 {
                    public_share: share,
                    mac: confirmation.mac().to_vec(),
                },
            )
            .await?;
            let mac: Vec<u8> = read_json(&mut stream).await?;
            Ok::<_, anyhow::Error>(confirmation.confirm(&mac)?)
        })
        .await??;
        let application: MobileDeviceApplicationV1 =
            read_protected(&mut stream, &mut channel).await?;
        ensure!(
            !application.device_name.is_empty()
                && application.device_name.len() <= 96
                && !application.device_name.chars().any(char::is_control)
                && (12..=4096).contains(&application.csr_der.len()),
            "Invalid device claim"
        );
        let device = NodeId::from_hex(&application.device_node_id)?;
        ensure!(
            device.to_hex() == application.device_node_id,
            "Invalid mobile Node ID"
        );
        let mut offer = MobilePairHostOfferV1 {
            host_node_id: self.node_id.clone(),
            station_host_id: self.host.host_id.clone(),
            host_name: self.host.host_name.clone(),
            server_name: self.server_name.clone(),
            service_port: self.port,
            authority_pem: self.ca.cert_pem(),
            authorization: invitation.authorization.clone(),
            host_signature: String::new(),
        };
        offer.host_signature = self
            .signer
            .sign(&offer.consent_bytes(invitation.id, &channel.binding, &application, "host")?)
            .to_hex();
        write_protected(&mut stream, &mut channel, &offer).await?;
        let signature: String = read_protected(&mut stream, &mut channel).await?;
        NodeIdSignatureVerifier.verify_signature(
            &device,
            &offer.consent_bytes(invitation.id, &channel.binding, &application, "phone")?,
            &SignatureBytes::from_hex(&signature)?,
        )?;
        invitation
            .status
            .send_replace(MobileOwnerStatusV1::ApprovalRequired {
                offer_id: invitation.id,
                device_name: application.device_name.clone(),
                device_node_id: application.device_node_id.clone(),
            });
        let mut decision = invitation.decision.subscribe();
        ensure!(
            *decision.wait_for(Option::is_some).await? == Some(true),
            "Owner denied mobile pairing"
        );
        let csr = RealmCertificateSigningRequest::from_der(application.csr_der.clone());
        let certificate = self.ca.sign_csr(
            csr.csr_der(),
            &application.device_node_id,
            PlaneCertRole::Member,
        )?;
        let leaf = CertificateDer::from_pem_slice(certificate.cert_pem.as_bytes())?;
        let grants = self.stores.grants.clone();
        let record = MobileGrantRecord {
            offer_id: invitation.id.to_string(),
            device_node_id: application.device_node_id,
            certificate_fingerprint: fingerprint(leaf.as_ref()),
            authorization: serde_json::to_string(&offer.authorization)?,
            consent: json!({"host_signature": offer.host_signature, "device_signature": signature, "device_name": application.device_name})
                .to_string(),
            activate_by_ms: invitation.activate_by_ms,
            expires_at_ms: now_ms().saturating_add(90 * 24 * 60 * 60 * 1000),
        };
        // Serialize preparing a grant with owner cancellation. Once started,
        // the blocking write and any subsequent cancellation use one DB writer.
        let slot = self.invitation.lock().await;
        ensure!(
            slot.as_ref()
                .is_some_and(|current| current.id == invitation.id)
                && !*invitation.canceled.borrow(),
            "Station mobile invitation canceled"
        );
        ensure!(
            tokio::task::spawn_blocking(move || grants.prepare(record, now_ms())).await??,
            "Station mobile invitation expired"
        );
        invitation
            .status
            .send_replace(MobileOwnerStatusV1::Approved {
                offer_id: invitation.id,
            });
        drop(slot);
        write_protected(
            &mut stream,
            &mut channel,
            &MobilePairInstallV1 {
                client_certificate_pem: certificate.cert_pem,
            },
        )
        .await?;
        Ok(())
    }
}

pub(super) async fn owner_request(
    state: &AppState,
    req: LocalExtensionRequestV1,
) -> LocalExtensionResponseV1 {
    let result = async {
        let access = state
            .mobile_access
            .as_ref()
            .context("Enable network discovery on this Station Host")?;
        ensure!(
            req.version == MOBILE_VERSION,
            "Unsupported mobile owner command"
        );
        let command = serde_json::from_value::<MobileOwnerRequestV1>(req.payload.clone())?;
        match command {
            MobileOwnerRequestV1::Begin { code } => {
                access
                    .begin(code, mobile_default_authorization(state))
                    .await
            }
            MobileOwnerRequestV1::BeginQr { invitation } => {
                let invitation = MobileQrInvitation::parse(&Zeroizing::new(invitation))?;
                access
                    .register_invitation(
                        invitation.offer_id(),
                        EnrollmentSecret::Qr(invitation),
                        mobile_default_authorization(state),
                    )
                    .await
            }
            MobileOwnerRequestV1::Status { offer_id }
            | MobileOwnerRequestV1::Wait { offer_id, .. }
            | MobileOwnerRequestV1::Decide { offer_id, .. }
            | MobileOwnerRequestV1::Cancel { offer_id } => {
                let slot = access.invitation.lock().await;
                let current = slot
                    .as_ref()
                    .filter(|invite| invite.id == offer_id)
                    .context("Unknown Station offer")?;
                if matches!(
                    command,
                    MobileOwnerRequestV1::Cancel { .. }
                        | MobileOwnerRequestV1::Decide { allow: false, .. }
                ) {
                    access.cancel_pending(current).await?;
                    return Ok(current.status.borrow().clone());
                }
                if matches!(command, MobileOwnerRequestV1::Decide { allow: true, .. }) {
                    ensure!(
                        Instant::now() < current.deadline
                            && matches!(
                                *current.status.borrow(),
                                MobileOwnerStatusV1::ApprovalRequired { .. }
                            ),
                        "Device approval is not ready"
                    );
                    current.decision.send_if_modified(|value| {
                        if value.is_some() {
                            return false;
                        }
                        *value = Some(true);
                        true
                    });
                }
                let deadline = current.deadline;
                let mut status = current.status.subscribe();
                drop(slot);
                if let MobileOwnerRequestV1::Wait { after, .. } = command {
                    let wait_until = deadline.min(Instant::now() + Duration::from_secs(20));
                    let _ = tokio::time::timeout_at(
                        wait_until,
                        status.wait_for(|value| *value != after),
                    )
                    .await;
                }
                let latest = status.borrow().clone();
                if Instant::now() >= deadline
                    && !matches!(latest, MobileOwnerStatusV1::Activated { .. })
                {
                    return Ok(MobileOwnerStatusV1::Denied { offer_id });
                }
                Ok(latest)
            }
            MobileOwnerRequestV1::Revoke { grant_id } => {
                let grants = access.stores.grants.clone();
                tokio::task::spawn_blocking(move || grants.revoke(&grant_id.to_string())).await??;
                let _ = access.revocations.send(());
                Ok(MobileOwnerStatusV1::Revoked)
            }
        }
    }
    .await;
    LocalExtensionResponseV1::for_request(
        &req,
        match result {
            Ok(status) => LocalExtensionResultV1::Success {
                payload: json!(status),
            },
            Err(error) => LocalExtensionResultV1::Rejected {
                error: ProtocolError::new("mobile_owner_command_failed", error.to_string(), false),
            },
        },
    )
}

fn mobile_default_authorization(state: &AppState) -> MobileAuthorizationV1 {
    let targets: BTreeSet<_> = state
        .targets
        .descriptors()
        .into_iter()
        .map(|target| target.id)
        .collect();
    MobileAuthorizationV1 {
        read: targets.clone(),
        write: targets,
    }
}

fn mobile_tab_session<'a>(
    catalog: &'a [PublishedMobileSession],
    binding: &SessionKeyV1,
) -> Option<&'a PublishedMobileSession> {
    let mut candidates = catalog.iter().filter(|row| row.matches(&binding.execution_target, &binding.tmux_session_id));
    let row = candidates.next()?;
    candidates.next().is_none().then_some(row)
}

fn changed_session() -> ProtocolError {
    ProtocolError::new("target_changed", "The original Station Session changed", false)
}

#[cfg(feature = "codex-control")]
impl MobileAccess {
    async fn notice_origin(
        &self, state: &AppState, id: &str, permission: &MobileAuthorizationV1,
    ) -> Result<(polar_station_inbox::CodexCompletionOrigin, ExecutionTarget), ProtocolError> {
        let targets = permission.read.iter().map(|t| t.as_str().to_owned()).collect();
        state.inbox.check_notice(&self.node_id, id, targets).await?;
        let origin = state.inbox.mobile_codex_completion(&self.node_id, id).await?.origin;
        let target = ExecutionTarget::new(&origin.execution_target_id).map_err(|_| changed_session())?;
        if !permission.read.contains(&target) { return Err(denied()); }
        state.codex.as_ref().ok_or_else(unavailable)?.check_notice_origin(&origin).await
            .map_err(|e| ProtocolError::new(e.code, e.message, true))?;
        Ok((origin, target))
    }
}

#[cfg(feature = "codex-control")]
fn conversation_projection(
    page: polar_station_session::ConversationPage, head: bool, previous: Option<&str>, mark_files: bool,
) -> Result<Value, ProtocolError> {
    let mut value = serde_json::to_value(page).map_err(|_| unavailable())?;
    #[cfg(unix)]
    if mark_files { reference::mark_file_hits(&mut value); }
    #[cfg(not(unix))]
    let _ = mark_files;
    // Cached heads must be refreshed when the Host adds new link ranges.
    if head {
        let version = fingerprint(&serde_json::to_vec(&value).map_err(|_| unavailable())?);
        if Some(version.as_str()) == previous {
            value["parts"] = json!([]);
            value["next"] = Value::Null;
            value["unchanged"] = json!(true);
        }
        value["fingerprint"] = json!(version);
    }
    Ok(value)
}

#[cfg(feature = "codex-control")]
fn codex_submission_receipt(result: polar_station_protocol::CodexResultV1) -> Result<Value, ProtocolError> {
    let polar_station_protocol::CodexResultV1::Receipt { receipt: Some(receipt) } = result else { return Err(unavailable()); };
    let status = if receipt.status == polar_station_protocol::CodexSubmissionStatusV1::Rejected {
        "failed_before_write"
    } else if receipt.clear_input { "accepted" } else { "delivery_unknown" };
    Ok(json!({"state":status,"intent_id":receipt.intent_id,"turn_id":receipt.turn_id}))
}

fn published_locator(host: &str, epoch: &str, target: &ExecutionTarget, revision: u64, published: &PublishedSession)
    -> (MobileSessionLocatorV1, Option<MobileObservedSessionV1>) {
    let observed = published.binding.as_ref().map(|b| MobileObservedSessionV1 {
        host_epoch: epoch.into(), target_revision: revision, server_generation: fingerprint(b.server_generation.as_bytes()),
        session_created: b.created_unix_seconds,
    });
    (MobileSessionLocatorV1 { host_node_id: host.into(), session_key: SessionKeyV1 {
        execution_target: target.clone(), tmux_session_id: published.fact.identity.tmux_session_id.to_string(),
    }, observed: if published.fact.recovery_status.is_none() { observed.clone() } else { None } }, observed)
}

fn published_entry(published: &PublishedSession, agents: &[polar_station_protocol::AgentSessionCatalogRowV1]) -> Result<SessionView, ProtocolError> {
    let fact = &published.fact;
    let target = fact.identity.execution_target_id.as_str();
    let reference = fact.identity.tmux_session_id.as_str();
    let runtime = published.binding.as_ref().map_or(reference, |b| b.session_id.as_str());
    let managed = fact.recovery_status.map(|_| reference.to_owned());
    Ok(SessionView {
        agent: agent_context_for_session(agents, target, runtime, managed.as_deref(), fact.original_agent_id.as_deref()),
        target_id: target.into(), session_id: runtime.into(), managed_reference: managed,
        name: fact.display_name.clone(), kind: serde_json::to_value(fact.session_kind).map_err(|_| unavailable())?.as_str().ok_or_else(unavailable)?.into(),
        original_agent_id: fact.original_agent_id.clone(), summary: Vec::new(), panes: Vec::new(),
    })
}

fn session_summary(
    locator: MobileSessionLocatorV1,
    entry: &polar_station_session::SessionView,
    feed: &polar_station_protocol::SessionFeedSnapshotV1,
) -> MobileStationSessionV1 {
    let lifecycle = feed
        .sessions
        .iter()
        .find(|session| session.key == locator.session_key)
        .map(|session| session.lifecycle)
        .unwrap_or(SessionLifecycleV1::Ready);
    session_summary_with_lifecycle(locator, entry, lifecycle)
}

fn session_summary_with_lifecycle(
    locator: MobileSessionLocatorV1, entry: &SessionView, lifecycle: SessionLifecycleV1,
) -> MobileStationSessionV1 {
    let default_status = if matches!(lifecycle, SessionLifecycleV1::Ready) {
        "ready"
    } else {
        "unavailable"
    };
    MobileStationSessionV1 {
        target_label: None,
        locator,
        lifecycle,
        kind: entry.kind.clone(),
        title: bounded(entry.display_title(), 96),
        preview: None,
        completed_at_ms: None,
        status: entry
            .agent
            .as_ref()
            .map(|agent| bounded(&agent.status, 64))
            .unwrap_or_else(|| default_status.into()),
        updated_at_ms: entry
            .agent
            .as_ref()
            .and_then(|agent| agent.updated_at)
            .and_then(|time| u64::try_from(time).ok())
            .and_then(|time| time.checked_mul(1000)),
        project: entry.agent.as_ref()
            .and_then(|agent| agent.project_directory.as_deref())
            .and_then(|directory| {
                let title = std::path::Path::new(directory).file_name()?.to_str()?;
                let digest = Sha256::digest(directory.as_bytes());
                let mut bytes = [0; 8];
                bytes.copy_from_slice(&digest[..8]);
                Some(polar_station_protocol::MobileSessionProjectV1 {
                    key: u64::from_be_bytes(bytes),
                    title: bounded(title, 64),
                })
            }),
    }
}

fn mobile_inbox_item(
    catalog: &[PublishedMobileSession], notice: &MobileInboxRecord, host: &str, hosts: &[ExecutionTargetDescriptor],
) -> MobileInboxItemV1 {
    let record = &notice.row;
    let entry = record.session.as_ref().and_then(|key| {
        if key.execution_target.as_str() != record.execution_target_id {
            return None;
        }
        let mut candidates = catalog.iter().filter(|session| session.matches(&key.execution_target, &key.tmux_session_id));
        let entry = candidates.next().filter(|_| candidates.next().is_none())?;
        let original = if record.source == "codex" {
            entry.original_agent_id.as_deref() == Some(record.title.as_str())
        } else if let Some(instance) = &notice.terminal_instance {
            entry.observed.as_ref().is_some_and(|observed| {
                terminal_notice_instance(&record.execution_target_id, &key.tmux_session_id,
                    &observed.server_generation, observed.session_created) == *instance
            })
        } else {
            entry.observed.as_ref().is_none_or(|observed| {
                u64::try_from(observed.session_created)
                    .is_ok_and(|time| time.saturating_mul(1000) <= record.created_at_ms)
            })
        };
        original.then_some(entry)
    });
    let title = entry.map_or_else(
        || if record.source == "codex" { notice.saved_title.as_deref().unwrap_or("Codex") } else { record.title.as_str() },
        |entry| entry.row.title.as_str(),
    );
    let locator = entry.filter(|entry| entry.row.lifecycle != SessionLifecycleV1::Unavailable)
        .map(|entry| entry.row.locator.clone());
    let status = match record.task_status.as_str() {
        "review_ready" | "reviewready" => Some("Ready for Review"),
        "needs_attention" | "needsattention" => Some("Needs Attention"),
        "waiting_approval" | "approvalrequired" | "permissionrequired" => Some("Needs Approval"),
        "waiting_input" | "decisionrequired" => Some("Needs Input"),
        "failed" => Some("Failed"),
        "interrupted" => Some("Interrupted"),
        _ => None,
    };
    MobileInboxItemV1 {
        execution_target_id: record.execution_target_id.clone(),
        target_label: hosts.iter().find(|t| t.id.as_str() == record.execution_target_id)
            .map(|t| t.display_name.clone()),
        id: format!("{host}/{}", record.id),
        title: bounded(title, 192), summary: bounded(&record.summary, 192),
        turn_id: notice.turn_id.clone(), session_ended: false,
        created_at_ms: record.created_at_ms, locator, status: status.map(str::to_owned),
        group_id: notice.notice_count.map(|_| format!("{host}/{}", notice.group_id)),
        notice_count: notice.notice_count,
    }
}

fn bounded(value: &str, max: usize) -> String {
    let mut size = value.len().min(max);
    while !value.is_char_boundary(size) {
        size -= 1;
    }
    value[..size].to_owned()
}

fn history_expired() -> ProtocolError {
    ProtocolError::new("cursor_expired", "Reload terminal history", true)
}

fn detail_binding_matches(left: &DetailBinding, right: &DetailBinding) -> bool {
    left.grant_id == right.grant_id && left.grant_revision == right.grant_revision
        && left.locator == right.locator && left.session == right.session && left.pane == right.pane
}

/// Only an explicitly configured file is offered to authenticated writers.
/// Strip comments and reject unrelated TOML before sending the layout.
async fn mobile_keyboard_file() -> Option<String> {
    let path = std::env::var_os("POLAR_STATION_MOBILE_KEYBOARD")?;
    let metadata = tokio::fs::metadata(&path).await.ok()?;
    if !metadata.is_file() || metadata.len() > 32768 { return None; }
    let source = tokio::fs::read_to_string(path).await.ok()?;
    let value: toml::Table = toml::from_str(&source).ok()?;
    if value.get("version")?.as_integer()? != 1 || value.get("toolbar")?.get("rows")?.as_array()?.is_empty()
        || value.keys().any(|k| !matches!(k.as_str(),"version"|"toolbar"|"panels"|"keys"|"scroll"|"landscape"|"portrait")) {
        return None;
    }
    toml::to_string(&value).ok()
}

async fn apply_live_input(
    backend: &Backend, live: &LiveTerminal, event: MobileTerminalEventV1,
) -> Result<MobileTerminalInputResultV1, ProtocolError> {
    let disposition = backend.panes().mobile_terminal_input(&live.reference, event).await?;
    if matches!(disposition, MobileTerminalInputResultV1::Accepted | MobileTerminalInputResultV1::Application) {
        let mut control = live.control.lock().await;
        let size = control.1;
        let focus = TerminalBridgeFrameV1::Focus { focused: true, binding_generation: 1, size };
        if let Err(error) = crate::local_ipc::write_terminal_bridge_frame(&mut control.0, &focus).await {
            tracing::debug!(%error, "Could not refresh mobile terminal focus");
        }
    }
    Ok(disposition)
}

async fn serve_history(
    backend: &Backend, current: &mut DetailHistory, page: u32,
) -> Result<Vec<u8>, ProtocolError> {
    let pane = current.binding.pane.as_ref().ok_or_else(history_expired)?;
    if let Some((last, wire)) = &current.last {
        if page == *last {
            backend.panes().validate_mobile_terminal(pane).await?;
            return Ok(wire.clone());
        }
        if last.checked_add(1) != Some(page) || current.next.is_none() {
            return Err(history_expired());
        }
    } else if page != 0 && current.next.is_none() {
        return Err(history_expired());
    }
    let offset = current.next.as_ref().map_or(0, |cursor| cursor.offset);
    let (size, text) = backend.panes().mobile_history(pane, offset).await?;
    let scope = format!("{}:{}:{}:{}:{}:{}", pane.host_epoch, pane.target_id,
                        pane.server_generation, pane.session_id, pane.session_created, pane.pane_id);
    let (text, next) = history_page(size, &text, current.next.as_ref(), &scope)?;
    let reply = terminal_wire::HistoryReply { page, more: next.is_some(), text }
        .encode().map_err(|_| unavailable())?;
    current.next = next;
    current.last = Some((page, reply.clone()));
    Ok(reply)
}

fn history_page(
    size: u32, text: &str, before: Option<&MobileTerminalHistoryCursorV1>, scope: &str,
) -> Result<(String, Option<MobileTerminalHistoryCursorV1>), ProtocolError> {
    let line_anchor = |line: &str| fingerprint(format!("{scope}\0{line}").as_bytes());
    let mut lines = text.lines().rev();
    let offset = if let Some(cursor) = before {
        if lines.next().is_none_or(|line| line_anchor(line) != cursor.anchor) {
            return Err(ProtocolError::new("cursor_expired", "Terminal history changed. Reload from the latest output.", true));
        }
        cursor.offset
    } else { 0 };
    let mut page = Vec::new();
    let mut remaining = MOBILE_TERMINAL_CHUNK;
    let mut oldest = None;
    for line in lines.take(100) {
        let value = bounded(line, 2048);
        let Some(next) = remaining.checked_sub(value.len() + 1) else { break; };
        remaining = next;
        oldest = Some(line);
        page.push(value);
    }
    let offset = offset.saturating_add(page.len() as u32);
    let before = oldest.filter(|_| offset < size).map(|line| MobileTerminalHistoryCursorV1 {
        offset, anchor: line_anchor(line),
    });
    page.reverse();
    Ok((page.join("\n"), before))
}

fn screen_snapshot(raw: &str) -> Value {
    let mut rows = raw.lines().rev();
    let lines = rows.by_ref().take(60).collect::<Vec<_>>();
    let text = lines.into_iter().rev().collect::<Vec<_>>().join("\n");
    let mut budget = 7950usize;
    let mut start = text.len();
    for (offset, character) in text.char_indices().rev() {
        let encoded = match character {
            '\n' | '\r' | '\t' | '\u{08}' | '\u{0c}' | '"' | '\\' => 2,
            '\u{00}'..='\u{1f}' => 6,
            _ => character.len_utf8(),
        };
        let Some(remaining) = budget.checked_sub(encoded) else {
            break;
        };
        budget = remaining;
        start = offset;
    }
    let text = &text[start..];
    let truncated = start != 0 || rows.next().is_some();
    let revision = fingerprint(format!("{truncated}\0{text}").as_bytes());
    json!({"text": text, "captured_at_ms": now_ms(),
        "truncated": truncated, "revision": &revision[..32]})
}

fn pairing_addresses(bind_ip: IpAddr, port: u16) -> Vec<MobileAddressV1> {
    if !bind_ip.is_unspecified() {
        return vec![MobileAddressV1::from_socket(std::net::SocketAddr::new(bind_ip, port))];
    }
    let mut addresses: Vec<_> = if_addrs::get_if_addrs().unwrap_or_default().into_iter()
        .filter(|interface| !interface.is_loopback() && interface.ip().is_ipv4() == bind_ip.is_ipv4())
        .filter_map(|interface| {
            let address = MobileAddressV1::from_socket(std::net::SocketAddr::new(interface.ip(), port));
            (address.validate() && (address.network == MobileNetworkV1::Tailscale
                || matches!(interface.ip(), IpAddr::V4(ip) if ip.is_private())
                || matches!(interface.ip(), IpAddr::V6(ip) if ip.segments()[0] & 0xfe00 == 0xfc00))).then_some(address)
        })
        .collect();
    addresses.sort();
    addresses.dedup();
    [MobileNetworkV1::LocalNetwork, MobileNetworkV1::Tailscale].into_iter()
        .flat_map(|network| addresses.iter().filter(move |address| address.network == network).take(2).cloned())
        .collect()
}

fn advertise(
    ty: &str,
    instance: &str,
    hostname: &str,
    listener: SocketAddr,
    properties: &[(&str, &str)],
) -> Result<DiscoveryAdvertisement> {
    let service = mobile_service_info(ty, instance, &format!("{hostname}."), listener, properties)?;
    DiscoveryAdvertisement::register(service)
}

#[allow(
    clippy::result_large_err,
    reason = "Tungstenite fixes the upgrade callback signature"
)]
fn upgrade_mobile(req: &Request, mut response: Response) -> Result<Response, ErrorResponse> {
    let subprotocol = req.headers().get("sec-websocket-protocol");
    if req.uri().path() != MOBILE_WSS_PATH
        || req.uri().query().is_some()
    {
        return Err(Response::builder().status(404).body(None).unwrap());
    }
    if subprotocol.is_none_or(|value| value != MOBILE_WSS_SUBPROTOCOL) {
        return Err(Response::builder().status(426).body(None).unwrap());
    }
    response.headers_mut().insert(
        "sec-websocket-protocol",
        MOBILE_WSS_SUBPROTOCOL.parse().unwrap(),
    );
    Ok(response)
}

fn fingerprint(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn submission_principal(grant: &ActiveMobileGrant, locator: &MobileSessionLocatorV1) -> String {
    let identity = serde_json::to_vec(locator).expect("Station Session locator is serializable");
    format!(
        "station-mobile:{}:{}",
        grant.grant_id,
        fingerprint(&identity)
    )
}
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
fn unavailable() -> ProtocolError {
    ProtocolError::new(
        "host_unavailable",
        "Station mobile service unavailable",
        true,
    )
}
fn revoked() -> ProtocolError {
    ProtocolError::new(
        "grant_revoked",
        "Device authorization is unavailable",
        false,
    )
}
fn denied() -> ProtocolError {
    ProtocolError::new(
        "permission_denied",
        "Target is outside the device authorization",
        false,
    )
}
fn params<T: DeserializeOwned>(req: &MobileRpcRequestV1) -> Result<T, ProtocolError> {
    serde_json::from_value(req.params.clone()).map_err(|_| {
        ProtocolError::new(
            "invalid_request",
            "Invalid Station mobile parameters",
            false,
        )
    })
}


