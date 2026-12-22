use super::*;
#[derive(Debug, Clone)]
pub struct VoiceRuntimeConfig {
    pub maximum_host_concurrency: usize,
    /// Streaming-only bound; batch PCM limits remain unchanged.
    pub maximum_stream_packets: u32,
    pub provider_timeout: Duration,
    pub idempotent_result_retention: Duration,
    
}

impl Default for VoiceRuntimeConfig {
    fn default() -> Self {
        Self {
            maximum_host_concurrency: 8,
            maximum_stream_packets: MAXIMUM_SPEECH_PACKETS,
            provider_timeout: Duration::from_secs(45),
            idempotent_result_retention: Duration::from_secs(60),
            
        }
    }
}

struct OperationEntry {
    input_digest: blake3::Hash,
    created_at: Instant,
    result: OnceCell<Result<VoiceTranscribeResult, VoiceError>>,
}

struct StreamEntry {
    format: VoiceStreamFormat,
    reference: TranscriptionReference,
    instructions: Option<String>,
    active: OnceCell<Arc<ActiveStream>>,
    cancelled: watch::Sender<bool>,
}

struct StreamOpening<'a> {
    entries: &'a Mutex<HashMap<String, Arc<StreamEntry>>>,
    id: &'a str,
    entry: Arc<StreamEntry>,
}

impl Drop for StreamOpening<'_> {
    fn drop(&mut self) {
        let mut entries = self.entries.lock().expect("voice streams lock");
        if !self.entry.active.initialized()
            && Arc::strong_count(&self.entry) == 2
            && entries
                .get(self.id)
                .is_some_and(|entry| Arc::ptr_eq(entry, &self.entry))
        {
            entries.remove(self.id);
        }
    }
}

struct ActiveStream {
    provider_session: Arc<dyn VoiceStreamingSession>,
    state: AsyncMutex<ActiveStreamState>,
    _permit: OwnedSemaphorePermit,
}

#[derive(Default)]
struct ActiveStreamState {
    next_sequence: u32,
    packets: BTreeMap<u32, Vec<u8>>,
    encoded_bytes: usize,
    accepting_packets: bool,
    terminal_error: Option<VoiceError>,
}

/// Effective capabilities of the selected providers. A batch-only API has no stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceCapabilities {
    pub maximum_audio_bytes: usize,
    pub batch_reference: TranscriptionReferenceSupport,
    pub stream_reference: Option<TranscriptionReferenceSupport>,
    pub stream_instructions: bool,
}

pub struct VoiceRuntime {
    pub(super) provider: Arc<dyn VoiceTranscriptionProvider>,
    streaming_provider: Option<Arc<dyn VoiceStreamingTranscriptionProvider>>,
    config: VoiceRuntimeConfig,
    concurrency: Arc<Semaphore>,
    operations: Mutex<HashMap<String, Arc<OperationEntry>>>,
    streams: Mutex<HashMap<String, Arc<StreamEntry>>>,
}

impl VoiceRuntime {
    pub fn new<P>(provider: Arc<P>, config: VoiceRuntimeConfig) -> Self
    where
        P: VoiceTranscriptionProvider + 'static,
    {
        let maximum_host_concurrency = config.maximum_host_concurrency.max(1);
        Self {
            provider,
            streaming_provider: None,
            config,
            concurrency: Arc::new(Semaphore::new(maximum_host_concurrency)),
            operations: Mutex::new(HashMap::new()),
            streams: Mutex::new(HashMap::new()),
        }
    }

