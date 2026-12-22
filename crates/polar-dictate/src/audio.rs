pub fn pcm_wav(pcm: &[u8]) -> anyhow::Result<Vec<u8>> {
    polar_voice_codec::wav::pcm_wav(pcm, crate::MAX_RECORDING_SAMPLES)
}
