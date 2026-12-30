//! Transcribing backed-up recordings, on this Mac or on the server: settings, models, and their
//! state.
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
mod tiny_asr;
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
        COHERE_MODEL, COHERE_MODEL_BYTES, COHERE_MODEL_LABEL, ModelChoice, SERVER_LANGUAGES,
        SERVER_MODEL, SERVER_MODEL_LABEL, TINY_ASR_LANGUAGES, TINY_ASR_MODEL, TINY_ASR_MODEL_LABEL,
        TranscriptionSettings, WHISPER_MODELS, cohere_model_file, model_file, whisper_model,
    },
};
use parking_lot::Mutex;
use tauri::{AppHandle, Emitter as _, Manager as _};
use tauri_plugin_opener::OpenerExt as _;

use crate::{app_state::AppState, clock, dto::destination_display_for, window};
use dto::{
    LocalModelDto, ModelDownloadDto, ModelSourceDto, SelectedModelDto, ServerKeyDto,
    ServerModelDto, TranscriptionFolder, TranscriptionJobDto, TranscriptionSnapshotDto,
    WhisperModelDto,
};
use engine::LocalModel;
use models::{
    CurlFetcher, DownloadError, install_model, model_installed, model_path, regular_file_len,
};
use server::{KeyError, Server};
use sign_in::{Issued, SignInError};

pub const TRANSCRIPTION_SNAPSHOT_EVENT: &str = "transcription-snapshot-changed";
const DOWNLOAD_PUBLISH_INTERVAL: Duration = Duration::from_millis(500);
/// How long a quitting app waits for the queue to stop what it is running.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// The folder for transcripts inside the backup folder, until the user picks another one.
const TRANSCRIPTS_FOLDER: &str = "transcripts";

/// The folders the app works with unless the user picks others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptionDefaults {
    pub models_directory: PathBuf,
    /// The files of the model that comes with the app.
    pub tiny_asr_directory: PathBuf,
    /// Where transcripts can be from before they went into the backup folder. One that is there
    /// is not written again.
    pub former_output_directory: PathBuf,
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
    /// Cancels the sign-in that is open in the browser, while there is one.
    sign_in: Option<Arc<AtomicBool>>,
    error: Option<PublicError>,
}

