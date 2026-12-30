//! What a process that runs a speech model shares with the app that starts it: the lines they
//! exchange, the decoded recording, and the transcript made from what a model heard.
//!
//! Two model runtimes with a ggml of their own cannot be linked into one executable, so the
//! helpers are separate programs and this is what they have in common.

pub mod lines;
pub mod protocol;
pub mod wav;

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Samples a second in every decoded recording.
pub const SAMPLE_RATE: usize = 16_000;
/// The longest rest between two stretches of work, so a slow Mac still makes progress.
pub const MAX_REST: Duration = Duration::from_secs(5);

/// One timed stretch of speech.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcript {
    /// The one language transcribed in, detected or as configured. None when it is more than one,
    /// or not known: Cohere's model does not say which one it detected.
    pub language: Option<String>,
    pub segments: Vec<Segment>,
}

/// Why one recording could not be transcribed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineError {
    Cancelled,
    ModelUnavailable,
    /// The model that comes with the app is not there or cannot be read.
    BundledModelUnavailable,
    DecodeFailed,
    TranscriptionFailed,
    /// The server refused the API key, which no recording can help.
    KeyRejected,
    /// The server could not be reached or kept failing. The recording may be fine.
    ServerUnavailable,
    /// The server takes nothing for this long, whichever recording it is.
    ServerLimitReached(Duration),
    OutputFailed,
    /// Ollama could not be reached; the transcript itself was still written.
    TranslationUnavailable,
    /// Ollama answered without one translation per segment; the transcript was still written.
    TranslationFailed,
}

impl EngineError {
    pub const fn message_code(self) -> &'static str {
        match self {
            Self::Cancelled => "transcription_cancelled",
            Self::ModelUnavailable => "whisper_model_unavailable",
            Self::BundledModelUnavailable => "bundled_model_unavailable",
            Self::DecodeFailed => "transcription_decode_failed",
            Self::TranscriptionFailed => "transcription_failed",
            Self::KeyRejected => "server_key_rejected",
            Self::ServerUnavailable => "transcription_server_unavailable",
            Self::ServerLimitReached(_) => "transcription_server_limit_reached",
            Self::OutputFailed => "transcription_output_failed",
            Self::TranslationUnavailable => "translation_unavailable",
            Self::TranslationFailed => "translation_failed",
        }
    }
}

/// How much of `total` is done when `percent` of the `length` samples from `start` are.
pub fn overall_percent(start: usize, length: usize, total: usize, percent: i32) -> i32 {
    let within = length * usize::try_from(percent.clamp(0, 100)).unwrap_or(0) / 100;
    i32::try_from((start + within) * 100 / total.max(1)).unwrap_or(100)
}

pub const fn samples_to_ms(samples: usize) -> u64 {
    samples as u64 * 1_000 / SAMPLE_RATE as u64
}
