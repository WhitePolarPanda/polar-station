//! Codex-backed adapter for the provider-independent Polar Voice domain.
//!
//! This is the only Polar Voice crate allowed to know Codex authentication or
//! provider-private Realtime/WebRTC details. Batch transcription, packet playout
//! and streaming lifecycle have separate modules behind the shared Voice contracts.

mod auth;
use auth::{SnapshotAuth,VaultAuth};
mod media;
use media::{CleanupTasks,ProviderResources,ServerMediaPeer};
pub mod dictate;
pub mod realtime;
mod jitter;
mod streaming;
mod media_diagnostics;
mod rtcp;
pub use jitter::{ProviderJitterBuffer, ProviderJitterStats, JitterPlayout, OPUS_SILENCE_PACKET};
pub use streaming::merge_transcript_segments;
use streaming::wait_for_transcript;


use std::{
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use bytes::Bytes;
use codex_api::{
    build_session_headers, AuthError, AuthProvider, Provider, RealtimeCallClient, RealtimeEventParser,
    RealtimeOutputModality, RealtimeSessionConfig, RealtimeSessionMode, RealtimeWebsocketClient,
    RealtimeWebsocketConnection, ReqwestTransport, RetryConfig, SharedAuthProvider,
};
use codex_http_client::{ClientRouteClass, HttpClientFactory, OutboundProxyPolicy};
use codex_login::{default_client, AuthManager, AuthRouteConfig, CodexAuth};
pub use codex_login::{AuthCredentialsStoreMode, AuthKeyringBackendKind};
use codex_protocol::{protocol::RealtimeEvent, SessionId};
use http::{HeaderMap, HeaderValue};
use polar_voice::{
    VoiceError, VoicePcm, VoiceTranscriptionProvider,
};
use ropus::{Application, Channels, Encoder};
use tokio::sync::{Mutex, watch};
use webrtc::{
    api::{
        media_engine::MediaEngine, APIBuilder,
    },
    media::Sample,
    peer_connection::{
        configuration::RTCConfiguration, peer_connection_state::RTCPeerConnectionState,
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::rtp_codec::RTCRtpCodecCapability,
    track::track_local::{track_local_static_sample::TrackLocalStaticSample, TrackLocal},
};
use tracing::Instrument;
use zeroize::Zeroize;

const CHATGPT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";
const OPENAI_V1_BASE_URL: &str = "https://api.openai.com/v1";
const ORIGINATOR: &str = "polar_voice";
const REALTIME_MODEL: &str = "gpt-live-1-codex";
const OPUS_SAMPLE_RATE_HZ: u32 = 48_000;
const OPUS_SAMPLES_PER_FRAME: usize = 960;
const OPUS_FRAME_DURATION: Duration = Duration::from_millis(20);
const TRANSCRIPT_WAIT: Duration = Duration::from_secs(60);
#[derive(Clone)]
pub struct CodexVoiceProvider {
    auth: Arc<auth::VoiceAuth>,
    prepared: Arc<streaming::PreparedCalls>,
    cleanup: Arc<CleanupTasks>,
}

impl CodexVoiceProvider {
    /// Loads the explicitly supplied node voice home and reuses its native AuthManager
    /// across all transcription calls.
    pub async fn from_codex_home(codex_home: PathBuf) -> Self {
        Self::from_codex_auth_store(
            codex_home,
            AuthCredentialsStoreMode::File,
            AuthKeyringBackendKind::default(),
        )
        .await
    }

    /// Reuse an existing native login in its configured store, without copying
    /// credentials to another owner. Product composition supplies the same
    /// store/backend options as the local Codex configuration.
    pub async fn from_codex_auth_store(
        codex_home: PathBuf,
        store: AuthCredentialsStoreMode,
        keyring_backend: AuthKeyringBackendKind,
    ) -> Self {
        let http_client_factory = HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault);
        let auth_route_config =
            AuthRouteConfig::from_http_client_factory(http_client_factory.clone());
        let auth_manager = Arc::new(
            AuthManager::new(
                codex_home,
                /*enable_codex_api_key_env*/ false,
                store,
                /*forced_chatgpt_workspace_id*/ None,
                /*chatgpt_base_url*/ None,
                keyring_backend,
                auth_route_config,
            )
            .await,
        );
        Self::from_auth_manager(auth_manager)
    }

    /// Reuse the Host-owned account, including its policy-bound HTTP factory.
    pub fn from_auth_manager(auth_manager: Arc<AuthManager>) -> Self {
        let http_client_factory = auth_manager.http_client_factory();
        Self {
            prepared: Arc::default(),
            cleanup: Arc::default(),
            auth:Arc::new(auth::VoiceAuth {auth_manager: Some(auth_manager),
            vault_auth: None,
            http_client_factory,}),
        }
    }

    /// Installed product composition: Vault is the only persistent auth owner.
    pub async fn from_vault(
        vault: Arc<polar_vault::PolarVault>,
        scope: String,
        name: String,
    ) -> Self {
        let provider = Self {
            prepared: Arc::default(),
            cleanup: Arc::default(),
            auth:Arc::new(auth::VoiceAuth {auth_manager: None,
            vault_auth: Some(Arc::new(VaultAuth {
                vault,
                scope,
                name,
                snapshot: std::sync::RwLock::new(None),
                rejected: std::sync::RwLock::new(None),
                revision: std::sync::atomic::AtomicU64::new(0),
            })),
            http_client_factory: HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),}),
        };
        provider.auth.vault_auth.as_ref().unwrap().refresh().await;
        provider
    }

    pub fn auth_manager(&self) -> Option<&Arc<AuthManager>> {
        self.auth.auth_manager.as_ref()
    }

    async fn transcribe_complete_pcm(&self, audio: &[u8]) -> Result<String, VoiceError> {
        let mut resources = self.connect_media_session().await?;
        let result = async {
            resources
                .peer()
                .replay_pcm(audio)
                .await
                .map_err(|_| voice_failure("media_replay", VoiceError::TranscriptionFailed))?;
            resources.sideband().writer().send_payload(serde_json::json!({"type":"session.close"}).to_string())
                .await.map_err(|_| VoiceError::TranscriptionFailed)?;
            wait_for_transcript(&resources).await
        }
        .await;

        resources.close_all().await;
        result
    }

    async fn connect_media_session(&self) -> Result<ProviderResources, VoiceError> {
        self.connect_transcription_session(None).await
    }

    async fn connect_transcription_session(&self, instructions: Option<&str>) -> Result<ProviderResources, VoiceError> {
        self.connect_media_session_for(None, None, instructions).await
    }

    async fn connect_media_session_for(
        &self,
        request: Option<&polar_voice::realtime::VoiceRealtimeStart>,
        output: Option<Arc<realtime::AudioQueue>>,
        instructions: Option<&str>,
    ) -> Result<ProviderResources, VoiceError> {
        let snapshot = self.auth.request_auth().await?;
        self.connect_media_with_auth(request, output, instructions, snapshot, None).await
    }

    async fn connect_media_with_auth(
        &self,
        request: Option<&polar_voice::realtime::VoiceRealtimeStart>,
        output: Option<Arc<realtime::AudioQueue>>,
        instructions: Option<&str>,
        snapshot: Arc<SnapshotAuth>,
        slot: Option<tokio::sync::OwnedSemaphorePermit>,
    ) -> Result<ProviderResources, VoiceError> {
        let auth_provider: SharedAuthProvider = snapshot.clone();
        let call_provider = chatgpt_provider();
        let request_url = call_provider.url_for_path("realtime/calls");
        let http_client = default_client::create_client_for_route(
            &self.auth.http_client_factory,
            &request_url,
            ClientRouteClass::Api,
            default_client::ClientRedirectPolicy::Default,
        )
        .map_err(|_| voice_failure("http_client", VoiceError::ProviderUnavailable))?;
        let transport = ReqwestTransport::from_http_client(http_client);

        let peer = ServerMediaPeer::new_with_channels(if request.is_some() { 2 } else { 1 })
            .await
            .map_err(|_| voice_failure("peer_create", VoiceError::ProviderUnavailable))?;
        let mut resources = ProviderResources::new(peer, self.cleanup.clone());
        resources.slot = slot;
        resources.auth_scope=Some(snapshot.clone());
        resources.stream_instructions = instructions.map(str::to_owned);
        if let Some(output) = output {
            realtime::attach_output(&resources.peer().peer, output);
        }
        let trace = resources.trace.clone();
        let connect_result = async {
            let mut stage_started = std::time::Instant::now();
            let offer = resources
                .peer()
                .create_offer()
                .await
                .map_err(|_| voice_failure("offer_create", VoiceError::TranscriptionFailed))?;
            media_diagnostics::connection_stage("offer_created", &mut stage_started);
            let session_id = provider_correlation_id();
            let thread_correlation_id = provider_correlation_id();
            let session = if let Some(request) = request {
                realtime::session_config(request, &thread_correlation_id)
            } else {
                transcription_session(&thread_correlation_id, instructions)
            };
            resources.stream_input = serde_json::json!({"instructions":session.instructions,"instruction_source":if instructions.is_some(){"override"}else{"default"}});
            let call_headers = realtime_call_headers(&session_id, &thread_correlation_id);
            let call =
                RealtimeCallClient::new(transport, call_provider, Arc::clone(&auth_provider))
                    .create_with_session_and_headers(offer, session.clone(), call_headers)
                    .await
                    .map_err(|error| {
                        provider_api_failure("call_create", &error, VoiceError::TranscriptionFailed)
                    })?;

            media_diagnostics::connection_stage("call_created", &mut stage_started);
            let mut sideband_headers = realtime_call_headers(&session_id, &thread_correlation_id);
            sideband_headers.extend(auth_provider.to_auth_headers().map_err(|_| VoiceError::AuthRequired)?);
            let sideband =
                RealtimeWebsocketClient::new(sideband_provider(), self.auth.http_client_factory.clone())
                    .connect_webrtc_sideband(
                        session,
                        &call.call_id,
                        sideband_headers,
                        default_client::default_headers(),
                        codex_api::RealtimeTranscriptState::default(),
                    )
                    .await
                    .map_err(|error| {
                        provider_api_failure(
                            "sideband_connect",
                            &error,
                            VoiceError::TranscriptionFailed,
                        )
                    })?;
            resources.install_sideband(sideband);
            media_diagnostics::connection_stage("sideband_connected", &mut stage_started);

            resources
                .peer()
                .apply_answer(call.sdp)
                .await
                .map_err(|_| voice_failure("answer_apply", VoiceError::TranscriptionFailed))?;
            media_diagnostics::connection_stage("answer_applied", &mut stage_started);
            resources.peer().wait_until_connected().await?;
            media_diagnostics::connection_stage("peer_connected", &mut stage_started);
            Ok(())
        }
        .instrument(trace)
        .await;
        match connect_result {
            Ok(()) => Ok(resources),
            Err(error) => {
                if error == VoiceError::AuthRequired {
                    self.auth.reject_auth(snapshot);
                }
                resources.close_all().await;
                Err(error)
            }
        }
    }
}

