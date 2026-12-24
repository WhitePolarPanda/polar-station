//! WebRTC for an already authorized Station pairing. The caller owns
//! entitlement, rendezvous and the cancellation lifetime of the exchange.
use super::*;
use crate::pairing_frames::managed::Step;
use polar_identity::IdentityKeypair;
use polar_station_protocol::mobile_pairing::{MobileRtcContext, MobileRtcSignal};
use std::{
    num::NonZeroUsize,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;
use webrtc::{
    api::{setting_engine::SettingEngine, APIBuilder},
    data_channel::RTCDataChannel,
    ice_transport::ice_candidate_type::RTCIceCandidateType,
    peer_connection::{
        configuration::RTCConfiguration, sdp::session_description::RTCSessionDescription,
        RTCPeerConnection,
    },
};

/// A trusted service authorizes one specific pairing. No native JSON or
/// remote description can supply ICE servers or enable this provider.
pub trait Signaling: Send + Sync {
    fn authorized(&self, host: &str, offer: uuid::Uuid) -> bool;
    fn challenge(&self, nonce: [u8; 32]) -> BoxFuture<'_, Result<MobileRtcSignal>>;
    fn answer(&self, offer: MobileRtcSignal) -> BoxFuture<'_, Result<MobileRtcSignal>>;
    fn configuration(&self) -> Result<RTCConfiguration>;
    fn settings(&self) -> SettingEngine {
        SettingEngine::default()
    }
}

pub struct RtcProvider {
    pub(super) profile: Arc<MobileProfile>,
    pub(super) signaling: Arc<dyn Signaling>,
}
impl ConnectionPool {
    pub fn with_rtc(
        cache: Option<MobileCache>,
        profile: Arc<MobileProfile>,
        signaling: Arc<dyn Signaling>,
    ) -> Self {
        Self::with_managed(
            cache,
            profile.host.host_node_id.clone(),
            profile.offer_id,
            Arc::new(RtcProvider { profile, signaling }),
        )
    }
}

fn now_ms() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
fn label(role: Role) -> &'static str {
    match role {
        Role::Browse => "station/browse",
        Role::Detail => "station/detail",
        Role::Files => "station/files",
    }
}

type Ready = oneshot::Receiver<Result<BoxIo>>;
fn detach(dc: &Arc<RTCDataChannel>) -> Ready {
    let (tx, rx) = oneshot::channel();
    let channel = Arc::downgrade(dc);
    dc.on_open(Box::new(move || {
        Box::pin(async move {
            let Some(dc) = channel.upgrade() else { return };
            let stream = async {
                let raw = dc.detach().await?;
                let limit = NonZeroUsize::new(8192).unwrap();
                Ok::<_, anyhow::Error>(polar_tunnel::rtc::from_detached(raw, limit, limit)?)
            }
            .await;
            if tx.send(stream).is_err() {
                let _ = dc.close().await;
            }
        })
    }));
    rx
}

// A peer can be canceled while gathering candidates or waiting on signaling.
// No callback owns the peer strongly.
struct OwnedPc(Arc<RTCPeerConnection>);
impl Drop for OwnedPc {
    fn drop(&mut self) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let pc = self.0.clone();
            handle.spawn(async move {
                let _ = pc.close().await;
            });
        }
    }
}

struct RtcPeer {
    pc: OwnedPc,
    first: Mutex<Option<(Role, Ready)>>,
    remote: String,
}

impl Peer for RtcPeer {
    fn channel(&self, role: Role) -> BoxFuture<'_, Result<(BoxIo, IcePath)>> {
        Box::pin(async move {
            let first = self
                .first
                .lock()
                .expect("RTC first channel")
                .take_if(|(owner, _)| *owner == role);
            let ready = match first {
                Some((_, ready)) => ready,
                None => {
                    let dc = self.pc.0.create_data_channel(label(role), None).await?;
                    detach(&dc)
                }
            };
            let stream = ready.await??;
            let dtls = self.pc.0.dtls_transport();
            let leaf = dtls.get_remote_certificate().await;
            ensure!(
                MobileRtcContext::matches_certificate(&self.remote, &leaf),
                "Unexpected RTC Host certificate"
            );
            let pair = dtls
                .ice_transport()
                .get_selected_candidate_pair()
                .await
                .context("No selected ICE pair")?;
            let relay = pair.local.typ == RTCIceCandidateType::Relay
                || pair.remote.typ == RTCIceCandidateType::Relay;
            Ok((
                stream,
                if relay {
                    IcePath::Relay
                } else {
                    IcePath::Direct
                },
            ))
        })
    }
}

impl Provider for RtcProvider {
    fn allowed(&self, carrier: Carrier, _: Role) -> bool {
        carrier == Carrier::Rtc
            && self
                .signaling
                .authorized(&self.profile.host.host_node_id, self.profile.offer_id)
    }
    fn negotiate(&self, role: Role) -> BoxFuture<'_, Result<Arc<dyn Peer>>> {
        Box::pin(async move {
            ensure!(self.allowed(Carrier::Rtc, role), "RTC unavailable");
            let phone_nonce = MobileRtcContext::nonce()
                .map_err(|_| anyhow::anyhow!("RTC challenge unavailable"))?;
            let challenge = self.signaling.challenge(phone_nonce).await?;
            let ctx = &challenge.context;
            let signer = IdentityKeypair::from_seed_bytes(&self.profile.identity_seed);
            ensure!(
                ctx.phone_nonce == phone_nonce
                    && ctx.host == self.profile.host.host_node_id
                    && ctx.offer == self.profile.offer_id
                    && ctx.device == signer.node_id().to_hex(),
                "Wrong RTC pairing"
            );
            Step::Challenge.verify(ctx, &challenge, now_ms()?)?;
            let mut settings = self.signaling.settings();
            crate::pairing_frames::managed::prepare_dtls();
            settings.detach_data_channels();
            let api = APIBuilder::new().with_setting_engine(settings).build();
            let pc = OwnedPc(Arc::new(
                api.new_peer_connection(self.signaling.configuration()?)
                    .await?,
            ));
            // The first real role creates the application media section. It
            // is consumed once, without opening a spare bootstrap channel.
            let dc = pc.0.create_data_channel(label(role), None).await?;
            let first = detach(&dc);
            let offer = pc.0.create_offer(None).await?;
            let mut gathered = pc.0.gathering_complete_promise().await;
            pc.0.set_local_description(offer).await?;
            gathered.recv().await;
            let local =
                pc.0.local_description()
                    .await
                    .context("Missing local RTC offer")?;
            Step::Challenge.verify(ctx, &challenge, now_ms()?)?;
            let offer = Step::Offer.sign(ctx.clone(), local.sdp, &signer)?;
            let signature = offer.signature.clone();
            let answer = self.signaling.answer(offer).await?;
            Step::Answer(&signature).verify(ctx, &answer, now_ms()?)?;
            pc.0.set_remote_description(RTCSessionDescription::answer(answer.sdp.clone())?)
                .await?;
            let peer: Arc<dyn Peer> = Arc::new(RtcPeer {
                pc,
                first: Mutex::new(Some((role, first))),
                remote: answer.sdp,
            });
            Ok(peer)
        })
    }
    fn outer_wss(&self, _: Role) -> BoxFuture<'_, Result<BoxIo>> {
        Box::pin(async { anyhow::bail!("No authorized WSS relay") })
    }
}
