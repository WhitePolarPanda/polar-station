//! Signaling only. A Host-approved authority is never a dial hint for Station RPCs.
use anyhow::{ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use polar_identity::IdentityKeypair;
use polar_station_protocol::mobile_pairing::MobileRtcSignal;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio_rustls::{rustls, TlsConnector};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    WebSocketStream,
};
use uuid::Uuid;
use webrtc::{
    api::setting_engine::SettingEngine, ice_transport::ice_server::RTCIceServer,
    peer_connection::configuration::RTCConfiguration,
};

const MAX: usize = 96 * 1024;
#[derive(Clone)]
pub struct Endpoint {
    authority: String,
}
impl Endpoint {
    pub fn public(domain: &str) -> Result<Self> {
        ensure!(
            domain.len() <= 253
                && domain.contains('.')
                && domain.split('.').all(|s| {
                    !s.is_empty()
                        && s.len() <= 63
                        && !s.starts_with('-')
                        && !s.ends_with('-')
                        && s.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                })
                && domain.parse::<std::net::IpAddr>().is_err()
                && !domain.ends_with(".local")
                && !domain.ends_with(".localhost"),
            "Invalid Station Worker domain"
        );
        Ok(Self {
            authority: domain.into(),
        })
    }
    pub fn authority(&self) -> &str {
        &self.authority
    }
    pub fn settings(&self) -> SettingEngine {
        let s = SettingEngine::default();
        s
    }
    pub fn ice(&self, mut servers: Vec<RTCIceServer>) -> Result<RTCConfiguration> {
        ensure!(servers.len() <= 8, "Too many ICE servers");
        {
            for s in &mut servers {
                s.urls.retain(|url| {
                    matches!(
                        url.as_str(),
                        "stun:stun.cloudflare.com:3478"
                            | "stun:stun.cloudflare.com:443"
                            | "turn:turn.cloudflare.com:3478?transport=udp"
                            | "turn:turn.cloudflare.com:443?transport=udp"
                    )
                });
            }
            servers.retain(|s| !s.urls.is_empty());
            ensure!(
                servers.iter().any(|s| !s.credential.is_empty()
                    && !s.username.is_empty()
                    && s.urls.iter().any(|url| url.starts_with("turn:"))),
                "No supported TURN server"
            );
        }
        Ok(RTCConfiguration {
            ice_servers: servers,
            ..Default::default()
        })
    }
    pub async fn connect(
        &self,
        signer: &IdentityKeypair,
        host: &str,
        offer: Option<Uuid>,
    ) -> Result<Socket> {
        let mut roots = rustls::RootCertStore::empty();
        let (name, port) = self
            .authority
            .split_once(':')
            .unwrap_or((&self.authority, "443"));
        let address = name;
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let tcp = TcpStream::connect((address, port.parse::<u16>()?)).await?;
        tcp.set_nodelay(true)?;
        let tls = TlsConnector::from(std::sync::Arc::new(config))
            .connect(name.to_owned().try_into()?, tcp)
            .await?;
        let limits = WebSocketConfig {
            max_message_size: Some(MAX),
            max_frame_size: Some(MAX),
            ..Default::default()
        };
        let (stream, _) =
            client_async_with_config(format!("wss://{}/", self.authority), tls, Some(limits))
                .await?;
        let mut socket = Socket(stream);
        let Frame::Authenticate { id } = socket.read().await? else {
            anyhow::bail!("Missing service challenge")
        };
        let role = if offer.is_some() { "mobile" } else { "host" };
        let node = signer.node_id().to_hex();
        let offer = offer.map(|id| id.to_string()).unwrap_or_default();
        let statement = serde_json::to_vec(&(
            "station-rendezvous-v1",
            &self.authority,
            id,
            role,
            host,
            &node,
            &offer,
        ))?;
        let signature = signer.sign(&statement).to_hex();
        socket
            .send(&Frame::Proof {
                role: role.into(),
                node,
                offer,
                signature,
            })
            .await?;
        ensure!(
            matches!(socket.read().await?, Frame::Ready),
            "Service rejected admission"
        );
        Ok(socket)
    }
}

pub struct Socket(WebSocketStream<tokio_rustls::client::TlsStream<TcpStream>>);
impl Socket {
    pub async fn send(&mut self, frame: &Frame) -> Result<()> {
        let data = serde_json::to_string(frame)?;
        ensure!(data.len() <= MAX, "Oversized signaling frame");
        self.0.send(Message::Text(data)).await?;
        Ok(())
    }
    pub async fn read(&mut self) -> Result<Frame> {
        loop {
            let next = match tokio::time::timeout(std::time::Duration::from_secs(45), self.0.next())
                .await
            {
                Ok(value) => value,
                Err(_) => {
                    tokio::time::timeout(std::time::Duration::from_secs(15), async {
                        self.0.send(Message::Ping(Vec::new())).await?;
                        Ok::<_, anyhow::Error>(self.0.next().await)
                    })
                    .await??
                }
            };
            match next.context("Closed signaling stream")?? {
                Message::Text(text) => return Ok(serde_json::from_str(&text)?),
                Message::Ping(_) => self.0.flush().await?,
                Message::Pong(_) => {}
                _ => anyhow::bail!("Service disconnected"),
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Frame {
    Authenticate {
        id: Uuid,
    },
    Proof {
        role: String,
        node: String,
        offer: String,
        signature: String,
    },
    Ready,
    Begin {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offer: Option<Uuid>,
        nonce: [u8; 32],
    },
    Reject {
        id: Uuid,
    },
    Challenge {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Uuid>,
        signal: MobileRtcSignal,
        #[serde(default)]
        ice: Vec<RTCIceServer>,
    },
    Offer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Uuid>,
        signal: MobileRtcSignal,
        #[serde(default)]
        ice: Vec<RTCIceServer>,
    },
    Answer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Uuid>,
        signal: MobileRtcSignal,
    },
}