#[async_trait::async_trait]
impl VoiceTranscriptionProvider for CodexVoiceProvider {
    async fn transcribe(&self, audio: VoicePcm) -> Result<String, VoiceError> {
        self.transcribe_complete_pcm(audio.as_bytes()).await
    }
}

fn chatgpt_provider() -> Provider {
    provider_for_base(CHATGPT_CODEX_BASE_URL)
}

fn sideband_provider() -> Provider {
    provider_for_base(OPENAI_V1_BASE_URL)
}

fn provider_for_base(base_url: &str) -> Provider {
    let mut headers = HeaderMap::new();
    headers.insert("version", HeaderValue::from_static("0.0.0"));
    Provider {
        name: "OpenAI".to_string(),
        base_url: base_url.to_string(),
        query_params: None,
        headers,
        retry: RetryConfig {
            max_attempts: 2,
            base_delay: Duration::from_millis(250),
            retry_429: true,
            retry_5xx: true,
            retry_transport: true,
        },
        stream_idle_timeout: Duration::from_secs(45),
    }
}

fn transcription_session(realtime_session_id: &str, instructions: Option<&str>) -> RealtimeSessionConfig {
    RealtimeSessionConfig {
        instructions: instructions.unwrap_or_default().to_owned(),
        initial_items: Vec::new(),
        model: Some(REALTIME_MODEL.to_string()),
        session_id: Some(realtime_session_id.to_string()),
        event_parser: RealtimeEventParser::FramelessBidi,
        session_mode: RealtimeSessionMode::Conversational,
        output_modality: RealtimeOutputModality::Audio,
        delegation_ack_filler: None,
    }
}

