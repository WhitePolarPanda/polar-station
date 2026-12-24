//! Portable enrollment and WSS client. Platform code supplies the discovered
//! socket address, stores the opaque credential and presents user consent.

use anyhow::{ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use polar_identity::signed_identity::NodeIdSignatureVerifier;
use polar_identity::{IdentityKeypair, NodeId, SignatureBytes, SignatureVerifier};
use polar_pki::RealmCertificateSigningRequest;
use polar_station_protocol::{
    is_mobile_catalog_frame,
    mobile_pairing::{MobileEnrollmentChannel, MobilePairingExchange, MobileQrInvitation},
    mobile_terminal_wire as terminal_wire, mobile_wire::*,
    MobileCatalogResultV1, MobileSessionLocatorV1,
};
use rand_core::{OsRng, RngCore};
use rustls_pki_types::{pem::PemObject, CertificateDer, PrivatePkcs8KeyDer, ServerName};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{atomic::{AtomicU64, Ordering}, Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, sync::Notify, time::timeout};
use tokio_rustls::{client::TlsStream, rustls, TlsConnector};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{client::IntoClientRequest, protocol::WebSocketConfig, Message},
    WebSocketStream,
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

/// Project the assembled message locally. Screen runs already enforce external
/// link policy, preserve fenced code and encode nested list/heading styles.
pub fn message_blocks(source: &str) -> Vec<serde_json::Value> {
    use polar_edge_presentation::{parse_message, screen_runs, ContentDocument, ContentKind};
    parse_message(source).nodes.into_iter().map(|node| {
        let code = node.kind == ContentKind::CodeBlock;
        let mut runs = screen_runs(&ContentDocument { version: 1, nodes: vec![node] });
        while runs.last().is_some_and(|r| r.style.source.is_none() && r.text.trim().is_empty()) { runs.pop(); }
        if code {
            if let Some(last) = runs.last_mut() { if last.text.ends_with('\n') { last.text.pop(); } }
        }
        json!({"code":code,"runs":runs})
    }).collect()
}

pub mod cache;
pub mod files;
pub use crate::pairing_frames;
pub mod routes;
pub mod runtime;
pub use crate::keyboard;
pub mod reader;
pub mod terminal_cache;

use pairing_frames::{read_json, read_protected, write_json, write_protected};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const LIVE_OUTPUT_STALL_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize)]
pub struct MobileProfile {
    pub offer_id: Uuid,
    pub host: MobilePairHostOfferV1,
    pub address: SocketAddr,
    #[serde(default)]
    pub addresses: Vec<MobileAddressV1>,
    pub client_certificate_pem: String,
    client_key: Vec<u8>,
    identity_seed: [u8; 32],
}

impl Drop for MobileProfile {
    fn drop(&mut self) {
        self.client_key.zeroize();
        self.identity_seed.zeroize();
    }
}

pub struct PendingPairing {
    stream: TcpStream,
    channel: MobileEnrollmentChannel,
    offer_id: Uuid,
    pub host: MobilePairHostOfferV1,
    request: MobileDeviceApplicationV1,
    seed: Zeroizing<[u8; 32]>,
    key: Zeroizing<Vec<u8>>,
    address: SocketAddr,
}

impl PendingPairing {
    pub async fn connect_qr(
        address: SocketAddr,
        invite: &MobileQrInvitation,
        device_name: String,
    ) -> Result<Self> {
        let (share, exchange) = MobilePairingExchange::phone_qr(invite)?;
        Self::connect_exchange(address, invite.offer_id(), share, exchange, device_name).await
    }

    async fn connect_exchange(
        address: SocketAddr,
        offer_id: Uuid,
        share: Vec<u8>,
        exchange: MobilePairingExchange,
        device_name: String,
    ) -> Result<Self> {
        timeout(CONNECT_TIMEOUT, async {
            let mut stream = TcpStream::connect(address).await?;
            write_json(
                &mut stream,
                &MobilePairHelloV1 {
                    version: MOBILE_VERSION,
                    offer_id,
                    public_share: share,
                },
            )
            .await?;
            let challenge: MobilePairChallengeV1 = read_json(&mut stream).await?;
            let confirmation = exchange.finish(&challenge.public_share)?;
            let mac = confirmation.mac().to_vec();
            let mut channel = confirmation.confirm(&challenge.mac)?;
            write_json(&mut stream, &mac).await?;

            let mut seed = Zeroizing::new([0u8; 32]);
            OsRng.fill_bytes(seed.as_mut());
            let signer = IdentityKeypair::from_seed_bytes(&seed);
            let device_node_id = signer.node_id().to_hex();
            let (key, csr) =
                RealmCertificateSigningRequest::generate_for_applicant(&device_node_id)?;
            let request = MobileDeviceApplicationV1 {
                device_node_id,
                device_name,
                csr_der: csr.csr_der().to_vec(),
            };
            write_protected(&mut stream, &mut channel, &request).await?;
            let host: MobilePairHostOfferV1 = read_protected(&mut stream, &mut channel).await?;
            let node = NodeId::from_hex(&host.host_node_id)?;
            ensure!(
                node.to_hex() == host.host_node_id && host.authorization.validate(),
                "Invalid Station Host offer"
            );
            ensure!(
                host.server_name == format!("polar-{}.local", &host.host_node_id[..16])
                    && host.service_port != 0,
                "Invalid Station Host service"
            );
            NodeIdSignatureVerifier.verify_signature(
                &node,
                &host.consent_bytes(offer_id, &channel.binding, &request, "host")?,
                &SignatureBytes::from_hex(&host.host_signature)?,
            )?;
            Ok(Self {
                stream,
                channel,
                offer_id,
                host,
                request,
                seed,
                key: Zeroizing::new(key.serialize_der()),
                address,
            })
        })
        .await?
    }

