//! Transcribing backed-up recordings, on the server or with whisper.cpp: settings, models, and
//! their state.
//!
//! Transcription stays outside the backup run on purpose. A backup's guarantees — copy, verify,
//! convert, retire — must not wait on a model that can take longer than the recording itself,
//! and a failed transcript must never make a verified backup look unfinished.

pub mod commands;
pub mod dto;
pub mod engine;
pub mod helper;
pub mod models;
mod output;
mod queue;
pub mod server;
pub mod sign_in;
mod timeline;
mod translate;
mod worker;

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use backup_core::{
    audit_log::{AuditDurability, AuditEvent, AuditLevel, AuditValue},
    error::{CoreError, PublicError, PublicErrorCode},
    transcription::{
        ModelChoice, SERVER_MODEL, SERVER_MODEL_LABEL, TranscriptionSettings, WHISPER_MODELS,
        whisper_model,
    },
};
use parking_lot::Mutex;
use tauri::{AppHandle, Emitter as _};

use crate::{app_state::AppState, clock, dto::destination_display_for};
use dto::{
    ModelDownloadDto, ModelSourceDto, SelectedModelDto, ServerKeyDto, ServerModelDto,
    TranscriptionFolder, TranscriptionJobDto, TranscriptionSnapshotDto, WhisperModelDto,
};
use models::{
    CurlFetcher, DownloadError, catalog_model_installed, catalog_model_path, install_catalog_model,
    regular_file_len,
};
use server::{KeyError, Server};

pub const TRANSCRIPTION_SNAPSHOT_EVENT: &str = "transcription-snapshot-changed";
const DOWNLOAD_PUBLISH_INTERVAL: Duration = Duration::from_millis(500);
/// How long a quitting app waits for the queue to stop what it is running.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// Where models and transcripts go until the user picks somewhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptionDefaults {
    pub models_directory: PathBuf,
    pub output_directory: PathBuf,
}

#[derive(Clone)]
pub struct TranscriptionService {
    inner: Arc<Inner>,
}

struct Inner {
    state: AppState,
    defaults: TranscriptionDefaults,
    server: Server,
    /// What is known about the API key, once it was needed.
    server_key: Mutex<Option<ServerKeyDto>>,
    home: Option<PathBuf>,
    runtime: Mutex<Runtime>,
    /// Serialises settings writes, so two quick edits cannot each persist half of a change.
    save: tokio::sync::Mutex<()>,
    /// Set when the queue should look for work; the worker sleeps on `wake_signal` otherwise.
    wake: std::sync::Mutex<bool>,
    wake_signal: std::sync::Condvar,
    shutting_down: AtomicBool,
    /// Held while the queue may be running another program, so a quit can wait for its end.
    at_work: Mutex<()>,
    /// Recordings that failed during this app session, so one bad file cannot loop forever.
    /// Cleared whenever the settings change or the user asks for a run.
    skipped: Mutex<HashSet<String>>,
    /// Recordings the server failed on, by recording id. They are tried again later, and others
    /// go first until then. Cleared like `skipped`.
    held: Mutex<HashMap<String, Hold>>,
    /// Until when the server takes nothing. Cleared like `skipped`.
    server_closed_until: Mutex<Option<SystemTime>>,
}

/// By the clock on the wall, because [`Instant`] stands still while the Mac sleeps.
struct Hold {
    failures: u32,
    until: SystemTime,
}

struct Runtime {
    settings: TranscriptionSettings,
    revision: u64,
    download: Option<ActiveDownload>,
    job: TranscriptionJobDto,
    job_cancel: Arc<AtomicBool>,
    error: Option<PublicError>,
}

struct ActiveDownload {
    model_id: &'static str,
    received_bytes: u64,
    total_bytes: u64,
    cancel: Arc<AtomicBool>,
}

