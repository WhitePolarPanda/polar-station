use super::*;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceError {
    InputSignalStuck,
    InvalidAudio,
    InvalidOperation,
    ReferenceUnsupported,
    InstructionsUnsupported,
    OperationConflict,
    ProviderUnavailable,
    AuthRequired,
    Timeout,
    AudioConnectionTimeout,
    AudioConnectionLost,
    FinalTranscriptTimeout,
    
    TranscriptionFailed,
    InvalidStream,
    StreamNotFound,
    StreamIncomplete,
    MediaJitterExceeded,
    TranscriptionInvalid,
    TranscriptionEmpty,
    RateLimited {
        retry_after_ms: Option<u64>,
    },
    ProviderBlocked,
}

impl VoiceError {
    /// Whether the same complete input may be retried without user repair.
    /// This says nothing about retaining or discarding the caller's recording.
    /// Per-request result defects do not imply that later saved audio is unusable.
    pub const fn blocks_following_requests(&self) -> bool {
        !matches!(
            self,
            Self::InputSignalStuck
                | Self::TranscriptionEmpty
                | Self::TranscriptionInvalid
                | Self::InvalidAudio
        )
    }
    pub const fn retryable(&self) -> bool {
        matches!(
            self,
            Self::ProviderUnavailable
                | Self::Timeout
                | Self::AudioConnectionTimeout
                | Self::AudioConnectionLost
                | Self::FinalTranscriptTimeout
                | Self::TranscriptionFailed
                | Self::MediaJitterExceeded
                | Self::RateLimited { .. }
        )
    }

    /// Persist an actionable explanation without serializing provider response bodies.
    pub fn recording_message(&self) -> String {
        let detail = match self {
            Self::TranscriptionEmpty => "The service returned no text for this audio segment; saved audio can be retried".to_owned(),
            Self::TranscriptionInvalid => "The service returned an invalid transcription response; saved audio can be retried".to_owned(),
            Self::RateLimited {retry_after_ms:Some(delay)} => format!("The service is rate limited; retry after {} seconds. Saved audio is retained", delay.div_ceil(1000)),
            Self::RateLimited {retry_after_ms:None} => "The service is rate limited; wait before retrying. Saved audio is retained".to_owned(),
            Self::ProviderBlocked => "The service blocked this request; check network access before retrying. Saved audio is retained".to_owned(),
            _ => return self.code().to_owned(),
        };
        format!("{}: {detail}", self.code())
    }
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InputSignalStuck => "voice.input_signal_stuck",
            Self::InvalidAudio => "voice.invalid_audio",
            Self::InvalidOperation => "voice.invalid_operation",
            Self::ReferenceUnsupported => "voice.reference_unsupported",
            Self::InstructionsUnsupported => "voice.instructions_unsupported",
            Self::OperationConflict => "voice.operation_conflict",
            Self::ProviderUnavailable => "voice.provider_unavailable",
            Self::AuthRequired => "voice.auth_required",
            Self::Timeout => "voice.timeout",
            Self::AudioConnectionTimeout => "voice.audio_connection_timeout",
            Self::AudioConnectionLost => "voice.audio_connection_lost",
            Self::FinalTranscriptTimeout => "voice.final_transcript_timeout",
            
            Self::TranscriptionFailed => "voice.transcription_failed",
            Self::InvalidStream => "voice.invalid_stream",
            Self::StreamNotFound => "voice.stream_not_found",
            Self::StreamIncomplete => "voice.stream_incomplete",
            Self::MediaJitterExceeded => "voice.media_jitter_exceeded",
            Self::TranscriptionInvalid => "voice.transcription_invalid",
            Self::TranscriptionEmpty => "voice.transcription_empty",
            Self::RateLimited { .. } => "voice.rate_limited",
            Self::ProviderBlocked => "voice.provider_blocked",
        }
    }
}

impl fmt::Display for VoiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.code())
    }
}

impl Error for VoiceError {}
