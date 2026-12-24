//! A trusted rendezvous component gets this acceptor from HostServices.
//! No new network listener and no pairing or entitlement decisions here.
use super::*;
use polar_station_client::pairing_frames::managed::{Step, WINDOW_MS};
use polar_station_protocol::mobile_pairing::{MobileRtcContext, MobileRtcSignal};
use std::num::NonZeroUsize;
use webrtc::{
    api::{setting_engine::SettingEngine, APIBuilder},
    ice_transport::ice_candidate_type::RTCIceCandidateType,
    peer_connection::{
        configuration::RTCConfiguration, sdp::session_description::RTCSessionDescription,
        RTCPeerConnection,
    },
};

#[derive(Clone)]
pub struct RtcAcceptor(Weak<MobileAccess>);

pub struct RtcPending {
    owner: RtcAcceptor,
    context: MobileRtcContext,
    certificate: String,
    grant: ActiveMobileGrant,
    permit: tokio::sync::OwnedSemaphorePermit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtcPath {
    Direct,
    Relay,
}

pub struct RtcSession {
    certificate: String,
    grant: ActiveMobileGrant,
    pc: Arc<RTCPeerConnection>,
    tasks: Arc<std::sync::Mutex<tokio::task::JoinSet<()>>>,
    path: watch::Receiver<Option<RtcPath>>,
    state: watch::Receiver<webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}
impl Drop for RtcSession {
    fn drop(&mut self) {
        self.tasks.lock().expect("RTC channels").abort_all();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let pc = self.pc.clone();
            handle.spawn(async move {
                let _ = pc.close().await;
            });
        }
    }
}

impl RtcSession {
    pub(super) async fn hold(mut self, access: Arc<MobileAccess>) {
        let mut changes = access.revocations.subscribe();
        let certificate = self.certificate.clone();
        let grant = self.grant.clone();
        let authorization = async {
            loop {
                if access.mobile_grant(&certificate).await.as_ref().ok() != Some(&grant) {
                    return;
                }
                let remaining = grant.expires_at_ms.saturating_sub(now_ms());
                if remaining <= 0 {
                    return;
                }
                tokio::select! {
                    _=tokio::time::sleep(Duration::from_millis(remaining as u64))=>return,
                    _=changes.recv()=>{},
                }
            }
        };
        tokio::select! {_=self.ended()=>{},_=authorization=>{}}
        let _ = self.close().await;
    }
    async fn ended(&mut self) {
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as State;
        let connected = self
            .state
            .wait_for(|s| matches!(s, State::Connected | State::Closed | State::Failed));
        if !matches!(timeout(Duration::from_secs(30),connected).await, Ok(Ok(s)) if *s==State::Connected)
        {
            return;
        }
        let _ = self
            .state
            .wait_for(|s| matches!(s, State::Closed | State::Failed))
            .await;
    }
    pub fn path(&self) -> Option<RtcPath> {
        *self.path.borrow()
    }
    pub async fn close(self) -> Result<()> {
        let mut tasks = std::mem::take(&mut *self.tasks.lock().expect("RTC channels"));
        tasks.shutdown().await;
        self.pc.close().await?;
        Ok(())
    }
}

impl RtcAcceptor {
    pub(in crate::host_runtime) fn new(access: &Arc<MobileAccess>) -> Self {
        Self(Arc::downgrade(access))
    }

    /// The certificate fingerprint comes from the trusted pairing binding,
    /// never from an incoming description.
    pub async fn challenge(
        &self,
        certificate: String,
        nonce: [u8; 32],
    ) -> Result<(MobileRtcSignal, RtcPending)> {
        let access = self.0.upgrade().context("Station Host stopped")?;
        let permit = access.slots.clone().try_acquire_owned()?;
        let grant = access
            .mobile_grant(&certificate)
            .await
            .map_err(|_| anyhow::anyhow!("RTC pairing unavailable"))?;
        let context = MobileRtcContext {
            host: access.node_id.clone(),
            device: grant.device_node_id.clone(),
            offer: grant.grant_id.parse()?,
            revision: grant.revision,
            phone_nonce: nonce,
            host_nonce: MobileRtcContext::nonce()
                .map_err(|_| anyhow::anyhow!("RTC challenge unavailable"))?,
            expires_ms: grant.expires_at_ms.min(now_ms().saturating_add(WINDOW_MS)),
        };
        let challenge = Step::Challenge.sign(context.clone(), String::new(), &access.signer)?;
        Ok((
            challenge,
            RtcPending {
                owner: self.clone(),
                context,
                certificate,
                grant,
                permit,
            },
        ))
    }
}