impl TranscriptionService {
    /// Loads the stored settings. A corrupt row is reported and replaced by the defaults — with
    /// transcription off — rather than stopping the backup app from starting.
    pub fn new(state: AppState, defaults: TranscriptionDefaults, server: Server) -> Self {
        let stored = state.ledger.lock().read_transcription_settings();
        let settings = stored.unwrap_or_else(|error| {
            state.report_failure("transcription_setup", "settings_read", &error, None, None);
            TranscriptionSettings::default()
        });
        let home =
            directories::BaseDirs::new().map(|directories| directories.home_dir().to_owned());
        Self {
            inner: Arc::new(Inner {
                state,
                defaults,
                server,
                server_key: Mutex::new(None),
                home,
                runtime: Mutex::new(Runtime {
                    settings,
                    revision: 1,
                    download: None,
                    job: TranscriptionJobDto::default(),
                    job_cancel: Arc::new(AtomicBool::new(false)),
                    error: None,
                }),
                save: tokio::sync::Mutex::new(()),
                wake: std::sync::Mutex::new(false),
                wake_signal: std::sync::Condvar::new(),
                shutting_down: AtomicBool::new(false),
                at_work: Mutex::new(()),
                skipped: Mutex::new(HashSet::new()),
                held: Mutex::new(HashMap::new()),
                server_closed_until: Mutex::new(None),
            }),
        }
    }

    pub fn app_state(&self) -> &AppState {
        &self.inner.state
    }

    pub fn settings(&self) -> TranscriptionSettings {
        self.inner.runtime.lock().settings.clone()
    }

    pub fn models_directory(&self) -> PathBuf {
        self.folder(TranscriptionFolder::Models)
    }

    pub fn output_directory(&self) -> PathBuf {
        self.folder(TranscriptionFolder::Output)
    }

    pub fn folder(&self, folder: TranscriptionFolder) -> PathBuf {
        let runtime = self.inner.runtime.lock();
        let (chosen, default) = match folder {
            TranscriptionFolder::Output => (
                &runtime.settings.output_directory,
                &self.inner.defaults.output_directory,
            ),
            TranscriptionFolder::Models => (
                &runtime.settings.models_directory,
                &self.inner.defaults.models_directory,
            ),
        };
        chosen.clone().unwrap_or_else(|| default.clone())
    }

    /// The model file transcription would load, whether or not it is there yet; none for the
    /// model on the server.
    pub fn selected_model_path(&self) -> Option<PathBuf> {
        let model = self.inner.runtime.lock().settings.model.clone();
        match model {
            ModelChoice::Server => None,
            ModelChoice::Catalog { id } => Some(whisper_model(&id).map_or_else(
                || self.models_directory().join(format!("ggml-{id}.bin")),
                |model| catalog_model_path(&self.models_directory(), model),
            )),
            ModelChoice::Custom { path } => Some(path),
        }
    }

    /// Whether the selected model can be used now: the server needs an API key it has not
    /// refused, a catalog model must be fully downloaded, and a picked file must still be a
    /// regular file.
    pub fn selected_model_ready(&self) -> bool {
        let model = self.inner.runtime.lock().settings.model.clone();
        match model {
            ModelChoice::Server => self.server_key() == ServerKeyDto::Saved,
            ModelChoice::Catalog { id } => whisper_model(&id)
                .is_some_and(|model| catalog_model_installed(&self.models_directory(), model)),
            ModelChoice::Custom { path } => regular_file_len(&path).is_some_and(|len| len > 0),
        }
    }

    pub fn server_key(&self) -> ServerKeyDto {
        let known = *self.inner.server_key.lock();
        known.unwrap_or_else(|| match self.read_server_key() {
            Some(_) => ServerKeyDto::Saved,
            None => ServerKeyDto::Missing,
        })
    }

    /// The API key itself. A Keychain that cannot be read counts as empty until the user asks for
    /// another try, because reading a locked one asks for the password every time.
    fn read_server_key(&self) -> Option<String> {
        let mut known = self.inner.server_key.lock();
        let key = self.inner.server.keychain.read().unwrap_or_default();
        *known = Some(match key {
            Some(_) => ServerKeyDto::Saved,
            None => ServerKeyDto::Missing,
        });
        key
    }

    /// Saves a new API key and tries the waiting recordings with it.
    ///
    /// Blocking: it asks the server about the key first.
    pub fn save_server_key(&self, key: &str) -> Result<(), KeyError> {
        self.inner.server.save_key(key.trim())?;
        *self.inner.server_key.lock() = Some(ServerKeyDto::Saved);
        self.request_run();
        Ok(())
    }

    /// Forgets the API key and stops a recording being sent with it. Blocking.
    pub fn delete_server_key(&self) -> Result<(), KeyError> {
        self.inner.server.keychain.delete()?;
        *self.inner.server_key.lock() = Some(ServerKeyDto::Missing);
        if self.settings().model == ModelChoice::Server {
            self.cancel_job();
        }
        self.wake();
        Ok(())
    }

