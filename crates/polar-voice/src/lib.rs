//! Provider-independent batch and streaming speech transcription.
//!
//! The domain accepts either one complete canonical PCM recording or an
//! ordered stream of canonical Opus packets and returns final text. It
//! deliberately has no thread, message, send, draft, or provider-credential
//! concepts.

pub mod activity;
pub mod buffered;
pub mod pcm;
pub mod realtime;
pub mod transcription;
mod reference;
pub mod inspection;


pub use reference::{TranscriptionReference, TranscriptionReferenceSupport, TranscriptionTerm};

use std::{
    collections::{BTreeMap, HashMap},
    error::Error,
    fmt,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};



use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex as AsyncMutex, OnceCell, OwnedSemaphorePermit, Semaphore, watch};
use zeroize::Zeroize;

pub const PCM_ENCODING: &str = "pcm_s16le";
pub const PCM_SAMPLE_RATE_HZ: u32 = 16_000;
pub const PCM_CHANNELS: u8 = 1;
pub const MINIMUM_AUDIO_BYTES: usize = 9_600;
pub const MAXIMUM_AUDIO_BYTES: usize = 960_000;
pub const OPUS_ENCODING: &str = "opus";
pub const OPUS_INPUT_SAMPLE_RATE_HZ: u32 = 16_000;
pub const OPUS_RTP_CLOCK_RATE_HZ: u32 = 48_000;
pub const OPUS_CHANNELS: u8 = 1;
pub const OPUS_FRAME_DURATION_MS: u16 = 20;
pub const OPUS_SAMPLES_PER_PACKET: u16 = 960;
pub const MINIMUM_SPEECH_PACKETS: u32 = 15;
pub const MAXIMUM_SPEECH_PACKETS: u32 = 1_500;
pub const MAXIMUM_OPUS_PACKET_BYTES: usize = 1_275;
mod device_profile;
pub use device_profile::*;
mod contract;
pub use contract::*;
mod error;
pub use error::*;
mod provider;
pub use provider::*;
mod runtime;
pub use runtime::*;