/// What came of saving the key of a sign-in.
struct KeptKey {
    /// The key of an earlier sign-in that it took the place of.
    earlier: Option<String>,
    /// Whether the account and the choice of the server could be stored too.
    settings: Result<(), CoreError>,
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
                    sign_in: None,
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
        let settings = self.settings();
        match folder {
            TranscriptionFolder::Output => settings
                .output_directory
                .unwrap_or_else(|| self.inner.state.destination().join(TRANSCRIPTS_FOLDER)),
            TranscriptionFolder::Models => settings
                .models_directory
                .unwrap_or_else(|| self.inner.defaults.models_directory.clone()),
        }
    }

    /// Creates a folder for transcripts, unless it depends on a backup folder that cannot be used
    /// right now. The error says why then.
    pub fn create_output_folder(&self, path: &Path) -> Result<(), CoreError> {
        self.check_folder(path)?;
        output::create_output_root(path).map_err(CoreError::CopyFailed)
    }

    /// Fails with the reason when `path` depends on a backup folder that cannot be used right now.
    fn check_folder(&self, path: &Path) -> Result<(), CoreError> {
        self.inner.state.check_destination().or_else(|error| {
            if depends_on_backup_folder(path, &self.inner.state.destination(), &error) {
                Err(error)
            } else {
                Ok(())
            }
        })
    }

    /// The model on this Mac that transcription would load, whether or not it is there yet; none
    /// for the model on the server.
    pub fn selected_local_model(&self) -> Option<LocalModel> {
        let model = self.inner.runtime.lock().settings.model.clone();
        match model {
            ModelChoice::Server => None,
            ModelChoice::TinyAsr => Some(LocalModel::TinyAsr(
                self.inner.defaults.tiny_asr_directory.clone(),
            )),
            ModelChoice::Cohere => Some(LocalModel::Cohere(model_path(
                &self.models_directory(),
                &cohere_model_file(),
            ))),
            ModelChoice::Catalog { id } => {
                Some(LocalModel::Whisper(whisper_model(&id).map_or_else(
                    || self.models_directory().join(format!("ggml-{id}.bin")),
                    |model| model_path(&self.models_directory(), &model.file()),
                )))
            }
            ModelChoice::Custom { path } => Some(LocalModel::Whisper(path)),
        }
    }

    /// Whether the files of the model that comes with the app are there.
    pub fn bundled_model_installed(&self) -> bool {
        tiny_asr::is_installed(&self.inner.defaults.tiny_asr_directory)
    }

    /// Whether the selected model can be used now: the server needs an API key it has not
    /// refused, a downloaded model must be complete, and a picked file must still be a regular
    /// file.
    pub fn selected_model_ready(&self) -> bool {
        let model = self.inner.runtime.lock().settings.model.clone();
        match model {
            ModelChoice::Server => self.server_key() == ServerKeyDto::Saved,
            ModelChoice::TinyAsr => self.bundled_model_installed(),
            ModelChoice::Cohere => model_installed(&self.models_directory(), &cohere_model_file()),
            ModelChoice::Catalog { id } => whisper_model(&id)
                .is_some_and(|model| model_installed(&self.models_directory(), &model.file())),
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

    /// Saves an API key the user entered and tries the waiting recordings with it.
    ///
    /// Blocking: it asks the server about the key first.
    pub fn save_server_key(&self, key: &str) -> Result<(), KeyError> {
        let key = key.trim();
        self.inner.server.check_key(key)?;
        // Before the key is saved, or the sign-in could still put its own in place of it.
        self.cancel_sign_in();
        let issued = {
            let _save_guard = self.inner.save.blocking_lock();
            let issued = self.issued_server_key();
            self.inner.server.keychain.save(key)?;
            *self.inner.server_key.lock() = Some(ServerKeyDto::Saved);
            self.forget_server_account()?;
            issued
        };
        self.request_run();
        self.revoke(issued.filter(|issued| issued != key));
        Ok(())
    }

    /// Forgets the API key and stops a recording being sent with it. Blocking: a key that a
    /// sign-in issued is deleted on the server too.
    pub fn delete_server_key(&self) -> Result<(), KeyError> {
        self.cancel_sign_in();
        let issued = {
            let _save_guard = self.inner.save.blocking_lock();
            let issued = self.issued_server_key();
            self.inner.server.keychain.delete()?;
            *self.inner.server_key.lock() = Some(ServerKeyDto::Missing);
            if self.settings().model == ModelChoice::Server {
                self.cancel_job();
            }
            self.forget_server_account()?;
            issued
        };
        self.wake();
        self.revoke(issued);
        Ok(())
    }

    /// The saved key when a sign-in issued it, so that only this Mac has it.
    fn issued_server_key(&self) -> Option<String> {
        self.settings().server_account?;
        self.inner.server.keychain.read().unwrap_or_default()
    }

    /// Deletes a key on the server that this Mac no longer has. It would never expire, so the
    /// user is told when that fails.
    fn revoke(&self, key: Option<String>) {
        if let Some(key) = key
            && self.inner.server.revoke_key(&key).is_err()
        {
            let public = public_error("server_key_not_revoked", false);
            self.inner.state.report_public_failure(
                "delete_server_key",
                "server_key",
                &public,
                None,
            );
            self.inner.runtime.lock().error = Some(public);
        }
    }

    /// Opens the browser for a sign-in with Google and finishes it in the background. It takes
    /// the place of one that is still open.
    pub fn start_sign_in(&self, app: &AppHandle) -> Result<(), CoreError> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_sign_in();
        {
            let mut runtime = self.inner.runtime.lock();
            runtime.sign_in = Some(cancel.clone());
            runtime.error = None;
        }
        let service = self.clone();
        let thread_app = app.clone();
        let spawned = std::thread::Builder::new()
            .name("server-sign-in".to_owned())
            .spawn(move || {
                let result = sign_in::sign_in(
                    &service.inner.server,
                    &cancel,
                    |address| thread_app.opener().open_url(address, None::<&str>).is_ok(),
                    |issued| service.keep_issued_key(&cancel, issued),
                );
                let is_signed_in = result.is_ok();
                let earlier = service.finish_sign_in(&cancel, result);
                service.publish(&thread_app);
                if is_signed_in {
                    window::return_to_settings(&thread_app);
                }
                if earlier.is_some() {
                    service.revoke(earlier);
                    service.publish(&thread_app);
                }
            });
        if spawned.is_err() {
            self.cancel_sign_in();
            return Err(CoreError::Busy);
        }
        self.publish(app);
        Ok(())
    }

    pub fn cancel_sign_in(&self) {
        if let Some(cancel) = self.inner.runtime.lock().sign_in.take() {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    /// Saves the key of a sign-in together with whose it is, unless the sign-in was cancelled.
    /// Blocking.
    fn keep_issued_key(
        &self,
        cancel: &AtomicBool,
        issued: &Issued,
    ) -> Result<KeptKey, SignInError> {
        let _save_guard = self.inner.save.blocking_lock();
        if cancel.load(Ordering::SeqCst) {
            return Err(SignInError::Cancelled);
        }
        let earlier = self.issued_server_key().filter(|key| *key != issued.key);
        let keychain = &self.inner.server.keychain;
        keychain
            .save(&issued.key)
            .map_err(|_| SignInError::Storage)?;
        *self.inner.server_key.lock() = Some(ServerKeyDto::Saved);
        let settings = self.update_settings(&clock::now_string(), |settings| {
            settings.server_account = Some(issued.email.clone());
            settings.model = ModelChoice::Server;
            Ok(())
        });
        Ok(KeptKey { earlier, settings })
    }

    /// Takes over how a sign-in ended, and returns the earlier key for [`Self::revoke`]. A key
    /// that was kept counts even when the sign-in was cancelled or replaced right afterwards.
    fn finish_sign_in(
        &self,
        cancel: &Arc<AtomicBool>,
        result: Result<KeptKey, SignInError>,
    ) -> Option<String> {
        let (earlier, failure) = match result {
            Ok(kept) => {
                self.request_run();
                let failure = kept.settings.err().map(|_| "setting_save_failed");
                (kept.earlier, failure)
            }
            Err(error) => (None, error.message_code()),
        };
        let is_current = {
            let mut runtime = self.inner.runtime.lock();
            let current = runtime.sign_in.take_if(|open| Arc::ptr_eq(open, cancel));
            current.is_some()
        };
        if let Some(message_code) = failure.filter(|_| is_current) {
            let public = public_error(message_code, true);
            self.inner.state.report_public_failure(
                "sign_in_to_server",
                "server_key",
                &public,
                None,
            );
            self.inner.runtime.lock().error = Some(public);
        }
        earlier
    }

    /// Forgets whose key it was, once the key is another one or gone. Blocking: callers hold
    /// `save` from before they change the key, so that no sign-in stores its account in between.
    fn forget_server_account(&self) -> Result<(), KeyError> {
        if self.settings().server_account.is_none() {
            return Ok(());
        }
        self.update_settings(&clock::now_string(), |settings| {
            settings.server_account = None;
            Ok(())
        })
        .map_err(|_| KeyError::Storage)
    }

    /// Marks the API key as refused, unless it was replaced while `used` was on its way.
    fn reject_server_key(&self, used: &str) {
        let mut known = self.inner.server_key.lock();
        if matches!(self.inner.server.keychain.read(), Ok(Some(saved)) if saved == used) {
            *known = Some(ServerKeyDto::Rejected);
        }
    }

    pub fn snapshot(&self) -> TranscriptionSnapshotDto {
        let (settings, revision, download, job, signing_in, error) = {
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
                runtime.sign_in.is_some(),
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
                installed: model_installed(&models_directory, &model.file()),
            })
            .collect();
        let local_models = vec![
            LocalModelDto {
                id: TINY_ASR_MODEL,
                label: TINY_ASR_MODEL_LABEL,
                byte_count: None,
                languages: TINY_ASR_LANGUAGES.to_vec(),
                installed: self.bundled_model_installed(),
            },
            LocalModelDto {
                id: COHERE_MODEL,
                label: COHERE_MODEL_LABEL,
                byte_count: Some(COHERE_MODEL_BYTES),
                languages: SERVER_LANGUAGES.to_vec(),
                installed: model_installed(&models_directory, &cohere_model_file()),
            },
        ];
        let server_model = ServerModelDto {
            account: settings.server_account,
            signing_in,
            ..ServerModelDto::new(self.server_key())
        };
        let file_display = match self.selected_local_model() {
            Some(LocalModel::Whisper(path) | LocalModel::Cohere(path)) => Some(self.display(&path)),
            Some(LocalModel::TinyAsr(_)) | None => None,
        };
        let selected_model = match &settings.model {
            ModelChoice::TinyAsr => SelectedModelDto {
                source: ModelSourceDto::TinyAsr,
                id: Some(TINY_ASR_MODEL.to_owned()),
                label: TINY_ASR_MODEL_LABEL.to_owned(),
                file_display,
                ready: self.selected_model_ready(),
            },
            ModelChoice::Cohere => SelectedModelDto {
                source: ModelSourceDto::Cohere,
                id: Some(COHERE_MODEL.to_owned()),
                label: COHERE_MODEL_LABEL.to_owned(),
                file_display,
                ready: self.selected_model_ready(),
            },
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
            local_models,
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

    /// Starts downloading a model in the background. One download runs at a time.
    pub fn start_download(&self, app: &AppHandle, model_id: &str) -> Result<(), CoreError> {
        let model = model_file(model_id).ok_or(CoreError::InvalidRequest)?;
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
            .name("model-download".to_owned())
            .spawn(move || {
                let mut last_published: Option<Instant> = None;
                let result = install_model(
                    &models_directory,
                    &model,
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
                    "download_model",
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

/// Shows and uses the backup folder as it is now: another one, or one that can be used again.
pub(crate) fn backup_folder_changed(app: &AppHandle) {
    if let Some(service) = app.try_state::<TranscriptionService>() {
        service.publish(app);
        service.wake();
    }
}

/// Whether `path` is out of use for `error`, the reason the backup folder cannot be used: it is in
/// that folder, or on the disk that is not the backup disk or not there.
fn depends_on_backup_folder(path: &Path, backup_folder: &Path, error: &CoreError) -> bool {
    let disk = |path: &Path| {
        path.starts_with("/Volumes")
            .then(|| path.components().take(3).collect::<PathBuf>())
    };
    path.starts_with(backup_folder)
        || matches!(error, CoreError::DestinationVolumeMissing)
            && disk(backup_folder).is_some_and(|backup_disk| disk(path) == Some(backup_disk))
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

    use super::server::tests::{Fake, answer};
    use super::sign_in::tests::{Browser, CODE};
    use super::*;
    use crate::platform::macos::{folder::FolderIdentity, keychain::throwaway};

    const KEY: &str = "sk-example-AAAAAAAAAAAAAAAA_-";

    const NEXT: &str = "sk-example-BBBBBBBBBBBBBBBB_-";

    /// Nothing listens there, so a key is saved without an answer about it.
    const NOWHERE: &str = "http://127.0.0.1:1";

    pub(super) fn service() -> (TranscriptionService, tempfile::TempDir) {
        service_with_server_at(NOWHERE)
    }

    /// The identity of a backup folder on a disk that is not the one the tests run on.
    pub(super) fn another_disk() -> FolderIdentity {
        FolderIdentity {
            volume_name: Some("Archive".to_owned()),
            volume_uuid: Some("00000000-0000-4000-8000-000000000000".to_owned()),
            ..FolderIdentity::default()
        }
    }

    fn service_with_server_at(origin: &str) -> (TranscriptionService, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(root.path().join("ledger.sqlite3")).unwrap();
        let destination = root.path().join("Backup Mic");
        fs::create_dir_all(&destination).unwrap();
        let state = AppState::new(ledger, destination, true, false).unwrap();
        let service = TranscriptionService::new(
            state,
            TranscriptionDefaults {
                models_directory: root.path().join("whisper-models"),
                tiny_asr_directory: root.path().join("tinyasr"),
                former_output_directory: root.path().join("Backup Mic Transcripts"),
            },
            Server {
                origin: origin.to_owned(),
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
    fn a_fresh_install_selects_the_model_in_the_app() {
        let (service, root) = service();
        let snapshot = service.snapshot();

        assert!(!snapshot.enabled);
        assert_eq!(snapshot.selected_model.source, ModelSourceDto::TinyAsr);
        assert_eq!(snapshot.selected_model.id.as_deref(), Some(TINY_ASR_MODEL));
        assert_eq!(snapshot.selected_model.file_display, None);
        assert!(!snapshot.selected_model.ready, "its files are not there");
        assert!(snapshot.local_models.iter().all(|model| !model.installed));
        assert_eq!(snapshot.server_model.key, ServerKeyDto::Missing);
        assert!(snapshot.models_directory_is_default);
        assert!(snapshot.output_directory_is_default);
        assert_eq!(snapshot.models.len(), WHISPER_MODELS.len());
        assert!(snapshot.models.iter().all(|model| !model.installed));

        let bundled = root.path().join("tinyasr");
        fs::create_dir(&bundled).unwrap();
        for name in ["ko.tzf", "en-ru-uk.tzf", "ja.tzf", "zh.tzf"] {
            fs::write(bundled.join(name), b"model").unwrap();
        }
        assert!(!service.selected_model_ready());
        for name in ["silero_vad.onnx", "tinylid.bin"] {
            fs::write(bundled.join(name), b"model").unwrap();
        }
        assert!(service.snapshot().selected_model.ready);
        assert!(service.snapshot().local_models[0].installed);
        assert_eq!(
            service.selected_local_model(),
            Some(LocalModel::TinyAsr(bundled))
        );

        choose(&service, medium());
        assert_eq!(
            service.selected_local_model(),
            Some(LocalModel::Whisper(
                root.path().join("whisper-models/ggml-medium.bin")
            ))
        );
        choose(&service, ModelChoice::Server);
        assert_eq!(service.selected_local_model(), None);
        assert_eq!(service.snapshot().selected_model.file_display, None);
    }

    #[test]
    fn cohere_on_this_mac_is_ready_once_its_file_is_complete() {
        let (service, root) = service();
        choose(&service, ModelChoice::Cohere);
        let models = root.path().join("whisper-models");
        fs::create_dir_all(&models).unwrap();
        let path = models.join("cohere-transcribe-2.0-Q4_K_M.gguf");
        let file = fs::File::create(&path).unwrap();
        file.set_len(COHERE_MODEL_BYTES - 1).unwrap();
        assert!(!service.selected_model_ready());
        file.set_len(COHERE_MODEL_BYTES).unwrap();

        let snapshot = service.snapshot();
        assert_eq!(snapshot.selected_model.source, ModelSourceDto::Cohere);
        assert_eq!(snapshot.selected_model.id.as_deref(), Some(COHERE_MODEL));
        assert!(snapshot.selected_model.ready);
        let display = snapshot.selected_model.file_display.unwrap();
        assert!(display.ends_with("cohere-transcribe-2.0-Q4_K_M.gguf"));
        assert!(snapshot.local_models[1].installed);
        assert_eq!(
            service.selected_local_model(),
            Some(LocalModel::Cohere(path))
        );
    }

    #[test]
    fn the_account_goes_with_the_key_it_was_issued_with() {
        let (service, _root) = service();
        let sign_in = || {
            service
                .update_settings("2026-10-28T01:00:00Z", |settings| {
                    settings.server_account = Some("person@example.com".to_owned());
                    Ok(())
                })
                .unwrap();
            assert_eq!(
                service.snapshot().server_model.account.as_deref(),
                Some("person@example.com")
            );
        };
        sign_in();
        service.save_server_key(KEY).unwrap();
        assert_eq!(service.snapshot().server_model.account, None);
        sign_in();
        service.delete_server_key().unwrap();
        assert_eq!(service.snapshot().server_model.account, None);
        let stored = service.app_state().ledger.lock();
        let stored = stored.read_transcription_settings().unwrap();
        assert_eq!(stored.server_account, None);
    }

    fn message_code(service: &TranscriptionService) -> Option<String> {
        service.snapshot().error.map(|error| error.message_code)
    }

    /// Starts a sign-in as far as the settings window sees it.
    fn open_sign_in(service: &TranscriptionService) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        service.inner.runtime.lock().sign_in = Some(cancel.clone());
        cancel
    }

    /// The server gives `key` for a sign-in, which ends with it unless it was cancelled.
    fn bring_key(service: &TranscriptionService, cancel: &Arc<AtomicBool>, key: &str) {
        let kept = service.keep_issued_key(cancel, &issued(key, "person@example.com"));
        let earlier = service.finish_sign_in(cancel, kept);
        assert_eq!(earlier, None);
    }

    fn issued(key: &str, email: &str) -> Issued {
        Issued {
            key: key.to_owned(),
            email: email.to_owned(),
        }
    }

    #[test]
    fn a_finished_sign_in_connects_the_account_and_chooses_the_server() {
        let (service, _root) = service();
        let cancel = open_sign_in(&service);
        assert!(service.snapshot().server_model.signing_in);
        bring_key(&service, &cancel, KEY);

        let snapshot = service.snapshot();
        assert!(!snapshot.server_model.signing_in);
        assert_eq!(snapshot.server_model.key, ServerKeyDto::Saved);
        let account = snapshot.server_model.account.as_deref();
        assert_eq!(account, Some("person@example.com"));
        assert_eq!(snapshot.selected_model.source, ModelSourceDto::Server);
        assert!(snapshot.selected_model.ready);
        assert_eq!(snapshot.error, None);
    }

    #[test]
    fn a_sign_in_that_fails_says_why_and_changes_nothing_else() {
        let (service, _root) = service();
        let cancel = open_sign_in(&service);
        service.finish_sign_in(&cancel, Err(SignInError::Pending));
        assert_eq!(
            message_code(&service).as_deref(),
            Some("server_sign_in_pending")
        );
        let snapshot = service.snapshot();
        assert!(!snapshot.server_model.signing_in);
        assert_eq!(snapshot.server_model.key, ServerKeyDto::Missing);
        assert_eq!(snapshot.selected_model.source, ModelSourceDto::TinyAsr);
    }

    #[test]
    fn a_sign_in_that_was_replaced_leaves_the_next_one_alone() {
        let (service, _root) = service();
        let earlier = open_sign_in(&service);
        let kept = service.keep_issued_key(&earlier, &issued(KEY, "person@example.com"));
        service.cancel_sign_in();
        assert!(earlier.load(Ordering::SeqCst));
        let next = open_sign_in(&service);
        service.finish_sign_in(&earlier, Err(SignInError::TimedOut));
        assert_eq!(message_code(&service), None);
        assert!(service.snapshot().server_model.signing_in);
        assert!(!next.load(Ordering::SeqCst));

        // The key of a sign-in that was cancelled too late is in the Keychain all the same.
        service.finish_sign_in(&earlier, kept);
        assert_eq!(
            service.snapshot().server_model.account.as_deref(),
            Some("person@example.com")
        );
        assert!(service.snapshot().server_model.signing_in);
    }

    #[test]
    fn a_key_that_is_entered_or_deleted_ends_the_open_sign_in() {
        let (service, _root) = service();
        let cancel = open_sign_in(&service);
        assert_eq!(service.save_server_key(" short "), Err(KeyError::Rejected));
        assert!(service.snapshot().server_model.signing_in);
        assert!(!cancel.load(Ordering::SeqCst), "that key changed nothing");

        service.save_server_key(KEY).unwrap();
        assert!(!service.snapshot().server_model.signing_in);
        assert!(cancel.load(Ordering::SeqCst));
        bring_key(&service, &cancel, NEXT);
        assert_eq!(message_code(&service), None);
        assert_eq!(service.snapshot().server_model.account, None);
        let saved = service.inner.server.keychain.read();
        assert_eq!(saved.unwrap().as_deref(), Some(KEY), "it came too late");

        let cancel = open_sign_in(&service);
        service.delete_server_key().unwrap();
        assert!(!service.snapshot().server_model.signing_in);
        assert!(cancel.load(Ordering::SeqCst));
    }

    #[test]
    fn the_account_is_stored_before_the_earlier_key_is_deleted_on_the_server() {
        let next = format!(r#"{{"key":"{NEXT}","email":"second@example.com"}}"#);
        let server = Fake::answering(vec![
            answer(200, "", &next),
            answer(200, "", "{}"),
            answer(502, "", ""),
        ]);
        let (service, root) = service_with_server_at(&server.origin);
        bring_key(&service, &open_sign_in(&service), KEY);

        let cancel = open_sign_in(&service);
        let kept = sign_in::sign_in(
            &service.inner.server,
            &cancel,
            |address| {
                let browser = Browser::given(address);
                std::thread::spawn(move || browser.bring(&format!("code={CODE}")));
                true
            },
            |issued| service.keep_issued_key(&cancel, issued),
        );
        assert_eq!(server.asked.lock().unwrap().len(), 2, "no key is deleted");
        let stored = Ledger::open(root.path().join("ledger.sqlite3")).unwrap();
        let stored = stored.read_transcription_settings().unwrap();
        assert_eq!(stored.server_account.as_deref(), Some("second@example.com"));
        let saved = service.inner.server.keychain.read();
        assert_eq!(saved.unwrap().as_deref(), Some(NEXT));

        let earlier = service.finish_sign_in(&cancel, kept);
        assert_eq!(earlier.as_deref(), Some(KEY));
        assert_eq!(message_code(&service), None);
        service.revoke(earlier);
        assert!(server.asked()[2].starts_with("DELETE /api/app-key "));
        assert_eq!(
            message_code(&service).as_deref(),
            Some("server_key_not_revoked")
        );
    }

    #[test]
    fn a_key_the_user_made_is_not_deleted_on_the_server_by_a_sign_in() {
        let (service, _root) = service();
        service.save_server_key(KEY).unwrap();
        bring_key(&service, &open_sign_in(&service), NEXT);
        assert_eq!(service.server_key(), ServerKeyDto::Saved);
    }

    #[test]
    fn only_a_key_from_a_sign_in_is_deleted_on_the_server_and_a_failure_is_told() {
        let server = Fake::answering(vec![answer(204, "", "")]);
        let (service, _root) = service_with_server_at(&server.origin);
        let sign_in = |service: &TranscriptionService| {
            bring_key(service, &open_sign_in(service), KEY);
        };
        sign_in(&service);
        service.delete_server_key().unwrap();
        assert_eq!(message_code(&service), None);
        assert_eq!(service.inner.server.keychain.read(), Ok(None));
        let asked = server.asked();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].starts_with("DELETE /api/app-key "));

        let (service, _root) = service_with_server_at(NOWHERE);
        service.save_server_key(KEY).unwrap();
        service.delete_server_key().unwrap();
        assert_eq!(message_code(&service), None, "the user made that key");
        sign_in(&service);
        service.delete_server_key().unwrap();
        assert_eq!(
            message_code(&service).as_deref(),
            Some("server_key_not_revoked")
        );
        assert_eq!(service.server_key(), ServerKeyDto::Missing);
    }

    #[test]
    fn transcripts_go_into_the_current_backup_folder_unless_the_user_chose_another() {
        let (service, root) = service();
        let backup = root.path().join("Backup Mic");
        assert_eq!(service.output_directory(), backup.join("transcripts"));
        let display = service.snapshot().output_directory_display;
        assert!(display.ends_with("Backup Mic/transcripts"), "{display}");
        assert!(!backup.join("transcripts").exists(), "nothing to put there");

        let chosen = root.path().join("Chosen");
        service
            .update_settings("2026-10-28T01:00:00Z", |settings| {
                settings.output_directory = Some(chosen.clone());
                Ok(())
            })
            .unwrap();
        assert_eq!(service.output_directory(), chosen);
    }

    #[test]
    fn a_chosen_transcript_folder_never_brings_a_missing_backup_folder_back() {
        let (service, root) = service();
        let backup = root.path().join("Backup Mic");
        for chosen in [backup.join("text"), backup.clone()] {
            service
                .update_settings("2026-10-28T01:00:00Z", |settings| {
                    settings.output_directory = Some(chosen.clone());
                    Ok(())
                })
                .unwrap();
            service.create_output_folder(&chosen).unwrap();
            assert!(chosen.is_dir());
            fs::rename(&backup, root.path().join("moved")).unwrap();
            let refused = service.create_output_folder(&chosen).unwrap_err();
            assert_eq!(refused.diagnostic_code(), "destination_folder_missing");
            assert!(!backup.exists());
            fs::rename(root.path().join("moved"), &backup).unwrap();
        }

        // The app follows the folder, but the folder the user chose is still at the old place.
        let moved = root.path().join("moved");
        fs::rename(&backup, &moved).unwrap();
        service.inner.state.runtime.lock().destination = moved;
        let text = backup.join("text");
        assert!(service.create_output_folder(&text).is_err());
        assert!(!backup.exists());
    }

    #[test]
    fn the_transcript_folder_says_what_is_wrong_with_the_backup_folder() {
        let (service, root) = service();
        let reason = || {
            let created = service.create_output_folder(&service.output_directory());
            created.map_err(|error| error.diagnostic_code())
        };
        service.inner.state.runtime.lock().destination_identity = Some(another_disk());
        assert_eq!(reason(), Err("destination_volume_missing"));
        fs::remove_dir(root.path().join("Backup Mic")).unwrap();
        assert_eq!(reason(), Err("destination_volume_missing"));
        service.inner.state.runtime.lock().destination_identity = None;
        assert_eq!(reason(), Err("destination_folder_missing"));
        fs::create_dir(root.path().join("Backup Mic")).unwrap();
        assert_eq!(reason(), Ok(()));
    }

    #[test]
    fn another_disk_at_the_backup_disks_place_is_left_alone_everywhere() {
        let depends = |path: &str, error: &CoreError| {
            depends_on_backup_folder(Path::new(path), Path::new("/Volumes/Disk/Backup"), error)
        };
        let (volume, folder) = (
            &CoreError::DestinationVolumeMissing,
            &CoreError::DestinationFolderMissing,
        );
        assert!(depends("/Volumes/Disk/Backup/a.m4a", volume));
        assert!(depends("/Volumes/Disk/Backup/a.m4a", folder));
        assert!(depends("/Volumes/Disk/Earlier", volume));
        assert!(!depends("/Volumes/Disk/Earlier", folder));
        for elsewhere in ["/Volumes/Disk 1/Earlier", "/Earlier", "/Volumes"] {
            assert!(!depends(elsewhere, volume), "{elsewhere}");
        }
        let at_home = Path::new("/Backup");
        assert!(!depends_on_backup_folder(
            Path::new("/Earlier"),
            at_home,
            volume
        ));
    }

    #[test]
    fn a_refused_key_waits_for_another_one_or_another_try() {
        let (service, _root) = service();
        choose(&service, ModelChoice::Server);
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
        let model = model_file("tiny").unwrap();
        let path = install_model(
            directory.path(),
            &model,
            &CurlFetcher,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert!(model_installed(directory.path(), &model));
        models::validate_custom_model(&path).expect("a catalog model starts like a ggml file");
    }
}