    pub async fn approve(mut self) -> Result<MobileProfile> {
        let signer = IdentityKeypair::from_seed_bytes(&self.seed);
        let signature = signer
            .sign(&self.host.consent_bytes(
                self.offer_id,
                &self.channel.binding,
                &self.request,
                "phone",
            )?)
            .to_hex();
        write_protected(&mut self.stream, &mut self.channel, &signature).await?;
        let installed: MobilePairInstallV1 = timeout(
            Duration::from_secs(180),
            read_protected(&mut self.stream, &mut self.channel),
        )
        .await??;
        let address = SocketAddr::new(self.address.ip(), self.host.service_port);
        Ok(MobileProfile {
            offer_id: self.offer_id,
            host: self.host,
            address,
            addresses: vec![MobileAddressV1::from_socket(address)],
            client_certificate_pem: installed.client_certificate_pem,
            client_key: self.key.to_vec(),
            identity_seed: *self.seed,
        })
    }
}

enum RpcReply {
    Json(Value),
    Catalog(MobileCatalogResultV1),
}

#[cfg(feature = "tunnel-io")]
type MobileIo = polar_tunnel::BoxIo;
#[cfg(not(feature = "tunnel-io"))]
type MobileIo = TcpStream;

pub struct MobileConnection {
    #[cfg(feature = "tunnel-io")]
    _session: Option<runtime::managed::Session>,
    wire: WebSocketStream<TlsStream<MobileIo>>,
    terminal: Option<TerminalReadState>,
    detail: Option<MobileSessionLocatorV1>,
    history_token: Option<Uuid>,
    history_scope: Option<String>,
    keyboard_update: Option<Value>,
    keyboard_subscribed: bool,
    conversation_dirty: bool,
    feed: runtime::feeds::Attached,
    probe_deadline: Option<tokio::time::Instant>,
    unusable: bool,
    host_node_id: String,
}

const TERMINAL_PENDING_BYTES: usize = 256 * 1024;
const TERMINAL_DELIVERY_BYTES: usize = 64 * 1024;

struct TerminalReadState {
    id: u64,
    generation: u64,
    offset: u64,
    size: polar_station_protocol::TerminalSizeV1,
    output: Arc<TerminalOutput>,
}

/// One ordered, bounded byte stream for the active detail subscription.
pub(crate) struct TerminalOutput {
    pub(crate) id: u64,
    pub(crate) latest_resize: AtomicU64,
    buffer: Mutex<TerminalOutputBuffer>,
    available: Notify,
    space: Notify,
}

#[derive(Default)]
struct TerminalOutputBuffer {
    ready: VecDeque<TerminalDelivery>,
    pending_bytes: usize,
    finished: Option<&'static str>,
}

enum TerminalDelivery {
    Bytes(Vec<u8>),
    Viewport(polar_station_protocol::TerminalSizeV1),
}

impl TerminalOutput {
    pub(super) fn new(id: u64) -> Self {
        Self {
            id, latest_resize: AtomicU64::new(0), buffer: Mutex::default(),
            available: Notify::new(), space: Notify::new(),
        }
    }

    pub(super) async fn push(&self, bytes: Vec<u8>) -> Result<()> {
        ensure!(bytes.len() <= TERMINAL_PENDING_BYTES, "terminal_backpressure: Terminal frame exceeds the byte buffer");
        loop {
            {
                let mut buffer = self.buffer.lock().expect("Terminal output lock");
                if buffer.finished.is_some() { return Ok(()); }
                if buffer.pending_bytes + bytes.len() <= TERMINAL_PENDING_BYTES {
                    buffer.pending_bytes += bytes.len();
                    buffer.ready.push_back(TerminalDelivery::Bytes(bytes));
                    self.available.notify_one();
                    return Ok(());
                }
            }
            self.space.notified().await;
        }
    }

    fn viewport(&self, size: polar_station_protocol::TerminalSizeV1) {
        let mut buffer = self.buffer.lock().expect("Terminal output lock");
        if buffer.finished.is_some() { return; }
        // Delivery order tells the native VT precisely where to apply the new
        // size. Merge consecutive resizes only if no output separates them.
        if matches!(buffer.ready.back(), Some(TerminalDelivery::Viewport(_))) {
            buffer.ready.pop_back();
        }
        buffer.ready.push_back(TerminalDelivery::Viewport(size));
        self.available.notify_one();
    }