    /// Separate operation caches per immutable profile, one admission limit per Host.
    pub fn for_batch_provider<P: VoiceTranscriptionProvider + 'static>(
        &self,
        provider: Arc<P>,
    ) -> Self {
        let mut runtime = Self::new(provider, self.config.clone());
        runtime.concurrency = self.concurrency.clone();
        runtime
    }

    pub fn with_streaming_provider<P>(mut self, provider: Arc<P>) -> Self
    where
        P: VoiceStreamingTranscriptionProvider + 'static,
    {
        self.streaming_provider = Some(provider);
        self
    }

    pub fn capabilities(&self) -> VoiceCapabilities {
        VoiceCapabilities {
            maximum_audio_bytes: self.provider.maximum_audio_bytes(),
            batch_reference: self.provider.reference_support(),
            stream_reference: self
                .streaming_provider
                .as_ref()
                .map(|p| p.reference_support()),
            stream_instructions: self
                .streaming_provider
                .as_ref()
                .is_some_and(|p| p.instructions_supported()),
        }
    }

    pub fn stream_instructions_supported(&self) -> bool {
        self.capabilities().stream_instructions
    }
    pub fn transcription_reference_support(
        &self,
        mode: pcm::PcmTranscriptionMode,
    ) -> TranscriptionReferenceSupport {
        let capabilities = self.capabilities();
        match mode {
            pcm::PcmTranscriptionMode::Buffered => capabilities.batch_reference,
            pcm::PcmTranscriptionMode::Incremental => capabilities
                .stream_reference
                .unwrap_or(TranscriptionReferenceSupport::Unsupported),
        }
    }

    pub async fn transcribe(
        &self,
        request: VoiceTranscribeRequest,
    ) -> Result<VoiceTranscribeResult, VoiceError> {
        self.transcribe_inner(request, None, None).await
    }

    pub(super) async fn transcribe_inner(
        &self,
        mut request: VoiceTranscribeRequest,
        encoded: Option<buffered::VoiceOpusRecording>,
        observer: Option<inspection::InputObserver>,
    ) -> Result<VoiceTranscribeResult, VoiceError> {
        validate_operation_id(request.operation_id())?;
        validate_audio(request.audio(), self.provider.maximum_audio_bytes())?;

        let operation_id = request.operation_id().to_string();
        request
            .reference
            .require_support(self.provider.reference_support())?;
        let mut digest = blake3::Hasher::new();
        digest.update(&(request.audio().len() as u64).to_le_bytes());
        digest.update(request.audio());
        digest.update(
            &serde_json::to_vec(&request.reference).map_err(|_| VoiceError::InvalidOperation)?,
        );
        let digest = blake3::Hasher::finalize(&digest);
        let entry = {
            let mut operations = self.operations.lock().expect("voice operations lock");
            let retention = self.config.idempotent_result_retention;
            operations.retain(|_, entry| entry.created_at.elapsed() <= retention);
            match operations.get(&operation_id) {
                Some(entry) if entry.input_digest != digest => {
                    return Err(VoiceError::OperationConflict)
                }
                Some(entry) => Arc::clone(entry),
                None => {
                    let entry = Arc::new(OperationEntry {
                        input_digest: digest,
                        created_at: Instant::now(),
                        result: OnceCell::new(),
                    });
                    operations.insert(operation_id.clone(), Arc::clone(&entry));
                    entry
                }
            }
        };

        // Wrap the bytes before any await so cancellation while waiting for a
        // concurrency permit still runs the zeroizing `VoicePcm` destructor.
        let audio = VoicePcm::new(std::mem::take(&mut request.audio));
        let reference = std::mem::take(&mut request.reference);
        entry
            .result
            .get_or_init(|| async move {
                
                let result = tokio::time::timeout(self.config.provider_timeout, async {
                    let _permit = self
                        .concurrency
                        .acquire()
                        .await
                        .map_err(|_| VoiceError::ProviderUnavailable)?;
                    let observation = observer.map(|observer| inspection::InputObservation {
                        request_id: operation_id.clone(),
                        observer,
                    });
                    let text = self
                        .provider
                        .transcribe_observed(audio, encoded, reference, observation)
                        .await?;
                    let text = normalize_transcript(text)?;
                    Ok(VoiceTranscribeResult { text })
                })
                .await
                .unwrap_or(Err(VoiceError::Timeout));
                
                result
            })
            .await
            .clone()
    }

    /// Prepare/release only the optional transport; no operation or audio is admitted.
    pub async fn prepare_streaming(&self, enabled: bool) -> Result<(), VoiceError> {
        self.prepare_streaming_with_instructions(enabled, None)
            .await
    }

    pub async fn prepare_streaming_with_instructions(
        &self,
        enabled: bool,
        instructions: Option<String>,
    ) -> Result<(), VoiceError> {
        if enabled {
            if let Some(text) = &instructions {
                if text.trim().is_empty() || text.len() > 8192 || text.contains('\0') {
                    return Err(VoiceError::InvalidOperation);
                }
            }
        }
        if let Some(provider) = &self.streaming_provider {
            if enabled {
                tokio::time::timeout(
                    self.config.provider_timeout,
                    provider.prepare_with_instructions(instructions),
                )
                .await
                .map_err(|_| VoiceError::Timeout)??;
            } else {
                provider.release_prepared().await;
            }
        }
        Ok(())
    }

    pub async fn stream_begin(
        &self,
        request: VoiceStreamBeginRequest,
    ) -> Result<VoiceStreamBeginResult, VoiceError> {
        self.stream_begin_observed(request, None).await
    }
    pub(super) async fn stream_begin_observed(
        &self,
        request: VoiceStreamBeginRequest,
        observer: Option<inspection::InputObserver>,
    ) -> Result<VoiceStreamBeginResult, VoiceError> {
        validate_operation_id(&request.operation_id)?;
        if !request.format.is_canonical() {
            return Err(VoiceError::InvalidStream);
        }
        let provider = self
            .streaming_provider
            .as_ref()
            .ok_or(VoiceError::ProviderUnavailable)?;
        request
            .reference
            .require_support(provider.reference_support())?;
        if let Some(instructions) = &request.instructions {
            if instructions.trim().is_empty()
                || instructions.len() > 8192
                || instructions.contains('\0')
            {
                return Err(VoiceError::InvalidOperation);
            }
            if !provider.instructions_supported() {
                return Err(VoiceError::InstructionsUnsupported);
            }
        }
        let entry = {
            let mut streams = self.streams.lock().expect("voice streams lock");
            let entry = streams
                .entry(request.operation_id.clone())
                .or_insert_with(|| {
                    Arc::new(StreamEntry {
                        format: request.format.clone(),
                        reference: request.reference.clone(),
                        instructions: request.instructions.clone(),
                        active: OnceCell::new(),
                        cancelled: watch::channel(false).0,
                    })
                });
            if entry.format != request.format
                || entry.reference != request.reference
                || entry.instructions != request.instructions
            {
                return Err(VoiceError::OperationConflict);
            }
            Arc::clone(entry)
        };
        let opening = StreamOpening {
            entries: &self.streams,
            id: &request.operation_id,
            entry,
        };
        let mut cancelled = opening.entry.cancelled.subscribe();
        let stream = opening.entry.active.get_or_try_init(|| async {
            let permit = Arc::clone(&self.concurrency)
                .try_acquire_owned()
                .map_err(|_| VoiceError::ProviderUnavailable)?;
            let provider_session = tokio::select! {
                biased;
                _ = cancelled.wait_for(|value| *value) => return Err(VoiceError::StreamNotFound),
                result = tokio::time::timeout(self.config.provider_timeout,
                    provider.begin_observed(request.format, request.reference, request.instructions,
                        observer.map(|observer| inspection::InputObservation {
                            request_id: request.operation_id.clone(), observer,
                        })),
                ) => result.map_err(|_| VoiceError::Timeout)??,
            };
            Ok(Arc::new(ActiveStream {
                provider_session,
                state: AsyncMutex::new(ActiveStreamState {
                    accepting_packets: true,
                    ..ActiveStreamState::default()
                }),
                _permit: permit,
            }))
        }).await?;
        if *opening.entry.cancelled.borrow() {
            return Err(VoiceError::StreamNotFound);
        }
        let next_sequence = stream.state.lock().await.next_sequence;
        drop(opening);
        Ok(VoiceStreamBeginResult {
            operation_id: request.operation_id,
            next_sequence,
        })
    }

    fn active_stream(&self, id: &str) -> Result<Arc<ActiveStream>, VoiceError> {
        self.streams
            .lock()
            .expect("voice streams lock")
            .get(id)
            .and_then(|entry| entry.active.get())
            .cloned()
            .ok_or(VoiceError::StreamNotFound)
    }

    pub async fn stream_transcript_updates(
        &self,
        operation_id: &str,
    ) -> Result<Option<tokio::sync::watch::Receiver<transcription::TranscriptSnapshot>>, VoiceError>
    {
        Ok(self
            .active_stream(operation_id)?
            .provider_session
            .transcript_updates())
    }

    pub async fn stream_append(
        &self,
        request: VoiceStreamAppendRequest,
    ) -> Result<VoiceStreamAppendResult, VoiceError> {
        validate_operation_id(&request.operation_id)?;
        validate_opus_packet_with_limit(
            request.sequence,
            &request.packet,
            self.config.maximum_stream_packets,
        )?;
        let stream = self.active_stream(&request.operation_id)?;
        let mut state = stream.state.lock().await;
        if let Some(error) = state.terminal_error.as_ref() {
            return Err(error.clone());
        }
        if !state.accepting_packets {
            return Err(VoiceError::InvalidStream);
        }
        let is_new = match state.packets.get(&request.sequence) {
            Some(existing) if existing != &request.packet => {
                return Err(VoiceError::OperationConflict)
            }
            Some(_) => false,
            None => true,
        };
        if is_new && state.packets.len() >= self.config.maximum_stream_packets as usize {
            return Err(VoiceError::InvalidStream);
        }

        let provider_result = tokio::time::timeout(
            self.config.provider_timeout,
            stream.provider_session.append(VoiceOpusPacket::new(
                request.sequence,
                request.packet.clone(),
            )),
        )
        .await
        .map_err(|_| VoiceError::Timeout)
        .and_then(|result| result);
        if let Err(error) = provider_result {
            state.accepting_packets = false;
            state.terminal_error = Some(error.clone());
            return Err(error);
        }
        if is_new {
            state.encoded_bytes = state
                .encoded_bytes
                .checked_add(request.packet.len())
                .ok_or(VoiceError::InvalidStream)?;
            state.packets.insert(request.sequence, request.packet);
            while state.packets.contains_key(&state.next_sequence) {
                state.next_sequence += 1;
            }
        }
        Ok(VoiceStreamAppendResult {
            next_sequence: state.next_sequence,
        })
    }

    /// Finish the exact stream already admitted by this runtime.
    pub async fn stream_finish(
        &self,
        operation_id: &str,
    ) -> Result<VoiceStreamCommitResult, VoiceError> {
        let stream = self.active_stream(operation_id)?;
        let request = {
            let state = stream.state.lock().await;
            let packets = state.packets.values().cloned().collect::<Vec<_>>();
            VoiceStreamCommitRequest::new(
                operation_id,
                packets.len() as u32,
                state.encoded_bytes,
                packet_sha256(&packets),
            )
        };
        self.stream_commit(request).await
    }

    pub async fn stream_commit(
        &self,
        request: VoiceStreamCommitRequest,
    ) -> Result<VoiceStreamCommitResult, VoiceError> {
        validate_operation_id(&request.operation_id)?;
        let stream = self.active_stream(&request.operation_id)?;
        
        {
            let mut state = stream.state.lock().await;
            if let Some(error) = state.terminal_error.as_ref() {
                return Err(error.clone());
            }
            validate_stream_commit_with_limit(
                &request,
                &state,
                self.config.maximum_stream_packets,
            )?;
            state.accepting_packets = false;
            
        }
        
        let provider_result = tokio::time::timeout(
            self.config.provider_timeout,
            stream.provider_session.commit(request.packet_count),
        )
        .await;
        // Retire admission before cancellation: a stalled provider must not retain
        // the operation indefinitely after its deadline.
        {
            let mut entries = self.streams.lock().expect("voice streams lock");
            if entries
                .get(&request.operation_id)
                .and_then(|entry| entry.active.get())
                .is_some_and(|active| Arc::ptr_eq(active, &stream))
            {
                entries.remove(&request.operation_id);
            }
        }
        let provider_result = match provider_result {
            Ok(result) => result,
            Err(_) => {
                let _ = tokio::time::timeout(
                    self.config.provider_timeout,
                    stream.provider_session.abort(),
                )
                .await;
                Err(VoiceError::Timeout)
            }
        };
        let finalize = |text| {
            normalize_transcript(text).map(|text| VoiceStreamCommitResult {
                text: transcription::clean_transcript_spacing(&text),
            })
        };
        
        provider_result.and_then(finalize)
    }

    pub async fn stream_abort(
        &self,
        request: VoiceStreamAbortRequest,
    ) -> Result<VoiceStreamAbortResult, VoiceError> {
        validate_operation_id(&request.operation_id)?;
        let entry = self
            .streams
            .lock()
            .expect("voice streams lock")
            .remove(&request.operation_id)
            .ok_or(VoiceError::StreamNotFound)?;
        entry.cancelled.send_replace(true);
        let Some(stream) = entry.active.get() else {
            return Ok(VoiceStreamAbortResult { aborted: true });
        };
        let provider_is_terminal = {
            let mut state = stream.state.lock().await;
            state.accepting_packets = false;
            state.terminal_error.is_some()
        };
        if !provider_is_terminal {
            tokio::time::timeout(
                self.config.provider_timeout,
                stream.provider_session.abort(),
            )
            .await
            .map_err(|_| VoiceError::Timeout)??;
        }
        Ok(VoiceStreamAbortResult { aborted: true })
    }
}

