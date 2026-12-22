use polar_voice::VoiceError;
use zeroize::Zeroizing;
const MAX_DICTATE_PACKETS: usize = 2000;
pub const MAX_WEBM_BYTES: usize = 1024 * 1024;
/// libwebm owns container serialization. This sink bounds output growth even
/// for maximum-size valid packets; intermediate compressed audio is zeroed.
#[derive(Default)]
struct WebmSink(Zeroizing<Vec<u8>>);
impl std::io::Write for WebmSink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_WEBM_BYTES.saturating_sub(self.0.len()) {
            return Err(std::io::Error::other("WebM recording exceeds limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn opus_to_webm<'a>(
    packets: impl ExactSizeIterator<Item = &'a [u8]>,
) -> Result<Vec<u8>, VoiceError> {
    use webm::mux::{AudioCodecId, SegmentBuilder, SegmentMode, Writer};
    let count = packets.len();
    if !(polar_voice::MINIMUM_SPEECH_PACKETS as usize..=MAX_DICTATE_PACKETS).contains(&count) {
        return Err(VoiceError::InvalidAudio);
    }
    let builder = SegmentBuilder::new(Writer::new_non_seek(WebmSink::default()))
        .map_err(|_| VoiceError::InvalidAudio)?
        .set_mode(SegmentMode::Live)
        .map_err(|_| VoiceError::InvalidAudio)?;
    // Opus decoding clock is 48 kHz; original capture rate is informational in
    // OpusHead. No pre-skip is invented: the existing wire has no delay metadata.
    let (builder, track) = builder
        .add_audio_track(48_000, 1, AudioCodecId::Opus, None)
        .map_err(|_| VoiceError::InvalidAudio)?;
    let mut head = Vec::from(&b"OpusHead"[..]);
    head.extend_from_slice(&[1, 1]); // version, mono, channel mapping family 0
    head.extend_from_slice(&0u16.to_le_bytes());
    head.extend_from_slice(&16_000u32.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);
    let mut segment = builder
        .set_codec_private(track, &head)
        .map_err(|_| VoiceError::InvalidAudio)?
        .build();
    for (index, packet) in packets.enumerate() {
        if packet.is_empty()
            || packet.len() > polar_voice::MAXIMUM_OPUS_PACKET_BYTES
            || ropus::opus::decoder::opus_packet_get_nb_samples(packet, 48_000) != Ok(960)
        {
            return Err(VoiceError::InvalidAudio);
        }
        segment
            .add_frame(track, packet, index as u64 * 20_000_000, true)
            .map_err(|_| VoiceError::InvalidAudio)?;
    }
    let mut sink = segment
        .finalize(Some(count as u64 * 20_000_000))
        .map_err(|_| VoiceError::InvalidAudio)?
        .into_inner();
    Ok(std::mem::take(&mut *sink.0))
}