    fn finish(&self, reason: &'static str) {
        let mut buffer = self.buffer.lock().expect("Terminal output lock");
        if reason == "grant_revoked" {
            buffer.ready.clear();
            buffer.pending_bytes = 0;
            buffer.finished = Some(reason);
        } else {
            buffer.finished.get_or_insert(reason);
        }
        self.available.notify_one();
        self.space.notify_one();
    }

    fn pop(&self) -> Option<Value> {
        let mut buffer = self.buffer.lock().expect("Terminal output lock");
        let mut bytes = match buffer.ready.pop_front() {
            Some(TerminalDelivery::Viewport(size)) => return Some(json!({"viewport":size})),
            Some(TerminalDelivery::Bytes(bytes)) => bytes,
            None => return buffer.finished.map(|reason| json!({"closed":true,"reason":reason})),
        };
        while matches!(buffer.ready.front(), Some(TerminalDelivery::Bytes(next)) if bytes.len() + next.len() <= TERMINAL_DELIVERY_BYTES) {
            let Some(TerminalDelivery::Bytes(next)) = buffer.ready.pop_front() else { break };
            bytes.extend(next);
        }
        buffer.pending_bytes -= bytes.len();
        self.space.notify_one();
        drop(buffer);
        Some(json!({"bytes":bytes}))
    }

    pub(crate) async fn next(&self) -> Value {
        loop {
            if let Some(value) = self.pop() { return value; }
            self.available.notified().await;
        }
    }

    pub(crate) fn request_resize(&self) -> u64 {
        self.latest_resize.fetch_add(1, Ordering::Relaxed) + 1
    }
}

impl Drop for MobileConnection {
    fn drop(&mut self) { self.retire_terminal("transport_closed"); }
}

impl MobileConnection {
    pub async fn connect(profile: &MobileProfile, address: Option<SocketAddr>) -> Result<Self> {
        let mut stage = "TLS configuration";
        Ok(Self::connect_timed(profile, address.unwrap_or(profile.address), &mut stage, None).await?.0)
    }

    async fn connect_timed(
        profile: &MobileProfile,
        address: SocketAddr,
        stage: &mut &'static str,
        previous: Option<&routes::DialTimings>,
    ) -> Result<(Self, routes::DialTimings)> {
        Self::handshake(profile, address, stage, previous, None).await
    }

    /// Perform the same device TLS and Station upgrade on a supplied stream.
    /// Activation remains a separate step for the owner of this candidate.
    #[cfg(feature = "tunnel-io")]
    pub async fn connect_over(profile: &MobileProfile, stream: polar_tunnel::BoxIo) -> Result<Self> {
        let mut stage = "TLS configuration";
        Ok(Self::handshake(profile, profile.address, &mut stage, None, Some(stream)).await?.0)
    }

    async fn handshake(
        profile: &MobileProfile,
        address: SocketAddr,
        stage: &mut &'static str,
        previous: Option<&routes::DialTimings>,
        supplied: Option<MobileIo>,
    ) -> Result<(Self, routes::DialTimings)> {
        timeout(routes::AUTHENTICATION_BUDGET, async {
            let mut timings = routes::DialTimings::default();
            let mut roots = rustls::RootCertStore::empty();
            roots.add(CertificateDer::from_pem_slice(
                profile.host.authority_pem.as_bytes(),
            )?)?;
            let leaf = CertificateDer::from_pem_slice(profile.client_certificate_pem.as_bytes())?;
            let key = PrivatePkcs8KeyDer::from(profile.client_key.clone());
            let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_client_auth_cert(vec![leaf], key.into())?;
            let stream = if let Some(stream) = supplied {
                stream
            } else {
                *stage = "TCP connection";
                let started = Instant::now();
                let stream = routes::exchange(stage, previous, &timings, TcpStream::connect(address)).await?;
                stream.set_nodelay(true)?;
                timings.tcp_ms = started.elapsed().as_millis();
                #[cfg(feature = "tunnel-io")]
                let stream: MobileIo = Box::new(stream);
                stream
            };
            *stage = "TLS handshake";
            let server = ServerName::try_from(profile.host.server_name.clone())?;
            let started = Instant::now();
            let tls = routes::exchange(stage, previous, &timings,
                TlsConnector::from(Arc::new(tls)).connect(server, stream)).await?;
            timings.tls_ms = started.elapsed().as_millis();
            *stage = "WebSocket upgrade";
            let mut request = format!(
                "wss://{}:{}{}",
                profile.host.server_name,
                address.port(),
                MOBILE_WSS_PATH
            )
            .into_client_request()?;
            request
                .headers_mut()
                .insert("sec-websocket-protocol", MOBILE_WSS_SUBPROTOCOL.parse()?);
            let config = WebSocketConfig {
                max_message_size: Some(MOBILE_MAX_MESSAGE_BYTES),
                max_frame_size: Some(MOBILE_MAX_MESSAGE_BYTES),
                ..Default::default()
            };
            let started = Instant::now();
            let (wire, _) = routes::exchange(stage, previous, &timings,
                client_async_with_config(request, tls, Some(config))).await
                .map_err(|error| match error.downcast_ref::<tokio_tungstenite::tungstenite::Error>() {
                    Some(tokio_tungstenite::tungstenite::Error::Http(response))
                        if matches!(response.status().as_u16(), 404 | 426) =>
                        anyhow::anyhow!("mobile_version_mismatch: Update Polar Station on this Host and iPhone."),
                    _ => error,
                })?;
            timings.websocket_ms = started.elapsed().as_millis();
            Ok((Self {
                wire,
                terminal: None,
                detail: None,
                history_token: None,
                history_scope: None,
                keyboard_update: None,
                keyboard_subscribed: false,
                conversation_dirty: false,
                feed: Default::default(),
                probe_deadline: None,
                #[cfg(feature = "tunnel-io")]
                _session: None,
                unusable: false,
                host_node_id: profile.host.host_node_id.clone(),
            }, timings))
        })
        .await?
    }