    /// Marks the API key as refused, unless it was replaced while `used` was on its way.
    fn reject_server_key(&self, used: &str) {
        let mut known = self.inner.server_key.lock();
        if matches!(self.inner.server.keychain.read(), Ok(Some(saved)) if saved == used) {
            *known = Some(ServerKeyDto::Rejected);
        }
    }

    pub fn snapshot(&self) -> TranscriptionSnapshotDto {
        let (settings, revision, download, job, error) = {
            let runtime = self.inner.runtime.lock();
            (
                runtime.settings.clone(),
                runtime.revision,
                runtime.download.as_ref().map(|download| ModelDownloadDto {
                    model_id: download.model_id.to_owned(),
                    received_bytes: download.received_bytes,
                    total_bytes: download.total_bytes,
                }),
                runtime.job.clone(),
                runtime.error.clone(),
            )
        };
        let models_directory = self.models_directory();
        let output_directory = self.output_directory();
        let models = WHISPER_MODELS
            .iter()
            .map(|model| WhisperModelDto {
                id: model.id.to_owned(),
                label: model.label.to_owned(),
                byte_count: model.byte_count,
                english_only: model.english_only,
                quantized: model.quantized,
                installed: catalog_model_installed(&models_directory, model),
            })
            .collect();
        let server_model = ServerModelDto::new(self.server_key());
        let file_display = self.selected_model_path().map(|path| self.display(&path));
        let selected_model = match &settings.model {
            ModelChoice::Server => SelectedModelDto {
                source: ModelSourceDto::Server,
                id: Some(SERVER_MODEL.to_owned()),
                label: SERVER_MODEL_LABEL.to_owned(),
                file_display,
                ready: self.selected_model_ready(),
            },
            ModelChoice::Catalog { id } => SelectedModelDto {
                source: ModelSourceDto::Catalog,
                id: Some(id.clone()),
                label: whisper_model(id).map_or_else(|| id.clone(), |model| model.label.into()),
                file_display,
                ready: self.selected_model_ready(),
            },
            ModelChoice::Custom { path } => SelectedModelDto {
                source: ModelSourceDto::Custom,
                id: None,
                label: path
                    .file_name()
                    .map(|name| crate::dto::safe_label(&name.to_string_lossy()))
                    .unwrap_or_default(),
                file_display,
                ready: self.selected_model_ready(),
            },
        };
        TranscriptionSnapshotDto {
            revision,
            enabled: settings.enabled,
            include_existing_recordings: settings.include_existing_recordings,
            output_directory_display: self.display(&output_directory),
            output_directory_is_default: settings.output_directory.is_none(),
            models_directory_display: self.display(&models_directory),
            models_directory_is_default: settings.models_directory.is_none(),
            selected_model,
            server_model,
            local_models: Vec::new(),
            models,
            download,
            formats: settings.formats,
            whisper: settings.whisper,
            dictionary_enabled: settings.dictionary_enabled,
            dictionary: settings.dictionary,
            translation: settings.translation,
            job,
            error,
        }
    }

    fn display(&self, path: &Path) -> String {
        destination_display_for(path, self.inner.home.as_deref(), true).unwrap_or_default()
    }

    /// Moves the revision forward and sends the new snapshot to every window.
    pub fn publish(&self, app: &AppHandle) -> TranscriptionSnapshotDto {
        {
            let mut runtime = self.inner.runtime.lock();
            runtime.revision = runtime.revision.saturating_add(1);
        }
        let snapshot = self.snapshot();
        let _ = app.emit(TRANSCRIPTION_SNAPSHOT_EVENT, snapshot.clone());
        snapshot
    }

    pub(crate) async fn lock_save(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.save.lock().await
    }

    /// Applies `change` to a copy of the settings, persists the copy, and only then makes it
    /// current — so the window can never show a value the ledger refused.
    ///
    /// Blocking: it writes SQLite under the ledger lock. Callers on the async runtime run it in
    /// a blocking task while holding [`Self::lock_save`].
    pub fn update_settings(
        &self,
        occurred_at: &str,
        change: impl FnOnce(&mut TranscriptionSettings) -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        let previous = self.settings();
        let mut next = previous.clone();
        change(&mut next)?;
        let leaves_server =
            previous.model == ModelChoice::Server && next.model != ModelChoice::Server;
        self.inner
            .state
            .ledger
            .lock()
            .set_transcription_settings(&next, occurred_at)?;
        {
            let mut runtime = self.inner.runtime.lock();
            runtime.settings = next;
            runtime.error = None;
        }
        self.forget_failures();
        if leaves_server {
            // Choosing a model on this Mac means that nothing more of a recording is sent.
            self.cancel_job();
        }
        self.wake();
        Ok(())
    }

