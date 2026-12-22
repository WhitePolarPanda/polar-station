use super::*;
#[derive(Default)]
pub(super) struct CleanupTasks(std::sync::Mutex<tokio::task::JoinSet<()>>);
impl CleanupTasks {
    pub(super) fn spawn(&self, future: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut tasks = self.0.lock().unwrap_or_else(|error| error.into_inner());
        while tasks.try_join_next().is_some() {}
        tasks.spawn(future);
    }
}

pub(super) struct ProviderResources {
    pub(super) trace: tracing::Span,
    pub(super) cleanup: Arc<CleanupTasks>,
    pub(super) auth_scope: Option<Arc<SnapshotAuth>>,
    pub(super) stream_instructions: Option<String>,
    pub(super) stream_input: serde_json::Value,
    pub(super) peer: Option<ServerMediaPeer>,
    pub(super) sideband: Option<RealtimeWebsocketConnection>,
    pub(super) slot: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl ProviderResources {
    pub(super) fn new(peer: ServerMediaPeer, cleanup: Arc<CleanupTasks>) -> Self {
        Self {
            trace: if media_diagnostics::enabled() {
                tracing::info_span!(target: "polar_dictate::latency", "voice_session", attempt_id=%provider_correlation_id())
            } else {
                tracing::Span::none()
            },
            cleanup,
            auth_scope: None,
            stream_instructions: None,
            stream_input: serde_json::Value::Null,
            peer: Some(peer),
            sideband: None,
            slot: None,
        }
    }

    /// Inspect only already-queued protocol events; never wait or poll on a timer.
    pub(super) async fn prepared_usable(
        &self,
        auth: &Arc<SnapshotAuth>,
        instructions: Option<&str>,
    ) -> bool {
        if self.stream_instructions.as_deref() != instructions
            || self.auth_scope.as_ref() != Some(auth)
            || self.peer().peer.connection_state() != RTCPeerConnectionState::Connected
        {
            return false;
        }
        loop {
            let event = tokio::select! {
                biased;
                event=self.sideband().next_event()=>Some(event),
                _=std::future::ready(())=>None,
            };
            match event {
                None => return true,
                Some(Ok(Some(RealtimeEvent::SessionUpdated { .. }))) => {}
                _ => return false, // Never carry prior audio/text or an ended session into capture.
            }
        }
    }

    pub(super) fn peer(&self) -> &ServerMediaPeer {
        match self.peer.as_ref() {
            Some(peer) => peer,
            None => unreachable!("Polar Voice media peer already closed"),
        }
    }

    pub(super) fn install_sideband(&mut self, sideband: RealtimeWebsocketConnection) {
        self.sideband = Some(sideband);
    }

    pub(super) fn sideband(&self) -> &RealtimeWebsocketConnection {
        match self.sideband.as_ref() {
            Some(sideband) => sideband,
            None => unreachable!("Polar Voice sideband not installed"),
        }
    }

    pub(super) fn schedule_close(&mut self) -> tokio::sync::oneshot::Receiver<()> {
        let sideband = self.sideband.take();
        let peer = self.peer.take();
        let slot = self.slot.take();
        let (done, completion) = tokio::sync::oneshot::channel();
        // The provider owns the task even when the caller's wait is cancelled.
        self.cleanup.spawn(async move {
            tokio::join!(
                async {
                    if let Some(sideband) = sideband {
                        match tokio::time::timeout(Duration::from_secs(5), sideband.close()).await {
                            Ok(Ok(_)) => {},
                            _ => tracing::error!("Voice sideband close failed or timed out"),
                        }
                    }
                },
                async {
                    if let Some(peer) = peer {
                        let closing = peer.close();
                        tokio::pin!(closing);
                        let result = tokio::select! {
                            result = &mut closing => result,
                            _ = tokio::time::sleep(Duration::from_secs(5)) => {
                                // Timing out must not drop cleanup while WebRTC still
                                // owns a gathering task that can create new sockets.
                                tracing::error!("Voice media close is slow; retaining cleanup ownership");
                                closing.await
                            }
                        };
                        if let Err(error) = result {
                            tracing::error!(?error, "Voice media close failed");
                        }
                    }
                },
            );
            drop(slot);
            let _ = done.send(());
        });
        completion
    }

    pub(super) async fn close_all(&mut self) {
        let _ = self.schedule_close().await;
    }
}

impl Drop for ProviderResources {
    fn drop(&mut self) {
        if (self.sideband.is_some() || self.peer.is_some())
            && tokio::runtime::Handle::try_current().is_ok()
        {
            drop(self.schedule_close());
        }
    }
}

pub(super) struct ServerMediaPeer {
    pub(super) peer: Arc<webrtc::peer_connection::RTCPeerConnection>,
    pub(super) track: Arc<TrackLocalStaticSample>,
    pub(super) state: watch::Receiver<RTCPeerConnectionState>,
    pub(super) rtcp_task: tokio::task::JoinHandle<()>,
    pub(super) gathering_task:
        Mutex<Option<tokio::task::JoinHandle<Result<String, webrtc::Error>>>>,
}

impl Drop for ServerMediaPeer {
    fn drop(&mut self) {
        self.rtcp_task.abort();
    }
}

impl ServerMediaPeer {
    pub(super) async fn new_with_channels(channels: u16) -> Result<Self, webrtc::Error> {
        let mut media_engine = MediaEngine::default();
        media_engine.register_default_codecs()?;
        let registry = rtcp::registry(&mut media_engine)?;
        let api = APIBuilder::new()
            .with_media_engine(media_engine)
            .with_interceptor_registry(registry)
            .build();
        Self::new_with_api(api, channels).await
    }