fn realtime_call_headers(session_id: &str, thread_correlation_id: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("openai-alpha", HeaderValue::from_static("quicksilver=v2"));
    if let Ok(value) = HeaderValue::from_str(thread_correlation_id) {
        headers.insert("x-session-id", value);
    }
    headers.extend(build_session_headers(
        Some(session_id.to_string()),
        Some(thread_correlation_id.to_string()),
    ));
    default_client::add_originator_header(&mut headers, ORIGINATOR);
    headers
}

fn provider_correlation_id() -> String {
    SessionId::new().to_string()
}

#[async_trait::async_trait]
impl polar_voice::VoiceReadinessProvider for CodexVoiceProvider {
    async fn refresh_readiness(&self) {
        if let Some(vault) = self.auth.vault_auth.as_ref() {
            vault.refresh().await;
        }
    }
    fn readiness_revision(&self) -> u64 {
        if let Some(vault) = self.auth.vault_auth.as_ref() {
            vault.revision.load(std::sync::atomic::Ordering::Acquire)
        } else {
            self.auth.auth_manager
                .as_ref()
                .map(|m| *m.auth_change_receiver().borrow())
                .unwrap_or(0)
        }
    }
    fn readiness(&self) -> polar_voice::VoiceReadiness {
        let usable = if let Some(vault) = self.auth.vault_auth.as_ref() {
            let snapshot = vault.snapshot.read().unwrap();
            snapshot.is_some() && *snapshot != *vault.rejected.read().unwrap()
        } else {
            self.auth.auth_manager.as_ref().is_some_and(|manager| {
                manager.auth_cached().is_some_and(|auth| {
                    auth.uses_codex_backend() && manager.refresh_failure_for_auth(&auth).is_none()
                })
            })
        };
        if usable {
            polar_voice::VoiceReadiness::Ready
        } else {
            polar_voice::VoiceReadiness::AuthRequired
        }
    }
}





