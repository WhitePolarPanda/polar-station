use super::*;
#[async_trait::async_trait]
pub trait VoiceTranscriptionProvider: Send + Sync {
    async fn transcribe_observed(
        &self,
        audio: VoicePcm,
        encoded: Option<buffered::VoiceOpusRecording>,
        reference: TranscriptionReference,
        observation: Option<inspection::InputObservation>,
    ) -> Result<String, VoiceError> {
        if let Some(o) = observation {
            o.emit(
                "provider",
                "unsupported",
                serde_json::json!({"reason":"This provider does not expose request inputs"}),
            )
            .await;
        }
        match encoded {
            Some(encoded) => {
                self.transcribe_opus_with_reference(encoded, reference)
                    .await
            }
            None => self.transcribe_with_reference(audio, reference).await,
        }
    }

    fn reference_support(&self) -> TranscriptionReferenceSupport {
        TranscriptionReferenceSupport::Unsupported
    }
    async fn transcribe_with_reference(
        &self,
        audio: VoicePcm,
        reference: TranscriptionReference,
    ) -> Result<String, VoiceError> {
        reference.require_support(TranscriptionReferenceSupport::Unsupported)?;
        self.transcribe(audio).await
    }
    async fn transcribe_opus_with_reference(
        &self,
        audio: buffered::VoiceOpusRecording,
        reference: TranscriptionReference,
    ) -> Result<String, VoiceError> {
        if reference.is_empty() {
            self.transcribe_opus(audio).await
        } else {
            self.transcribe_with_reference(audio.decode()?, reference)
                .await
        }
    }

    /// Provider-specific bounded batch capability; existing providers retain30s.
    fn maximum_audio_bytes(&self) -> usize {
        MAXIMUM_AUDIO_BYTES
    }
    async fn transcribe(&self, audio: VoicePcm) -> Result<String, VoiceError>;
    /// Packet-aware providers override this to avoid a decode/re-encode round trip.
    /// The default preserves existing PCM-only provider behavior.
    async fn transcribe_opus(
        &self,
        audio: buffered::VoiceOpusRecording,
    ) -> Result<String, VoiceError> {
        self.transcribe(audio.decode()?).await
    }
}

#[async_trait::async_trait]
pub trait VoiceStreamingTranscriptionProvider: Send + Sync {
    async fn begin_observed(
        &self,
        format: VoiceStreamFormat,
        reference: TranscriptionReference,
        instructions: Option<String>,
        observation: Option<inspection::InputObservation>,
    ) -> Result<Arc<dyn VoiceStreamingSession>, VoiceError> {
        if let Some(o) = observation {
            o.emit(
                "provider",
                "unsupported",
                serde_json::json!({"reason":"This provider does not expose request inputs"}),
            )
            .await;
        }
        self.begin_with_instructions(format, reference, instructions)
            .await
    }

    fn instructions_supported(&self) -> bool {
        false
    }
    async fn begin_with_instructions(
        &self,
        format: VoiceStreamFormat,
        reference: TranscriptionReference,
        instructions: Option<String>,
    ) -> Result<Arc<dyn VoiceStreamingSession>, VoiceError> {
        if instructions.is_some() {
            return Err(VoiceError::InstructionsUnsupported);
        }
        self.begin_with_reference(format, reference).await
    }

    fn reference_support(&self) -> TranscriptionReferenceSupport {
        TranscriptionReferenceSupport::Unsupported
    }
    async fn begin_with_reference(
        &self,
        format: VoiceStreamFormat,
        reference: TranscriptionReference,
    ) -> Result<Arc<dyn VoiceStreamingSession>, VoiceError> {
        reference.require_support(TranscriptionReferenceSupport::Unsupported)?;
        self.begin(format).await
    }

    /// Prepare a transport with the same base instructions used by begin.
    async fn prepare_with_instructions(
        &self,
        instructions: Option<String>,
    ) -> Result<(), VoiceError> {
        if instructions.is_some() {
            return Err(VoiceError::InstructionsUnsupported);
        }
        self.prepare().await
    }

    /// Optional transport-only preparation. It creates no recording or audio.
    async fn prepare(&self) -> Result<(), VoiceError> {
        Ok(())
    }
    async fn release_prepared(&self) {}
    /// Creates a recording-scoped provider session and returns only after its
    /// media path can accept packets.
    async fn begin(
        &self,
        format: VoiceStreamFormat,
    ) -> Result<Arc<dyn VoiceStreamingSession>, VoiceError>;
}

#[async_trait::async_trait]
pub trait VoiceStreamingSession: Send + Sync {
    async fn append(&self, packet: VoiceOpusPacket) -> Result<(), VoiceError>;
    async fn commit(&self, packet_count: u32) -> Result<String, VoiceError>;
    async fn abort(&self) -> Result<(), VoiceError>;
    /// A cumulative snapshot; observers may skip previews without losing confirmed text.
    fn transcript_updates(
        &self,
    ) -> Option<tokio::sync::watch::Receiver<transcription::TranscriptSnapshot>> {
        None
    }
}

/// Credential readiness, independent of installed capabilities or remote reachability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceReadiness {
    Ready,
    AuthRequired,
    Unavailable,
}

/// Nonblocking snapshot of the provider's existing authentication owner.
#[async_trait::async_trait]
pub trait VoiceReadinessProvider: Send + Sync {
    /// Refresh local credential metadata only; never perform provider network I/O.
    async fn refresh_readiness(&self) {}
    fn readiness(&self) -> VoiceReadiness;
    fn readiness_revision(&self) -> u64 {
        0
    }
}