pub(super) fn validate_opus_packet(sequence: u32, packet: &[u8]) -> Result<(), VoiceError> {
    validate_opus_packet_with_limit(sequence, packet, MAXIMUM_SPEECH_PACKETS)
}

fn validate_opus_packet_with_limit(
    sequence: u32,
    packet: &[u8],
    maximum: u32,
) -> Result<(), VoiceError> {
    if sequence >= maximum || packet.is_empty() || packet.len() > MAXIMUM_OPUS_PACKET_BYTES {
        return Err(VoiceError::InvalidStream);
    }
    if ropus::opus::decoder::opus_packet_get_nb_samples(
        packet,
        i32::try_from(OPUS_RTP_CLOCK_RATE_HZ).expect("Opus RTP clock fits i32"),
    ) != Ok(i32::from(OPUS_SAMPLES_PER_PACKET))
    {
        return Err(VoiceError::InvalidStream);
    }
    Ok(())
}

fn next_contiguous_sequence(packets: &BTreeMap<u32, Vec<u8>>) -> u32 {
    let mut next = 0_u32;
    while packets.contains_key(&next) {
        next += 1;
    }
    next
}

fn validate_stream_commit_with_limit(
    request: &VoiceStreamCommitRequest,
    state: &ActiveStreamState,
    maximum: u32,
) -> Result<(), VoiceError> {
    if !state.accepting_packets
        || !(MINIMUM_SPEECH_PACKETS..=maximum).contains(&request.packet_count)
    {
        return Err(VoiceError::InvalidStream);
    }
    if usize::try_from(request.packet_count).ok() != Some(state.packets.len())
        || next_contiguous_sequence(&state.packets) != request.packet_count
    {
        return Err(VoiceError::StreamIncomplete);
    }
    let packets = state.packets.values().cloned().collect::<Vec<_>>();
    if request.encoded_bytes != state.encoded_bytes
        || request.packet_sha256 != packet_sha256(&packets)
    {
        return Err(VoiceError::InvalidStream);
    }
    Ok(())
}

