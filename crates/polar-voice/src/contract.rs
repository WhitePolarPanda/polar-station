use super::*;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceTranscribeRequest {
    pub(super) operation_id: String,
    pub(super) audio: Vec<u8>,
    #[serde(default, skip_serializing_if = "TranscriptionReference::is_empty")]
    pub(super) reference: TranscriptionReference,
}

impl VoiceTranscribeRequest {
    pub fn new(operation_id: impl Into<String>, audio: Vec<u8>) -> Self {
        Self {
            operation_id: operation_id.into(),
            audio,
            reference: TranscriptionReference::default(),
        }
    }

    pub fn with_reference(mut self, reference: TranscriptionReference) -> Self {
        self.reference = reference;
        self
    }

    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    pub fn audio(&self) -> &[u8] {
        &self.audio
    }
}

impl Drop for VoiceTranscribeRequest {
    fn drop(&mut self) {
        self.audio.zeroize();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceTranscribeResult {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceStreamFormat {
    pub encoding: String,
    pub input_sample_rate_hz: u32,
    pub channels: u8,
    pub frame_duration_ms: u16,
    pub rtp_clock_rate_hz: u32,
    pub samples_per_packet: u16,
}

impl VoiceStreamFormat {
    pub fn opus_16khz_mono() -> Self {
        Self {
            encoding: OPUS_ENCODING.to_string(),
            input_sample_rate_hz: OPUS_INPUT_SAMPLE_RATE_HZ,
            channels: OPUS_CHANNELS,
            frame_duration_ms: OPUS_FRAME_DURATION_MS,
            rtp_clock_rate_hz: OPUS_RTP_CLOCK_RATE_HZ,
            samples_per_packet: OPUS_SAMPLES_PER_PACKET,
        }
    }

    pub(super) fn is_canonical(&self) -> bool {
        self == &Self::opus_16khz_mono()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceStreamBeginRequest {
    pub(super) operation_id: String,
    pub(super) format: VoiceStreamFormat,
    #[serde(default, skip_serializing_if = "TranscriptionReference::is_empty")]
    pub(super) reference: TranscriptionReference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) instructions: Option<String>,
}

impl fmt::Debug for VoiceStreamBeginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceStreamBeginRequest")
            .field("operation_id", &self.operation_id)
            .field("format", &self.format)
            .field("reference", &self.reference)
            .field(
                "instruction_bytes",
                &self.instructions.as_ref().map(String::len),
            )
            .finish()
    }
}

impl VoiceStreamBeginRequest {
    pub fn new(operation_id: impl Into<String>, format: VoiceStreamFormat) -> Self {
        Self {
            operation_id: operation_id.into(),
            format,
            reference: TranscriptionReference::default(),
            instructions: None,
        }
    }
    pub fn with_reference(mut self, reference: TranscriptionReference) -> Self {
        self.reference = reference;
        self
    }
    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceStreamBeginResult {
    pub operation_id: String,
    pub next_sequence: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceStreamAppendRequest {
    pub(super) operation_id: String,
    pub(super) sequence: u32,
    pub(super) packet: Vec<u8>,
}

impl VoiceStreamAppendRequest {
    pub fn new(operation_id: impl Into<String>, sequence: u32, packet: Vec<u8>) -> Self {
        Self {
            operation_id: operation_id.into(),
            sequence,
            packet,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceOpusPacket {
    pub sequence: u32,
    pub payload: Vec<u8>,
}

impl VoiceOpusPacket {
    pub fn new(sequence: u32, payload: Vec<u8>) -> Self {
        Self { sequence, payload }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceStreamAppendResult {
    pub next_sequence: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceStreamCommitRequest {
    pub(super) operation_id: String,
    pub(super) packet_count: u32,
    pub(super) encoded_bytes: usize,
    pub(super) packet_sha256: String,
}

impl VoiceStreamCommitRequest {
    pub fn new(
        operation_id: impl Into<String>,
        packet_count: u32,
        encoded_bytes: usize,
        packet_sha256: impl Into<String>,
    ) -> Self {
        Self {
            operation_id: operation_id.into(),
            packet_count,
            encoded_bytes,
            packet_sha256: packet_sha256.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceStreamCommitResult {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceStreamAbortRequest {
    pub(super) operation_id: String,
}

impl VoiceStreamAbortRequest {
    pub fn new(operation_id: impl Into<String>) -> Self {
        Self {
            operation_id: operation_id.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceStreamAbortResult {
    pub aborted: bool,
}

pub struct VoicePcm {
    pub(super) bytes: Vec<u8>,
}

impl VoicePcm {
    pub(super) fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub const fn encoding(&self) -> &'static str {
        PCM_ENCODING
    }

    pub const fn sample_rate_hz(&self) -> u32 {
        PCM_SAMPLE_RATE_HZ
    }

    pub const fn channels(&self) -> u8 {
        PCM_CHANNELS
    }
}

impl Drop for VoicePcm {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}