    pub fn detail_locator(&self) -> Option<&MobileSessionLocatorV1> { self.detail.as_ref() }

    pub async fn activate(&mut self, offer_id: Uuid) -> Result<Value> {
        self.call(
            MOBILE_ACTIVATE_METHOD,
            json!(MobileActivationV1 { offer_id }),
        )
        .await
    }

    // Read the reply through the existing stream consumer. A probe must never
    // steal an output frame, keyboard update or grant revocation.
    async fn probe_path(&mut self) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        self.probe_deadline = Some(deadline);
        tokio::time::timeout_at(deadline, self.wire.send(Message::Ping(Vec::new()))).await??;
        Ok(())
    }

    async fn next_frame(&mut self) -> Result<Message> {
        let frame = match self.probe_deadline {
            Some(deadline) => tokio::time::timeout_at(deadline, self.wire.next()).await?,
            None => self.wire.next().await,
        };
        self.probe_deadline = None;
        Ok(frame.context("Station disconnected")??)
    }

    pub async fn open_terminal(&mut self, params: Value) -> Result<Value> {
        self.retire_terminal("subscription_replaced");
        let locator: MobileSessionLocatorV1 = serde_json::from_value(params["locator"].clone())?;
        if self.detail.as_ref() != Some(&locator) {
            let details = self.open_detail(MobileSessionOpenV1 {
                locator, screen: Some(MobileScreenReadV1 { if_revision: None, conversation_first: false, conversation_only: false }),
                resume: serde_json::from_value(params["resume"].clone())?,
            }).await?;
            ensure!(details["capabilities"]["terminal"] == true, "The original Pane is unavailable");
        }
        let mut size: polar_station_protocol::TerminalSizeV1 = serde_json::from_value(params["size"].clone())?;
        let mut result = self.call(MOBILE_TERMINAL_OPEN_METHOD, json!({"size":size})).await?;
        result["keyboard_subscribed"] = json!(self.keyboard_subscribed);
        size.columns = serde_json::from_value(result["columns"].clone())?;
        size.rows = serde_json::from_value(result["rows"].clone())?;
        let id = result["subscription_id"].as_u64().context("Station terminal subscription missing")?;
        self.terminal = Some(TerminalReadState {
            id,
            generation: result["generation"].as_u64().context("Station terminal generation missing")?,
            offset: 0,
            size,
            output: Arc::new(TerminalOutput::new(id)),
        });
        Ok(result)
    }

    pub(crate) fn terminal_output(&self) -> Option<Arc<TerminalOutput>> {
        self.terminal.as_ref().map(|terminal| terminal.output.clone())
    }

    fn retire_terminal(&mut self, reason: &'static str) {
        if let Some(terminal) = self.terminal.take() { terminal.output.finish(reason); }
    }

    pub async fn close_terminal(&mut self) -> Result<()> {
        self.retire_terminal("terminal_closed");
        self.call(MOBILE_TERMINAL_CLOSE_METHOD, json!({})).await?;
        Ok(())
    }

    pub async fn close_terminal_if_current(&mut self, subscription_id: u64) -> Result<()> {
        if self.terminal.as_ref().is_some_and(|terminal| terminal.id == subscription_id) {
            self.close_terminal().await?;
        }
        Ok(())
    }

    // Only a receive. The short local wait leaves the same connection available
    // to user actions without emitting a network poll or keeping a second socket.
    pub async fn terminal_next(&mut self) -> Result<Value> {
        if let Some(update) = self.keyboard_update.take() { return Ok(update); }
        let Some(output) = self.terminal_output() else {
            return Ok(json!({"closed":true,"reason":"terminal_retired"}));
        };
        if let Some(value) = output.pop() { return Ok(value); }
        let received = timeout(Duration::from_millis(250), self.next_frame()).await;
        let frame = match received {
            Err(_) => return Ok(Value::Null),
            Ok(frame) => frame?,
        };
        match frame {
            Message::Binary(packet) => {
                self.accept_terminal_output(&packet).await?;
                Ok(output.pop().unwrap_or(Value::Null))
            }
            Message::Text(text) if self.receive_keyboard(&text) => Ok(self.keyboard_update.take().unwrap()),
            Message::Text(text) if Self::conversation_changed(&text) => Ok(Value::Null),
            Message::Text(text) if Self::retired(&text).is_some() => {
                self.retire_terminal(Self::retired(&text).unwrap_or("terminal_retired"));
                Ok(output.pop().unwrap_or(Value::Null))
            }
            Message::Ping(bytes) => {
                self.wire.send(Message::Pong(bytes)).await?;
                Ok(Value::Null)
            }
            Message::Pong(_) => Ok(Value::Null),
            _ => anyhow::bail!("Station terminal transport closed"),
        }
    }

    fn receive_keyboard(&mut self, text: &str) -> bool {
        if !text.contains("keyboard.changed") { return false; }
        let Ok(mut v) = serde_json::from_str::<Value>(text) else { return false };
        if v["version"] != MOBILE_VERSION || v["kind"] != "keyboard.changed" { return false; }
        self.keyboard_update = Some(json!({"keyboard_pack":v["pack"].take()}));
        true
    }

    fn conversation_changed(text: &str) -> bool {
        serde_json::from_str::<Value>(text).is_ok_and(|v| v["version"] == MOBILE_VERSION && v["kind"] == "conversation.changed")
    }

    /// Wait locally on the detail socket. The timeout releases it for other detail operations.
    pub async fn conversation_next(&mut self) -> Result<Value> {
        if std::mem::take(&mut self.conversation_dirty) { return Ok(Value::Bool(true)); }
        let Ok(frame) = timeout(Duration::from_millis(350), self.next_frame()).await else {
            return Ok(Value::Bool(false));
        };
        match frame? {
            Message::Text(text) if self.receive_keyboard(&text) => return Ok(Value::Bool(false)),
            Message::Text(text) if Self::conversation_changed(&text) => return Ok(Value::Bool(true)),
            Message::Text(text) if Self::retired(&text).is_some() => self.retire_terminal(Self::retired(&text).unwrap_or("terminal_retired")),
            Message::Binary(packet) => self.accept_terminal_output(&packet).await?,
            Message::Ping(bytes) => self.wire.send(Message::Pong(bytes)).await?,
            Message::Pong(_) => {}
            _ => anyhow::bail!("Station disconnected"),
        }
        Ok(Value::Bool(false))
    }

    fn retired(text: &str) -> Option<&'static str> {
        let event = serde_json::from_str::<Value>(text).ok()?;
        if event["version"] != MOBILE_VERSION || event["kind"] != "terminal.retired" { return None; }
        Some(if event["reason"] == "grant_revoked" { "grant_revoked" } else { "terminal_retired" })
    }

    async fn accept_terminal_output(&mut self, packet: &[u8]) -> Result<()> {
        let Some(terminal) = &mut self.terminal else { return Ok(()); };
        let frame = match packet.split_first() {
            Some((&terminal_wire::TERMINAL_OUTPUT, data)) => terminal_wire::decode_output(data)?,
            _ => anyhow::bail!("Invalid Station terminal frame"),
        };
        if frame.subscription_id != terminal.id { return Ok(()); }
        let reason = if frame.generation != terminal.generation {
            Some(("terminal_generation_changed", "Terminal output generation changed"))
        } else if frame.byte_offset != terminal.offset {
            Some(("terminal_offset_changed", "Terminal output byte offset changed"))
        } else { None };
        if let Some((reason, message)) = reason {
            self.retire_terminal(reason);
            anyhow::bail!("{reason}: {message}");
        }
        let count = frame.bytes.len() as u64;
        match timeout(LIVE_OUTPUT_STALL_TIMEOUT, terminal.output.push(frame.bytes)).await {
            Ok(result) => result?,
            Err(_) => {
                self.retire_terminal("terminal_backpressure");
                anyhow::bail!("terminal_backpressure: Terminal output could not be drained");
            }
        }
        terminal.offset += count;
        Ok(())
    }

    async fn open_detail(&mut self, request: MobileSessionOpenV1) -> Result<Value> {
        ensure!(request.locator.host_node_id == self.host_node_id, "Snapshot Host mismatch");
        let input = terminal_wire::DetailRequest {
            locator: request.locator,
            conversation_first: request.screen.as_ref().is_some_and(|screen| screen.conversation_first),
            if_revision: request.screen.and_then(|screen| screen.if_revision),
            resume: request.resume,
        };
        let frame = self.compact_call(input.encode()?).await?;
        match frame.split_first() {
            Some((&terminal_wire::DETAIL_REPLY, body)) => {
                let detail = terminal_wire::decode_detail_reply(body, &input.locator)?;
                self.history_token = serde_json::from_value(detail["history_resume"].clone())?;
                self.history_scope = detail["history_scope"].as_str().map(str::to_owned);
                self.detail = Some(input.locator);
                Ok(detail)
            }
            _ => anyhow::bail!("Invalid Station detail reply"),
        }
    }

    async fn compact_call(&mut self, request: Vec<u8>) -> Result<Vec<u8>> {
        ensure!(!self.unusable, "Station connection must reconnect");
        // While this operation is in flight a later reply would have no request ID.
        self.unusable = true;
        let reply = timeout(CONNECT_TIMEOUT, async {
            self.wire.send(Message::Binary(request)).await?;
            loop {
                match self.next_frame().await? {
                    Message::Binary(packet) if packet.first() == Some(&terminal_wire::TERMINAL_OUTPUT) => {
                        self.accept_terminal_output(&packet).await?;
                    }
                    Message::Binary(packet) => return Ok::<_, anyhow::Error>(packet),
                    Message::Text(text) if self.receive_keyboard(&text) => {},
                    Message::Text(text) if Self::conversation_changed(&text) => self.conversation_dirty = true,
                    Message::Text(text) if Self::retired(&text).is_some() => self.retire_terminal(Self::retired(&text).unwrap_or("terminal_retired")),
                    Message::Ping(bytes) => self.wire.send(Message::Pong(bytes)).await?,
                    Message::Pong(_) => {}
                    _ => anyhow::bail!("Unexpected Station terminal reply"),
                }
            }
        }).await??;
        self.unusable = false;
        if let Some((&terminal_wire::ERROR, body)) = reply.split_first() {
            let error = terminal_wire::decode_error(body)?;
            if error.code == "grant_revoked" {
                self.detail = None;
                self.retire_terminal("grant_revoked");
                self.unusable = true;
            }
            anyhow::bail!("{}: {}", error.code, error.message);
        }
        Ok(reply)
    }

    fn history_result(&self, body: &[u8], page: u32) -> Result<Value> {
        let reply = terminal_wire::HistoryReply::decode(body)?;
        ensure!(reply.page == page, "Unexpected Station history page");
        let next = if reply.more {
            Some(json!({"page":page.checked_add(1).context("Station history sequence exhausted")?}))
        } else { None };
        let mut wire = vec![terminal_wire::HISTORY_REPLY];
        wire.extend(body);
        Ok(json!({"text":reply.text, "before":next, "resume":self.history_token,
                  "scope":self.history_scope, "digest":terminal_wire::history_digest(&wire)}))
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        ensure!(!self.unusable, "Station connection must reconnect");
        if method == MOBILE_DETAIL_CLOSE_METHOD {
            let token: Option<Uuid> = serde_json::from_value(params["resume"].clone())?;
            if token.is_some() && token == self.history_token {
                let reply = self.compact_call(vec![terminal_wire::DETAIL_CLOSE]).await?;
                ensure!(reply == [terminal_wire::DETAIL_CLOSED], "Invalid Station close reply");
                self.detail = None;
                self.history_token = None;
                self.retire_terminal("terminal_closed");
            }
            return Ok(Value::Null);
        }
        if method == MOBILE_OPEN_METHOD && params.get("screen").is_some() && params["screen"]["conversation_only"] != true {
            return self.open_detail(serde_json::from_value(params)?).await;
        }
        if method == MOBILE_TERMINAL_HISTORY_METHOD {
            let locator: MobileSessionLocatorV1 = serde_json::from_value(params["locator"].clone())?;
            let page: u32 = serde_json::from_value(params["before"]["page"].clone()).or_else(|error|
                if params["before"].is_null() { Ok(0) } else { Err(error) },
            )?;
            if self.detail.is_none() {
                let resume: Option<Uuid> = serde_json::from_value(params["resume"].clone())?;
                ensure!(page == 0 || resume.is_some(), "cursor_expired: Reload terminal history");
                let detail = self.open_detail(MobileSessionOpenV1 {
                    locator: locator.clone(), screen: Some(MobileScreenReadV1 { if_revision: None, conversation_first: false, conversation_only: false }), resume,
                }).await?;
                ensure!(detail["history_expired"] != true || page == 0, "cursor_expired: Reload terminal history");
            }
            ensure!(self.detail.as_ref() == Some(&locator), "cursor_expired: Reload terminal history");
            if let Some(count) = params["batch"].as_u64() {
                let count = u8::try_from(count)?;
                let checkpoint: Option<polar_station_protocol::mobile_wire::MobileTerminalHistoryCursorV1> =
                    serde_json::from_value(params["before"]["checkpoint"].clone())?;
                ensure!(checkpoint.is_none() || params["cache_scope"].as_str() == self.history_scope.as_deref(),
                    "cursor_expired: Terminal history scope changed");
                let reply = self.compact_call(terminal_wire::history_batch_request(page, count, checkpoint.as_ref())?).await?;
                ensure!(reply.first() == Some(&terminal_wire::HISTORY_BATCH_REPLY), "Invalid Station history batch");
                let batch = terminal_wire::decode_history_batch(&reply[1..])?;
                ensure!(batch.pages.len() <= usize::from(count), "Station history batch exceeds request");
                let mut pages = batch.pages.iter().enumerate().map(|(index, packet)| {
                    let number = page.checked_add(index as u32).context("Station history sequence exhausted")?;
                    self.history_result(&packet[1..], number)
                }).collect::<Result<Vec<_>>>()?;
                if let Some(checkpoint) = batch.checkpoint {
                    let last = pages.last_mut().context("Empty Station history batch")?;
                    ensure!(last["before"].is_object(), "Unexpected Station history checkpoint");
                    last["before"]["checkpoint"] = serde_json::to_value(checkpoint)?;
                }
                let mut previous = params["history_previous"].clone();
                for reply in &mut pages {
                    reply["history_previous"] = previous;
                    previous = reply["digest"].clone();
                }
                return Ok(json!({"pages":pages}));
            }
            let digest = if params["cache_scope"].as_str() == self.history_scope.as_deref() {
                serde_json::from_value(params["if_digest"].clone())?
            } else { None };
            let reply = self.compact_call(terminal_wire::history_request(page, digest)).await?;
            return match reply.split_first() {
                Some((&terminal_wire::HISTORY_REPLY, body)) => self.history_result(body, page),
                Some((&terminal_wire::HISTORY_UNCHANGED, [])) if digest.is_some() =>
                    Ok(json!({"unchanged":true,"resume":self.history_token})),
                _ => anyhow::bail!("Invalid Station history reply"),
            };
        }
        if method == MOBILE_TERMINAL_RESIZE_METHOD {
            let resize: MobileTerminalResizeV1 = serde_json::from_value(params.clone())?;
            let active = self.terminal.as_ref().filter(|active| active.id == resize.subscription_id)
                .context("terminal_retired: The original Live subscription ended")?;
            if active.size == resize.size { return Ok(Value::Null); }
            let RpcReply::Json(reply) = self.rpc(method, params).await? else {
                anyhow::bail!("Invalid Station resize reply");
            };
            let active = self.terminal.as_mut().filter(|active| active.id == resize.subscription_id)
                .context("terminal_retired: The original Live subscription ended")?;
            active.size = resize.size;
            active.output.viewport(resize.size);
            return Ok(reply);
        }
        if method == MOBILE_TERMINAL_INPUT_METHOD {
            if let Some(chord) = params["event"]["key"].get("chord") {
                ensure!(
                    chord.as_str().and_then(terminal_chord).is_some(),
                    "invalid_input: Unsupported key combination"
                );
            }
            if let Some(scroll) = params["event"].get("scroll") {
                let active = self.terminal.as_ref().filter(|active| params["subscription_id"].as_u64() == Some(active.id))
                    .context("terminal_retired: The original Live subscription ended")?;
                let mut input: terminal_wire::ScrollRequest = serde_json::from_value(scroll.clone())
                    .map_err(|error| anyhow::anyhow!("invalid_input: {error}"))?;
                // A drag can be queued just before the resize reply. Use the
                // size the Host accepted on this subscription.
                input.column = input.column.min(active.size.columns);
                input.row = input.row.min(active.size.rows);
                let request = input.encode().map_err(|error| anyhow::anyhow!("invalid_input: {error}"))?;
                let reply = self.compact_call(request).await?;
                return match reply.split_first() {
                    Some((&terminal_wire::SCROLL_APPLIED, [])) => Ok(json!("application")),
                    Some((&terminal_wire::SCROLL_HISTORY, [])) => Ok(json!("history")),
                    Some((&terminal_wire::SCROLL_MODE, [mode])) =>
                        Ok(json!({"mode":MobileScrollMode::from_byte(*mode).context("Unknown Station scroll mode")?})),
                    Some((&terminal_wire::HISTORY_REPLY, body)) => {
                        let page = input.page.context("Unexpected Station history reply")?;
                        Ok(json!({"history":self.history_result(body, page)?}))
                    }
                    _ => anyhow::bail!("Invalid Station scrolling reply"),
                };
            }
        }
        match self.rpc(method, params).await? {
            RpcReply::Json(value) => Ok(value),
            RpcReply::Catalog(page) => Ok(serde_json::to_value(page)?),
        }
    }

    pub async fn sync_catalog(
        &mut self, cache: &std::sync::Mutex<cache::MobileCache>, since: Option<String>, page: Option<String>,
    ) -> Result<Value> {
        self.sync_catalog_checked(cache, since, page, |_| Ok(())).await
    }

    async fn sync_catalog_checked(
        &mut self, cache: &std::sync::Mutex<cache::MobileCache>, since: Option<String>, page: Option<String>,
        verify: impl FnOnce(&cache::MobileCache) -> Result<()>,
    ) -> Result<Value> {
        ensure!(!self.unusable, "Station connection must reconnect");
        ensure!(since.is_none() || page.is_none(), "Choose one catalog cursor");
        let mut params = json!({"limit":20});
        if let Some(cursor) = &since { params["since_cursor"] = json!(cursor); }
        if let Some(cursor) = &page { params["page_cursor"] = json!(cursor); }
        let RpcReply::Catalog(mut result) = self.rpc(MOBILE_LIST_METHOD, params).await? else {
            anyhow::bail!("Expected a binary Station catalog");
        };
        // A replacement may stop at the visible window. A delta must reach
        // its final sync cursor before any change is committed.
        if page.is_none() && result.page.next_page_cursor.is_some() {
            let previous_count = cache.lock().expect("Station cache lock")
                .catalog(&self.host_node_id)?.sessions.len();
            let mut seen = std::collections::BTreeSet::new();
            while since.is_some() || result.page.changes.len() < previous_count {
                let Some(next) = result.page.next_page_cursor.take() else { break };
                ensure!(seen.insert(next.clone()), "Invalid repeating catalog cursor");
                let RpcReply::Catalog(next) = self.rpc(MOBILE_LIST_METHOD,
                    json!({"limit":20,"page_cursor":next})).await? else {
                    anyhow::bail!("Expected a binary Station catalog");
                };
                result.page.changes.extend(next.page.changes);
                result.page.next_page_cursor = next.page.next_page_cursor;
                result.page.sync_cursor = next.page.sync_cursor;
            }
        }
        let mut cache = cache.lock().expect("Station cache lock");
        verify(&cache)?;
        cache.apply_network_page(&self.host_node_id, result, since.as_deref(), page.is_none())
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<RpcReply> {
        use polar_station_protocol::mobile_file_wire::{MOBILE_FILE_ATTACHMENTS_METHOD, MOBILE_FILE_BROWSER_METHOD, MOBILE_FILE_METHOD, MOBILE_FILE_LIVE_METHOD, MOBILE_FILE_REFERENCE_METHOD};
        // Resolving a remote entry may include a complete Host-side download.
        let budget = if matches!(method, MOBILE_FILE_ATTACHMENTS_METHOD | MOBILE_FILE_METHOD | MOBILE_FILE_BROWSER_METHOD | MOBILE_FILE_LIVE_METHOD | MOBILE_FILE_REFERENCE_METHOD) {
            Duration::from_secs(30 * 60)
        } else { CONNECT_TIMEOUT };
        timeout(budget, async {
            let request_id = polar_identity::generation::new_uuid_v7().to_string();
            let request = serde_json::to_string(&MobileRpcRequestV1 {
                version: MOBILE_VERSION,
                request_id: request_id.clone(),
                method: method.into(),
                params,
            })?;
            ensure!(
                request.len() <= MOBILE_MAX_MESSAGE_BYTES,
                "Station request too large"
            );
            self.wire.send(Message::Text(request)).await?;
            loop {
                match self.next_frame().await? {
                    Message::Binary(packet) if is_mobile_catalog_frame(&packet) => {
                        ensure!(method == MOBILE_LIST_METHOD, "Unexpected Station binary catalog");
                        let result = MobileCatalogResultV1::decode_binary(
                            &packet,
                            &request_id,
                            &self.host_node_id,
                        )
                        .context("Invalid Station binary catalog")?;
                        return Ok(RpcReply::Catalog(result));
                    }
                    Message::Binary(packet) => self.accept_terminal_output(&packet).await?,
                    Message::Text(text) if self.feed.receive(&text)? => {},
                    Message::Text(text) if self.receive_keyboard(&text) => {},
                    Message::Text(text) if Self::conversation_changed(&text) => self.conversation_dirty = true,
                    Message::Text(text) if Self::retired(&text).is_some() => {
                        self.retire_terminal(Self::retired(&text).unwrap_or("terminal_retired"));
                    }
                    Message::Text(text) => {
                        let response: MobileRpcResponseV1 = serde_json::from_str(&text)?;
                        ensure!(
                            response.request_id == request_id && response.version == MOBILE_VERSION,
                            "Invalid Station response"
                        );
                        return match response.payload {
                            MobileRpcResultV1::Result(value) => {
                                ensure!(
                                    method != MOBILE_LIST_METHOD,
                                    "Expected a binary Station catalog"
                                );
                                Ok(RpcReply::Json(value))
                            }
                            MobileRpcResultV1::Error(error) => {
                                if error.code == "grant_revoked" { self.retire_terminal("grant_revoked"); }
                                Err(anyhow::anyhow!("{}: {}", error.code, error.message))
                            }
                        };
                    }
                    Message::Ping(bytes) => self.wire.send(Message::Pong(bytes)).await?,
                    Message::Pong(_) => {}
                    _ => anyhow::bail!("Station connection closed or sent an unexpected frame"),
                }
            }
        })
        .await?
    }
}