pub(super) fn packet_sha256(packets: &[Vec<u8>]) -> String {
    let mut digest = Sha256::new();
    for (sequence, packet) in packets.iter().enumerate() {
        digest.update(
            u32::try_from(sequence)
                .expect("validated stream sequence fits u32")
                .to_be_bytes(),
        );
        digest.update(
            u16::try_from(packet.len())
                .expect("validated Opus packet length fits u16")
                .to_be_bytes(),
        );
        digest.update(packet);
    }
    format!("{:x}", digest.finalize())
}

pub(super) fn validate_operation_id(operation_id: &str) -> Result<(), VoiceError> {
    let operation_id = operation_id.trim();
    if operation_id.is_empty() || operation_id.len() > 128 {
        return Err(VoiceError::InvalidOperation);
    }
    Ok(())
}

fn validate_audio(audio: &[u8], maximum: usize) -> Result<(), VoiceError> {
    if audio.len() < MINIMUM_AUDIO_BYTES || audio.len() > maximum || !audio.len().is_multiple_of(2)
    {
        return Err(VoiceError::InvalidAudio);
    }
    Ok(())
}

fn normalize_transcript(text: String) -> Result<String, VoiceError> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(VoiceError::TranscriptionFailed);
    }
    if text.chars().any(|character| {
        character == '\u{fffd}' || (character.is_control() && !character.is_whitespace())
    }) {
        return Err(VoiceError::TranscriptionInvalid);
    }
    Ok(text)
}