impl RtcPending {
    /// Consume exactly once, including when validation or ICE gathering fails.
    pub async fn accept(
        self,
        offer: MobileRtcSignal,
        mut settings: SettingEngine,
        configuration: RTCConfiguration,
    ) -> Result<(MobileRtcSignal, RtcSession)> {
        Step::Offer.verify(&self.context, &offer, now_ms())?;
        let access = self.owner.0.upgrade().context("Station Host stopped")?;
        let current = access.mobile_grant(&self.certificate).await;
        ensure!(
            current.as_ref().ok() == Some(&self.grant),
            "RTC grant changed"
        );
        // dtls 0.17 builds its verifier with the process default. Never
        // replace a provider selected by the embedding Host.
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        settings.detach_data_channels();
        let api = APIBuilder::new().with_setting_engine(settings).build();
        let pc = Arc::new(api.new_peer_connection(configuration).await?);
        let (observed, path) = watch::channel(None);
        let (changes, state) = watch::channel(pc.connection_state());
        pc.on_peer_connection_state_change(Box::new(move |next| {
            changes.send_replace(next);
            Box::pin(async {})
        }));
        let session = RtcSession {
            certificate: self.certificate.clone(),
            grant: self.grant.clone(),
            state,
            pc: pc.clone(),
            tasks: Default::default(),
            path,
            _permit: self.permit,
        };
        let channels = Arc::downgrade(&session.tasks);
        let weak = Arc::downgrade(&pc);
        let roles = [
            Arc::new(Semaphore::new(1)),
            Arc::new(Semaphore::new(1)),
            Arc::new(Semaphore::new(1)),
        ];
        let remote = Arc::new(offer.sdp.clone());
        let grant = self.grant;
        let mobile = self.owner.0;
        pc.on_data_channel(Box::new(move |dc| {
            let role = match dc.label() {
                "station/browse" => Some(0),
                "station/detail" => Some(1),
                "station/files" => Some(2),
                _ => None,
            };
            let gate = role
                .filter(|_| {
                    dc.ordered()
                        && dc.max_packet_lifetime().is_none()
                        && dc.max_retransmits().is_none()
                        && !dc.negotiated()
                        && dc.protocol().is_empty()
                })
                .map(|idx| (idx, roles[idx].clone()));
            let (weak, remote, grant, channels, mobile, observed) = (
                weak.clone(),
                remote.clone(),
                grant.clone(),
                channels.clone(),
                mobile.clone(),
                observed.clone(),
            );
            Box::pin(async move {
                let Some((idx, gate)) = gate else {
                    let _ = dc.close().await;
                    return;
                };
                let channel = Arc::downgrade(&dc);
                dc.on_open(Box::new(move || {
                    Box::pin(async move {
                        let Some(dc) = channel.upgrade() else { return };
                        let accepted = async {
                            let access = mobile.upgrade().context("Station stopped")?;
                            let slot = access.slots.clone().try_acquire_owned()?;
                            // Each file RPC consumes its connection. The next
                            // OPEN can arrive before the preceding SCTP RESET.
                            let permit = if idx == 2 {
                                timeout(HANDSHAKE_DURATION, gate.acquire_owned()).await??
                            } else {
                                gate.try_acquire_owned()?
                            };
                            let pc = weak.upgrade().context("RTC session ended")?;
                            let dtls = pc.dtls_transport();
                            let leaf = dtls.get_remote_certificate().await;
                            ensure!(
                                MobileRtcContext::matches_certificate(&remote, &leaf),
                                "Wrong RTC device certificate"
                            );
                            let pair = dtls
                                .ice_transport()
                                .get_selected_candidate_pair()
                                .await
                                .context("No ICE pair")?;
                            let relay = pair.local.typ == RTCIceCandidateType::Relay
                                || pair.remote.typ == RTCIceCandidateType::Relay;
                            let raw = dc.detach().await?;
                            let size = NonZeroUsize::new(8192).unwrap();
                            let stream = polar_tunnel::rtc::from_detached(raw, size, size)?;
                            let tasks = channels.upgrade().context("RTC acceptor stopped")?;
                            let mut tasks = tasks.lock().expect("RTC channels");
                            while tasks.try_join_next().is_some() {}
                            observed.send_replace(Some(if relay {
                                RtcPath::Relay
                            } else {
                                RtcPath::Direct
                            }));
                            let channel = dc.clone();
                            tasks.spawn(async move {
                                let _permits = (slot, permit);
                                let _ = access.serve_over(stream, Some(grant)).await;
                                let _ = channel.close().await;
                            });
                            Ok::<(), anyhow::Error>(())
                        }
                        .await;
                        if accepted.is_err() {
                            let _ = dc.close().await;
                        }
                    })
                }));
            })
        }));
        let negotiate = async {
            pc.set_remote_description(RTCSessionDescription::offer(offer.sdp)?)
                .await?;
            let answer = pc.create_answer(None).await?;
            let mut gathered = pc.gathering_complete_promise().await;
            pc.set_local_description(answer).await?;
            gathered.recv().await;
            pc.local_description()
                .await
                .context("Missing Host RTC answer")
        };
        let remaining = self.context.expires_ms.saturating_sub(now_ms());
        ensure!(remaining > 0, "Expired RTC challenge");
        let answer = timeout(Duration::from_millis(remaining as u64), negotiate).await??;
        ensure!(now_ms() < self.context.expires_ms, "Expired RTC challenge");
        let signal =
            Step::Answer(&offer.signature).sign(self.context, answer.sdp, &access.signer)?;
        Ok((signal, session))
    }
}
