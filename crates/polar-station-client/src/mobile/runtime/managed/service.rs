//! The original paired Host is the only source of the service authority.
use super::{
    rtc::{RtcProvider, Signaling},
    *,
};
use crate::pairing_frames::rendezvous::{Endpoint, Frame, Socket};
use polar_identity::IdentityKeypair;
use polar_station_protocol::mobile_pairing::MobileRtcSignal;
use webrtc::{
    api::setting_engine::SettingEngine, peer_connection::configuration::RTCConfiguration,
};

struct Service {
    cache: Arc<Mutex<MobileCache>>,
    profile: Arc<MobileProfile>,
}

impl Binding {
    pub(in crate::mobile::runtime) fn for_worker(
        cache: Arc<Mutex<MobileCache>>,
        profile: Arc<MobileProfile>,
        current: Arc<Mutex<Weak<PeerCell>>>,
    ) -> Self {
        Self {
            identity: (profile.host.host_node_id.clone(), profile.offer_id),
            current,
            provider: Arc::new(Service {
                cache,
                profile,
            }),
        }
    }
}


impl Service {
    fn endpoint(&self) -> Option<Endpoint> {
        let domain = self
            .cache
            .lock()
            .ok()?
            .worker(
                &self.profile.host.host_node_id,
                &self.profile.offer_id.to_string(),
            )
            .ok()??;
        Endpoint::public(&domain).ok()
    }
}

impl Provider for Service {
    fn allowed(&self, carrier: Carrier, _: Role) -> bool {
        carrier == Carrier::Rtc && self.endpoint().is_some()
    }
    fn negotiate(&self, role: Role) -> BoxFuture<'_, Result<Arc<dyn Peer>>> {
        Box::pin(async move {
            let endpoint = self.endpoint().context("Station rendezvous unavailable")?;
            let signer = IdentityKeypair::from_seed_bytes(&self.profile.identity_seed);
            let wire = endpoint
                .connect(
                    &signer,
                    &self.profile.host.host_node_id,
                    Some(self.profile.offer_id),
                )
                .await?;
            let exchange = Exchange {
                wire: tokio::sync::Mutex::new(wire),
                endpoint,
                service: self.cache.clone(),
                host: self.profile.host.host_node_id.clone(),
                offer: self.profile.offer_id,
                config: Default::default(),
            };
            RtcProvider {
                profile: self.profile.clone(),
                signaling: Arc::new(exchange),
            }
            .negotiate(role)
            .await
        })
    }
    fn outer_wss(&self, _: Role) -> BoxFuture<'_, Result<BoxIo>> {
        Box::pin(async { anyhow::bail!("Signaling does not relay Station traffic") })
    }
}

struct Exchange {
    endpoint: Endpoint,
    wire: tokio::sync::Mutex<Socket>,
    service: Arc<Mutex<MobileCache>>,
    host: String,
    offer: uuid::Uuid,
    config: std::sync::OnceLock<RTCConfiguration>,
}
impl Signaling for Exchange {
    fn authorized(&self, host: &str, offer: uuid::Uuid) -> bool {
        host == self.host
            && offer == self.offer
            && self
                .service
                .lock()
                .ok()
                .and_then(|s| s.worker(host, &offer.to_string()).ok().flatten())
                .as_deref()
                == Some(self.endpoint.authority())
    }
    fn settings(&self) -> SettingEngine {
        self.endpoint.settings()
    }
    fn configuration(&self) -> Result<RTCConfiguration> {
        self.config
            .get()
            .cloned()
            .context("Missing ICE configuration")
    }
    fn challenge(&self, nonce: [u8; 32]) -> BoxFuture<'_, Result<MobileRtcSignal>> {
        Box::pin(async move {
            let mut wire = self.wire.lock().await;
            wire.send(&Frame::Begin {
                id: None,
                node: None,
                offer: None,
                nonce,
            })
            .await?;
            let Frame::Challenge { signal, ice, .. } = wire.read().await? else {
                anyhow::bail!("No Host challenge")
            };
            ensure!(
                self.config.set(self.endpoint.ice(ice)?).is_ok(),
                "Duplicate challenge"
            );
            Ok(signal)
        })
    }
    fn answer(&self, signal: MobileRtcSignal) -> BoxFuture<'_, Result<MobileRtcSignal>> {
        Box::pin(async move {
            let mut wire = self.wire.lock().await;
            wire.send(&Frame::Offer {
                id: None,
                signal,
                ice: vec![],
            })
            .await?;
            let Frame::Answer { signal, .. } = wire.read().await? else {
                anyhow::bail!("No Host answer")
            };
            Ok(signal)
        })
    }
}