    /// Lets every recording be tried again at once.
    fn forget_failures(&self) {
        self.inner.skipped.lock().clear();
        self.inner.held.lock().clear();
        *self.inner.server_closed_until.lock() = None;
    }

    pub fn download_active(&self) -> bool {
        self.inner.runtime.lock().download.is_some()
    }

    /// Starts downloading a catalog model in the background. One download runs at a time.
    pub fn start_download(&self, app: &AppHandle, model_id: &str) -> Result<(), CoreError> {
        let model = whisper_model(model_id).ok_or(CoreError::InvalidRequest)?;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut runtime = self.inner.runtime.lock();
            if runtime.download.is_some() {
                return Err(CoreError::Busy);
            }
            runtime.download = Some(ActiveDownload {
                model_id: model.id,
                received_bytes: 0,
                total_bytes: model.byte_count,
                cancel: cancel.clone(),
            });
            runtime.error = None;
        }
        let models_directory = self.models_directory();
        let service = self.clone();
        let thread_app = app.clone();
        let spawned = std::thread::Builder::new()
            .name("whisper-model-download".to_owned())
            .spawn(move || {
                let mut last_published: Option<Instant> = None;
                let result = install_catalog_model(
                    &models_directory,
                    model,
                    &CurlFetcher,
                    &cancel,
                    &mut |received| {
                        if let Some(download) = service.inner.runtime.lock().download.as_mut() {
                            download.received_bytes = received;
                        }
                        if last_published.is_none_or(|published| {
                            published.elapsed() >= DOWNLOAD_PUBLISH_INTERVAL
                        }) {
                            service.publish(&thread_app);
                            last_published = Some(Instant::now());
                        }
                    },
                );
                service.finish_download(&thread_app, model.id, result.map(|_| ()));
            });
        if spawned.is_err() {
            self.inner.runtime.lock().download = None;
            return Err(CoreError::Busy);
        }
        self.publish(app);
        Ok(())
    }

    fn finish_download(
        &self,
        app: &AppHandle,
        model_id: &'static str,
        result: Result<(), DownloadError>,
    ) {
        self.inner.runtime.lock().download = None;
        match result {
            Ok(()) => {
                self.audit(
                    AuditLevel::Info,
                    "transcription.model_downloaded",
                    &[("model", AuditValue::Text(model_id))],
                );
                self.wake();
            }
            Err(DownloadError::Cancelled) => self.audit(
                AuditLevel::Info,
                "transcription.model_download_cancelled",
                &[("model", AuditValue::Text(model_id))],
            ),
            Err(error) => {
                let public = public_error(error.message_code(), error.retryable());
                self.inner.state.report_public_failure(
                    "download_whisper_model",
                    "model_download",
                    &public,
                    None,
                );
                self.audit(
                    AuditLevel::Warning,
                    "transcription.model_download_failed",
                    &[
                        ("model", AuditValue::Text(model_id)),
                        ("reason", AuditValue::Text(error.message_code())),
                    ],
                );
                self.inner.runtime.lock().error = Some(public);
            }
        }
        self.publish(app);
    }

    /// Stops the running download. Its partial file stays so the next attempt resumes.
    pub fn cancel_download(&self) -> bool {
        self.inner
            .runtime
            .lock()
            .download
            .as_ref()
            .map(|download| download.cancel.store(true, Ordering::SeqCst))
            .is_some()
    }

    /// Validates a folder the user picked and returns the canonical path to store.
    ///
    /// The same rules as the backup folder: an absolute path that is not a bare volume root,
    /// not a link, and not on a connected recorder.
    pub fn prepare_folder(&self, selected: &Path) -> Result<PathBuf, CoreError> {
        if !crate::commands::destination_path_is_allowed(selected) {
            return Err(CoreError::InvalidRequest);
        }
        match fs::symlink_metadata(selected) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return Err(CoreError::InvalidRequest);
            }
            Ok(_) => {}
            Err(_) => fs::create_dir_all(selected).map_err(CoreError::CopyFailed)?,
        }
        let canonical = fs::canonicalize(selected).map_err(CoreError::CopyFailed)?;
        if !crate::commands::destination_path_is_allowed(&canonical)
            || !self
                .inner
                .state
                .destination_is_separate_from_mounted_sources(&canonical)
        {
            return Err(CoreError::InvalidRequest);
        }
        Ok(canonical)
    }

    /// Records a transcription event in the daily audit log next to the backup events.
    pub fn audit(
        &self,
        level: AuditLevel,
        code: &'static str,
        fields: &[(&'static str, AuditValue<'_>)],
    ) {
        let result = self.inner.state.append_audit(
            &AuditEvent {
                occurred_at: clock::local_now(),
                level,
                code,
                transmitter: None,
                fields,
            },
            AuditDurability::Buffered,
        );
        if let Err(error) = result
            && !matches!(error, CoreError::InvalidRequest)
        {
            self.inner
                .state
                .report_failure("transcription", "audit_log", &error, None, None);
        }
    }
}

