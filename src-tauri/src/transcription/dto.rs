//! The transcription view React renders, and the one options shape it may send back.
//!
//! Paths only ever travel as home-relative display strings, the same way the backup folder does,
//! and no path travels from React to Rust: folders and model files are picked in a Rust-owned
//! dialog.

use backup_core::{
    dictionary::DictionaryEntry,
    error::PublicError,
    transcription::{
        SERVER_HOST, SERVER_MODEL, SERVER_MODEL_LABEL, TranscriptFormats, TranslationSettings,
        WhisperOptions,
    },
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TranscriptionSnapshotDto {
    pub revision: u64,
    pub enabled: bool,
    pub include_existing_recordings: bool,
    pub output_directory_display: String,
    pub output_directory_is_default: bool,
    pub models_directory_display: String,
    pub models_directory_is_default: bool,
    pub selected_model: SelectedModelDto,
    pub server_model: ServerModelDto,
    pub local_models: Vec<LocalModelDto>,
    pub models: Vec<WhisperModelDto>,
    pub download: Option<ModelDownloadDto>,
    pub formats: TranscriptFormats,
    pub whisper: WhisperOptions,
    pub dictionary_enabled: bool,
    pub dictionary: Vec<DictionaryEntry>,
    pub translation: TranslationSettings,
    pub job: TranscriptionJobDto,
    pub error: Option<PublicError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptionPhaseDto {
    Idle,
    /// Recordings are waiting, but the selected model is not downloaded or not readable.
    WaitingForModel,
    /// Recordings are waiting, but there is no API key or the server refused it.
    WaitingForKey,
    /// The server cannot be reached or keeps failing; the queue tries again on its own.
    WaitingForServer,
    /// A backup is running; the queue resumes when it finishes.
    WaitingForBackup,
    Transcribing,
}

/// What the background queue is doing, counted since the app started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TranscriptionJobDto {
    pub phase: TranscriptionPhaseDto,
    /// The file name being transcribed; never a path.
    pub current_item: Option<String>,
    pub percent: u8,
    pub queued_count: u64,
    pub completed_count: u64,
    pub failed_count: u64,
    pub last_completed_at: Option<String>,
}

impl Default for TranscriptionJobDto {
    fn default() -> Self {
        Self {
            phase: TranscriptionPhaseDto::Idle,
            current_item: None,
            percent: 0,
            queued_count: 0,
            completed_count: 0,
            failed_count: 0,
            last_completed_at: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSourceDto {
    Server,
    TinyAsr,
    Cohere,
    Catalog,
    Custom,
}

/// The model transcription will load, and whether it can be loaded right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectedModelDto {
    pub source: ModelSourceDto,
    /// Absent for a picked file.
    pub id: Option<String>,
    pub label: String,
    /// Absent for the model on the server and the one in the app.
    pub file_display: Option<String>,
    pub ready: bool,
}

/// Whether there is an API key to use. The key itself never reaches the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerKeyDto {
    Missing,
    Saved,
    /// Saved, but the server refused it.
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServerModelDto {
    pub id: &'static str,
    pub label: &'static str,
    pub host: &'static str,
    pub key: ServerKeyDto,
    /// The Google account the key was issued to; none for a key the user entered.
    pub account: Option<String>,
    /// The browser is open for a sign-in that has not finished.
    pub signing_in: bool,
}

impl ServerModelDto {
    pub const fn new(key: ServerKeyDto) -> Self {
        Self {
            id: SERVER_MODEL,
            label: SERVER_MODEL_LABEL,
            host: SERVER_HOST,
            key,
            account: None,
            signing_in: false,
        }
    }
}

/// A model other than Whisper that runs on this Mac.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalModelDto {
    pub id: &'static str,
    pub label: &'static str,
    /// How much there is to download; none for a model that comes with the app.
    pub byte_count: Option<u64>,
    pub languages: Vec<&'static str>,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WhisperModelDto {
    pub id: String,
    pub label: String,
    pub byte_count: u64,
    pub english_only: bool,
    pub quantized: bool,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelDownloadDto {
    pub model_id: String,
    pub received_bytes: u64,
    pub total_bytes: u64,
}

/// Everything in the transcription settings that is not a path.
///
/// Strict on purpose: the stored row tolerates fields it does not know so a downgrade still
/// reads, but a request from the window that does not match this shape is a bug to refuse.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptionOptionsDto {
    pub include_existing_recordings: bool,
    pub formats: TranscriptFormats,
    pub whisper: WhisperOptions,
}

/// The whole dictionary as the window edits it. Rust normalizes the entries before storing them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptionDictionaryDto {
    pub enabled: bool,
    pub entries: Vec<DictionaryEntry>,
}

/// The translation settings as the window edits them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationSettingsDto {
    pub enabled: bool,
    pub target_language: String,
    pub ollama_url: String,
    pub ollama_model: String,
}

/// The two folders the transcription settings let the user choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptionFolder {
    Output,
    Models,
}
