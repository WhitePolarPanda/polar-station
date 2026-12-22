//! Direct file transcription. No account, retries, redirects or vendor-specific headers.
use polar_voice::{
    buffered::VoiceOpusRecording,
    inspection::{audio_digest, InputObservation},
    TranscriptionReference, VoiceError as Error, VoicePcm, VoiceTranscriptionProvider,
};
use polar_voice_profile::{Adapter, Format, Profile, Provider};
use reqwest::{
    header::{HeaderMap, HeaderValue, AUTHORIZATION},
    multipart::{Form, Part},
    Client,
};
use serde_json::{json, Value};
use std::time::Duration;
use zeroize::Zeroizing;

const LIMIT: usize = 40 * 32_000;

pub struct AudioTranscriptions {
    client: Client,
    base: String,
    model: String,
    format: Format,
}
impl AudioTranscriptions {
    pub fn new(provider: &Provider, profile: &Profile, key: Option<&str>) -> Result<Self, Error> {
        provider.validate().map_err(|_| Error::InvalidOperation)?;
        if provider.adapter != Adapter::AudioTranscriptions
            || profile.provider_id != provider.id
            || profile.model.trim().is_empty()
        {
            return Err(Error::InvalidOperation);
        }
        if provider.credential_ref.is_some() && key.is_none() {
            return Err(Error::AuthRequired);
        }
        let mut headers = HeaderMap::new();
        if let Some(key) = key {
            if key.trim().is_empty() {
                return Err(Error::AuthRequired);
            }
            let mut token =
                HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| Error::AuthRequired)?;
            token.set_sensitive(true);
            headers.insert(AUTHORIZATION, token);
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(90))
            .build()
            .map_err(|_| Error::ProviderUnavailable)?;
        Ok(Self {
            client,
            base: provider.base_url.trim_end_matches('/').to_owned(),
            model: profile.model.clone(),
            format: profile.format,
        })
    }
    async fn send(
        &self,
        bytes: Vec<u8>,
        observation: Option<InputObservation>,
    ) -> Result<String, Error> {
        let (file, mime) = match self.format {
            Format::Webm => ("speech.webm", "audio/webm"),
            Format::Wav => ("speech.wav", "audio/wav"),
        };
        if let Some(o) = &observation {
            o.emit(
                "transcribe",
                "prepared",
                json!({"format":mime,"audio_bytes":bytes.len(),"blake3":audio_digest(&bytes)}),
            )
            .await;
        }
        let part = Part::bytes(bytes)
            .file_name(file)
            .mime_str(mime)
            .map_err(|_| Error::InvalidAudio)?;
        let form = Form::new()
            .part("file", part)
            .text("model", self.model.clone())
            .text("response_format", "json");
        let response = self
            .client
            .post(format!("{}/audio/transcriptions", self.base))
            .multipart(form)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    Error::Timeout
                } else {
                    Error::ProviderUnavailable
                }
            })?;
        let result = read_json(response, 64 * 1024).await?;
        let text = result["text"]
            .as_str()
            .ok_or(Error::TranscriptionInvalid)?
            .trim();
        if text.is_empty() {
            return Err(Error::TranscriptionEmpty);
        }
        if let Some(o) = observation {
            o.emit(
                "transcribe",
                "completed",
                json!({"text_chars":text.chars().count()}),
            )
            .await;
        }
        Ok(text.to_owned())
    }
}
async fn read_json(mut response: reqwest::Response, limit: usize) -> Result<Value, Error> {
    match response.status().as_u16() {
        200..=299 => (),
        401 | 403 => return Err(Error::AuthRequired),
        429 => {
            return Err(Error::RateLimited {
                retry_after_ms: response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()?.parse::<u64>().ok()?.checked_mul(1000)),
            })
        }
        500..=599 => return Err(Error::ProviderUnavailable),
        _ => return Err(Error::TranscriptionFailed),
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::TranscriptionFailed)?
    {
        if chunk.len() > limit - body.len() {
            return Err(Error::TranscriptionInvalid);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| Error::TranscriptionInvalid)
}
#[async_trait::async_trait]
impl VoiceTranscriptionProvider for AudioTranscriptions {
    fn maximum_audio_bytes(&self) -> usize {
        LIMIT
    }
    async fn transcribe(&self, pcm: VoicePcm) -> Result<String, Error> {
        self.transcribe_observed(pcm, None, Default::default(), None)
            .await
    }
    async fn transcribe_observed(
        &self,
        pcm: VoicePcm,
        encoded: Option<VoiceOpusRecording>,
        reference: TranscriptionReference,
        observation: Option<InputObservation>,
    ) -> Result<String, Error> {
        if !reference.is_empty() {
            return Err(Error::ReferenceUnsupported);
        }
        let format = self.format;
        let audio = tokio::task::spawn_blocking(move || match format {
            Format::Wav => polar_voice_codec::wav::pcm_wav(pcm.as_bytes(), (LIMIT / 2) as u64)
                .map_err(|_| Error::InvalidAudio),
            Format::Webm => {
                if let Some(audio) = encoded {
                    polar_voice_codec::webm::opus_to_webm(audio.packets())
                } else {
                    let packets = polar_voice::transcription::PcmOpusEncoder::new()?
                        .append(pcm.as_bytes(), true)?;
                    polar_voice_codec::webm::opus_to_webm(
                        packets.iter().map(|p| p.payload.as_slice()),
                    )
                }
            }
        })
        .await
        .map_err(|_| Error::TranscriptionFailed)??;
        self.send(audio, observation).await
    }
}