    pub(super) async fn new_with_api(
        api: webrtc::api::API,
        channels: u16,
    ) -> Result<Self, webrtc::Error> {
        let peer = Arc::new(api.new_peer_connection(RTCConfiguration::default()).await?);
        let track = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: "audio/opus".to_string(),
                clock_rate: OPUS_SAMPLE_RATE_HZ,
                channels,
                ..Default::default()
            },
            "polar-voice-audio".to_string(),
            "polar-voice".to_string(),
        ));
        let sender = peer
            .add_track(Arc::clone(&track) as Arc<dyn TrackLocal + Send + Sync>)
            .await?;
        let rtcp_task = tokio::spawn(async move {
            let mut buffer = vec![0_u8; 1_500];
            while sender.read(&mut buffer).await.is_ok() {}
        });

        let (state_tx, state) = watch::channel(RTCPeerConnectionState::New);
        peer.on_peer_connection_state_change(Box::new(move |state| {
            state_tx.send_replace(state);
            Box::pin(async {})
        }));

        Ok(Self {
            peer,
            track,
            state,
            rtcp_task,
            gathering_task: Mutex::new(None),
        })
    }

    pub(super) async fn create_offer(&self) -> Result<String, webrtc::Error> {
        let mut task = self.gathering_task.lock().await;
        let peer = self.peer.clone();
        // webrtc 0.17 starts an internal gathering task that close() does not
        // join or reliably cancel. Keep the whole offer operation alive across
        // caller cancellation, then join it before closing the media peer.
        *task = Some(tokio::spawn(async move {
            let offer = peer.create_offer(None).await?;
            let mut gathering_complete = peer.gathering_complete_promise().await;
            peer.set_local_description(offer).await?;
            let _ = gathering_complete.recv().await;
            peer.local_description()
                .await
                .map(|description| description.sdp)
                .ok_or(webrtc::Error::ErrConnectionClosed)
        }));
        let result = task.as_mut().expect("offer task installed").await;
        task.take();
        result.map_err(|_| webrtc::Error::ErrConnectionClosed)?
    }

    pub(super) async fn apply_answer(&self, sdp: String) -> Result<(), webrtc::Error> {
        self.peer
            .set_remote_description(RTCSessionDescription::answer(sdp)?)
            .await
    }

    pub(super) async fn wait_until_connected(&self) -> Result<(), VoiceError> {
        let mut state = self.state.clone();
        tokio::time::timeout(Duration::from_secs(10), wait_for_peer(&mut state, true))
            .await
            .map_err(|_| voice_failure("peer_connect", VoiceError::AudioConnectionTimeout))?
            .map_err(|_| voice_failure("peer_connect_terminal", VoiceError::AudioConnectionLost))
    }

    pub(super) async fn replay_pcm(&self, pcm: &[u8]) -> Result<(), String> {
        let mut frames = pcm16le_to_opus_frames(pcm)?;
        let silence = vec![0_i16; OPUS_SAMPLES_PER_FRAME * 15];
        frames.extend(opus_frames_from_48k_samples(&silence)?);
        self.write_opus_packets(&frames).await
    }

    pub(super) async fn write_opus_packets(&self, packets: &[Vec<u8>]) -> Result<(), String> {
        for packet in packets {
            self.write_opus_packet(packet).await?;
            tokio::time::sleep(OPUS_FRAME_DURATION).await;
        }
        Ok(())
    }

    pub(super) async fn write_opus_packet(&self, packet: &[u8]) -> Result<(), String> {
        self.track
            .write_sample(&Sample {
                data: Bytes::copy_from_slice(packet),
                duration: OPUS_FRAME_DURATION,
                ..Default::default()
            })
            .await
            .map_err(|error| error.to_string())
    }

    pub(super) async fn close(&self) -> Result<(), webrtc::Error> {
        if let Some(task) = self.gathering_task.lock().await.take() {
            let _ = task.await;
        }
        self.peer.close().await
    }
}

pub(super) async fn wait_for_peer(
    state: &mut watch::Receiver<RTCPeerConnectionState>,
    ready: bool,
) -> Result<(), ()> {
    loop {
        match *state.borrow_and_update() {
            RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => return Err(()),
            RTCPeerConnectionState::Connected if ready => return Ok(()),
            _ => {}
        }
        state.changed().await.map_err(|_| ())?;
    }
}