fn voice_failure(stage: &str, error: VoiceError) -> VoiceError {
    if std::env::var_os("POLAR_VOICE_STAGE_DIAGNOSTICS").is_some() {
        tracing::warn!(target: "polar_dictate::latency", event="voice.provider_failure", stage, code=error.code());
    }
    error
}

fn provider_api_failure(
    stage: &str,
    provider_error: &codex_api::ApiError,
    error: VoiceError,
) -> VoiceError {
    if std::env::var_os("POLAR_VOICE_STAGE_DIAGNOSTICS").is_some() {
        let kind = match provider_error {
            codex_api::ApiError::Api { status, .. } => format!("api_status_{status}"),
            codex_api::ApiError::Transport(transport) => match transport {
                codex_http_client::TransportError::Http { status, .. } => {
                    format!("http_status_{status}")
                }
                codex_http_client::TransportError::RetryLimit => "retry_limit".to_string(),
                codex_http_client::TransportError::Timeout => "transport_timeout".to_string(),
                codex_http_client::TransportError::Network(_) => "network".to_string(),
                codex_http_client::TransportError::Connection(_) => "connection".to_string(),
                codex_http_client::TransportError::Build(_) => "request_build".to_string(),
                codex_http_client::TransportError::Policy(_) => "network_policy".to_string(),
                codex_http_client::TransportError::ResponseTooLarge { .. } => {
                    "response_too_large".to_string()
                }
            },
            codex_api::ApiError::Stream(message) if message.contains("403") => {
                "stream_http_403".to_string()
            }
            codex_api::ApiError::Stream(message) if message.contains("401") => {
                "stream_http_401".to_string()
            }
            codex_api::ApiError::Stream(message) if message.contains("TLS") => {
                "stream_tls".to_string()
            }
            codex_api::ApiError::Stream(_) => "stream".to_string(),
            codex_api::ApiError::InvalidRequest { .. } => "invalid_request".to_string(),
            codex_api::ApiError::RateLimit(_) => "rate_limit".to_string(),
            codex_api::ApiError::QuotaExceeded => "quota_exceeded".to_string(),
            codex_api::ApiError::ServerOverloaded { .. } => "server_overloaded".to_string(),
            _ => "provider_error".to_string(),
        };
        tracing::warn!(target: "polar_dictate::latency", event="voice.provider_api_failure", stage, kind);
    }
    let status = match provider_error {
        codex_api::ApiError::Api { status, .. } => Some(*status),
        codex_api::ApiError::Transport(codex_http_client::TransportError::Http {
            status, ..
        }) => Some(*status),
        _ => None,
    };
    if matches!(
        status,
        Some(http::StatusCode::UNAUTHORIZED | http::StatusCode::FORBIDDEN)
    ) {
        VoiceError::AuthRequired
    } else {
        error
    }
}

pub fn upsample_pcm16_16k_to_48k(input: &[i16]) -> Vec<i16> {
    input
        .iter()
        .flat_map(|sample| [*sample, *sample, *sample])
        .collect()
}

pub fn pcm16le_to_opus_frames(pcm: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    if !pcm.len().is_multiple_of(2) {
        return Err("unaligned pcm16le".to_string());
    }
    let (samples, _) = pcm.as_chunks::<2>();
    let samples = samples
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect::<Vec<_>>();
    let upsampled = upsample_pcm16_16k_to_48k(&samples);
    opus_frames_from_48k_samples(&upsampled)
}

fn opus_frames_from_48k_samples(samples: &[i16]) -> Result<Vec<Vec<u8>>, String> {
    let mut encoder = Encoder::builder(OPUS_SAMPLE_RATE_HZ, Channels::Mono, Application::Voip)
        .build()
        .map_err(|error| error.to_string())?;
    let mut frames = Vec::with_capacity(samples.len().div_ceil(OPUS_SAMPLES_PER_FRAME));
    for chunk in samples.chunks(OPUS_SAMPLES_PER_FRAME) {
        let mut padded = [0_i16; OPUS_SAMPLES_PER_FRAME];
        padded[..chunk.len()].copy_from_slice(chunk);
        let mut output = [0_u8; 1_275];
        let encoded = encoder
            .encode(&padded, &mut output)
            .map_err(|error| error.to_string())?;
        frames.push(output[..encoded].to_vec());
    }
    Ok(frames)
}