pub(crate) fn public_error(message_code: &str, retryable: bool) -> PublicError {
    PublicError {
        code: PublicErrorCode::Internal,
        message_code: message_code.to_owned(),
        retryable,
        transmitter: None,
        source_id: None,
        source_label: None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use backup_core::{ledger::Ledger, transcription::WhisperOptions};

    use super::*;
    use crate::platform::macos::keychain::throwaway;

    pub(super) fn service() -> (TranscriptionService, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(root.path().join("ledger.sqlite3")).unwrap();
        let destination = root.path().join("Backup Mic");
        fs::create_dir_all(&destination).unwrap();
        let state = AppState::new(ledger, destination, true, false).unwrap();
        let service = TranscriptionService::new(
            state,
            TranscriptionDefaults {
                models_directory: root.path().join("whisper-models"),
                output_directory: root.path().join("Transcripts"),
            },
            // Nothing listens there, so a key is saved without an answer about it.
            Server {
                origin: "http://127.0.0.1:1".to_owned(),
                keychain: throwaway(root.path()),
            },
        );
        (service, root)
    }

    fn choose(service: &TranscriptionService, model: ModelChoice) {
        service
            .update_settings("2026-10-28T01:00:00Z", |settings| {
                settings.model = model;
                Ok(())
            })
            .unwrap();
    }

    fn medium() -> ModelChoice {
        ModelChoice::Catalog {
            id: "medium".to_owned(),
        }
    }

    #[test]
    fn a_fresh_install_selects_the_server_and_reports_its_key_missing() {
        let (service, root) = service();
        let snapshot = service.snapshot();

        assert!(!snapshot.enabled);
        assert_eq!(snapshot.selected_model.source, ModelSourceDto::Server);
        assert_eq!(snapshot.selected_model.id.as_deref(), Some(SERVER_MODEL));
        assert_eq!(snapshot.selected_model.file_display, None);
        assert!(!snapshot.selected_model.ready);
        assert_eq!(snapshot.server_model.key, ServerKeyDto::Missing);
        assert!(snapshot.models_directory_is_default);
        assert!(snapshot.output_directory_is_default);
        assert_eq!(snapshot.models.len(), WHISPER_MODELS.len());
        assert!(snapshot.models.iter().all(|model| !model.installed));
        assert_eq!(service.selected_model_path(), None);

        choose(&service, medium());
        assert_eq!(
            service.selected_model_path(),
            Some(root.path().join("whisper-models/ggml-medium.bin"))
        );
    }

    #[test]
    fn a_refused_key_waits_for_another_one_or_another_try() {
        const KEY: &str = "sk-example-AAAAAAAAAAAAAAAA_-";
        const NEXT: &str = "sk-example-BBBBBBBBBBBBBBBB_-";
        let (service, _root) = service();
        assert_eq!(service.save_server_key(" short "), Err(KeyError::Rejected));
        assert!(!service.selected_model_ready());
        service.save_server_key(&format!(" {KEY}\n")).unwrap();
        assert!(service.selected_model_ready());

        service.reject_server_key(KEY);
        assert_eq!(service.server_key(), ServerKeyDto::Rejected);
        assert!(!service.selected_model_ready());
        choose(&service, ModelChoice::Server);
        assert_eq!(service.server_key(), ServerKeyDto::Rejected);
        service.request_run();
        assert!(service.selected_model_ready(), "the user asked for a try");

        service.reject_server_key(KEY);
        service.save_server_key(NEXT).unwrap();
        service.reject_server_key(KEY);
        assert!(
            service.selected_model_ready(),
            "an answer about the key before says nothing about this one"
        );

        service.delete_server_key().unwrap();
        assert_eq!(service.server_key(), ServerKeyDto::Missing);
    }

    #[test]
    fn leaving_the_server_stops_the_recording_that_is_being_sent() {
        let (service, _root) = service();
        let cancelled = || {
            let mut runtime = service.inner.runtime.lock();
            std::mem::take(&mut runtime.job_cancel).load(Ordering::SeqCst)
        };
        choose(&service, ModelChoice::Server);
        assert!(!cancelled());
        choose(&service, medium());
        assert!(cancelled());
        service.delete_server_key().unwrap();
        assert!(!cancelled(), "Whisper does not need the key");
        choose(&service, ModelChoice::Server);
        assert!(!cancelled());
        service.delete_server_key().unwrap();
        assert!(cancelled());
    }

    #[test]
    fn a_model_at_its_catalog_size_counts_as_installed() {
        let (service, root) = service();
        choose(&service, medium());
        let model = whisper_model("medium").unwrap();
        let models = root.path().join("whisper-models");
        fs::create_dir_all(&models).unwrap();
        let file = fs::File::create(models.join("ggml-medium.bin")).unwrap();
        file.set_len(model.byte_count - 1).unwrap();
        assert!(
            !service.selected_model_ready(),
            "a short file is a partial download"
        );

        file.set_len(model.byte_count).unwrap();
        assert!(service.selected_model_ready());
        assert!(service.snapshot().selected_model.ready);
    }

    #[test]
    fn settings_changes_persist_and_a_refused_change_leaves_them_unchanged() {
        let (service, root) = service();
        service
            .update_settings("2026-10-28T01:00:00Z", |settings| {
                settings.enabled = true;
                settings.whisper.language = "ko".to_owned();
                Ok(())
            })
            .unwrap();
        let refused = service.update_settings("2026-10-28T01:01:00Z", |settings| {
            settings.whisper = WhisperOptions {
                beam_size: 0,
                ..WhisperOptions::default()
            };
            Ok(())
        });
        assert!(matches!(refused, Err(CoreError::InvalidRequest)));
        assert_eq!(service.settings().whisper.language, "ko");

        let reopened = Ledger::open(root.path().join("ledger.sqlite3")).unwrap();
        let stored = reopened.read_transcription_settings().unwrap();
        assert!(stored.enabled);
        assert_eq!(stored.whisper.language, "ko");
    }

    #[test]
    fn picked_folders_are_canonical_and_never_links_or_relative() {
        let (service, root) = service();
        let created = service
            .prepare_folder(&root.path().join("new/Transcripts"))
            .unwrap();
        assert!(created.is_dir());
        assert_eq!(created, fs::canonicalize(&created).unwrap());

        assert!(service.prepare_folder(Path::new("relative")).is_err());
        assert!(service.prepare_folder(&root.path().join("a/../b")).is_err());
        #[cfg(unix)]
        {
            let link = root.path().join("link");
            std::os::unix::fs::symlink(&created, &link).unwrap();
            assert!(service.prepare_folder(&link).is_err());
        }
    }

    #[test]
    fn cancelling_without_a_download_reports_nothing_to_cancel() {
        let (service, _root) = service();
        assert!(!service.cancel_download());
        assert!(!service.download_active());
    }

    /// Downloads the real tiny model through `curl`, so it needs the network and is opt-in:
    /// `cargo test -p backup-mic --lib -- --ignored downloads_the_tiny_model`.
    #[test]
    #[ignore = "downloads 78 MB from Hugging Face"]
    fn downloads_the_tiny_model_from_the_pinned_revision() {
        let directory = tempfile::tempdir().unwrap();
        let model = whisper_model("tiny").unwrap();
        let path = install_catalog_model(
            directory.path(),
            model,
            &CurlFetcher,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert!(catalog_model_installed(directory.path(), model));
        models::validate_custom_model(&path).expect("a catalog model starts like a ggml file");
    }
}
