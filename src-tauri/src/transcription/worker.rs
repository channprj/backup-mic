//! The background queue: one thread transcribing pending recordings one at a time.
//!
//! The thread sleeps until something could have created work — a finished backup, a settings
//! change, a downloaded model, or the user pressing "transcribe now" — and re-derives the queue
//! from the ledger before every file, so a change made mid-run applies to the next recording.

use std::{
    collections::HashSet,
    path::Path,
    sync::{
        Arc, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use backup_core::{
    audit_log::{AuditLevel, AuditValue},
    dictionary::DictionaryContext,
    error::CoreError,
    transcription::{
        COHERE_MODEL, COHERE_MODEL_LABEL, ModelChoice, SERVER_MODEL, SERVER_MODEL_LABEL,
        TINY_ASR_MODEL, TINY_ASR_MODEL_LABEL, TranscriptionSettings, whisper_model,
    },
};
use tauri::AppHandle;

use super::{
    Hold, STOP_TIMEOUT, TranscriptionService, depends_on_backup_folder,
    dto::{ServerKeyDto, TranscriptionPhaseDto},
    engine::{EngineError, TranscriptionEngine},
    helper::HelperEngine,
    public_error,
    queue::{
        Candidate, Finished, Job, SourceLabels, TranslationJob, pending_candidates, transcribe_one,
    },
    timeline::StartSource,
    translate::OllamaTranslator,
};
use crate::clock;

/// How long the queue sleeps before checking again on its own, in case a wake was missed.
const RECHECK_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// How long a recording the server failed on waits for its next try. The wait doubles with every
/// failure up to [`LONGEST_HOLD`].
const HOLD: Duration = Duration::from_secs(5 * 60);
const LONGEST_HOLD: Duration = Duration::from_secs(60 * 60);
/// How often a waiting queue checks whether the backup it is waiting for has finished.
const BACKUP_POLL_INTERVAL: Duration = Duration::from_secs(2);

impl TranscriptionService {
    /// Starts the queue thread. It runs until [`Self::shutdown`].
    pub fn start_worker(&self, app: AppHandle) -> std::io::Result<()> {
        let service = self.clone();
        let mut engine = HelperEngine::new(std::env::current_exe()?);
        std::thread::Builder::new()
            .name("transcription-queue".to_owned())
            .spawn(move || {
                while service.wait_for_wake() {
                    service.run_pass(&app, &mut engine);
                    engine.unload();
                }
            })?;
        Ok(())
    }

    /// Asks the queue to look for work.
    pub fn wake(&self) {
        let mut pending = self
            .inner
            .wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *pending = true;
        self.inner.wake_signal.notify_one();
    }

    /// Blocks until there may be work. Returns false once the app is shutting down.
    fn wait_for_wake(&self) -> bool {
        let mut pending = self
            .inner
            .wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if self.inner.shutting_down.load(Ordering::SeqCst) {
                return false;
            }
            if *pending {
                *pending = false;
                return true;
            }
            let (guard, wait) = self
                .inner
                .wake_signal
                .wait_timeout(pending, RECHECK_INTERVAL)
                .unwrap_or_else(PoisonError::into_inner);
            pending = guard;
            if wait.timed_out() {
                return true;
            }
        }
    }

    /// Clears this session's failures and runs the queue now.
    pub fn request_run(&self) {
        self.forget_failures();
        {
            // Asked for by the user, so a key that was refused or could not be read counts again.
            let mut key = self.inner.server_key.lock();
            if *key != Some(ServerKeyDto::Saved) {
                *key = None;
            }
        }
        self.inner.runtime.lock().error = None;
        self.wake();
    }

    /// Stops the recording being transcribed. Nothing is written for it, and the queue waits
    /// for the next wake instead of moving on.
    pub fn cancel_job(&self) -> bool {
        let runtime = self.inner.runtime.lock();
        runtime.job_cancel.store(true, Ordering::SeqCst);
        runtime.job.phase == TranscriptionPhaseDto::Transcribing
    }

    /// Called while the app quits: abort the current file and stop the thread.
    pub fn shutdown(&self) {
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        self.cancel_job();
        self.cancel_download();
        self.wake();
        // What the queue runs is a process of its own, and would go on without the app.
        drop(self.inner.at_work.try_lock_for(STOP_TIMEOUT));
    }

    fn run_pass(&self, app: &AppHandle, helper: &mut dyn TranscriptionEngine) {
        let mut server_checked = false;
        // An earlier backup folder that is full or locked must not hold up what goes elsewhere.
        let mut unwritable = HashSet::new();
        loop {
            let at_work = self.inner.at_work.lock();
            // In place before the settings are read: whoever changes them cancels afterwards, so a
            // recording that must not be sent any more is stopped even while the server is asked.
            let cancel = Arc::new(AtomicBool::new(false));
            self.inner.runtime.lock().job_cancel = cancel.clone();
            if self.inner.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            let settings = self.settings();
            if !settings.enabled {
                self.set_phase(app, TranscriptionPhaseDto::Idle, 0);
                return;
            }
            if self.inner.state.operation_is_active() {
                self.set_phase(app, TranscriptionPhaseDto::WaitingForBackup, 0);
                helper.unload();
                drop(at_work);
                if !self.wait_for_backup() {
                    return;
                }
                continue;
            }
            let mut candidates = match self.pending(&settings) {
                Ok(candidates) => candidates,
                Err(error) => {
                    self.inner.state.report_failure(
                        "transcription",
                        "queue_read",
                        &error,
                        None,
                        None,
                    );
                    self.set_phase(app, TranscriptionPhaseDto::Idle, 0);
                    return;
                }
            };
            candidates.retain(|candidate| !unwritable.contains(&candidate.output_root));
            let queued = candidates.len() as u64;
            if queued == 0 {
                self.set_phase(app, TranscriptionPhaseDto::Idle, 0);
                return;
            }
            let on_server = settings.model == ModelChoice::Server;
            if !self.selected_model_ready() {
                let phase = if on_server {
                    TranscriptionPhaseDto::WaitingForKey
                } else {
                    TranscriptionPhaseDto::WaitingForModel
                };
                self.set_phase(app, phase, queued);
                if settings.model == ModelChoice::TinyAsr {
                    // Nothing the user can download brings this one back.
                    self.show_error(app, EngineError::BundledModelUnavailable);
                }
                return;
            }
            let closed = *self.inner.server_closed_until.lock();
            let candidate = if on_server && closed.is_some_and(|until| SystemTime::now() < until) {
                None
            } else {
                self.next_unheld(candidates)
            };
            let Some(candidate) = candidate else {
                self.set_phase(app, TranscriptionPhaseDto::WaitingForServer, queued);
                return;
            };
            if self.create_output_folder(&candidate.output_root).is_err() {
                if !self.is_waiting(&candidate) {
                    self.show_output_failure(app);
                    unwritable.insert(candidate.output_root);
                }
                continue;
            }
            let stop = if on_server {
                // Read for every recording, so a replaced key is used from the next one on.
                let Some(key) = self.read_server_key() else {
                    self.set_phase(app, TranscriptionPhaseDto::WaitingForKey, queued);
                    return;
                };
                helper.unload();
                let mut server = self.inner.server.engine(key.clone());
                if !server_checked {
                    match server.check(&cancel) {
                        Ok(()) => server_checked = true,
                        Err(EngineError::Cancelled) => continue,
                        Err(error) => {
                            if error == EngineError::KeyRejected {
                                self.reject_server_key(&key);
                            }
                            let phase = self.wait_out(error);
                            if self.inner.runtime.lock().job.phase != phase {
                                self.audit(
                                    AuditLevel::Warning,
                                    "transcription.server_unavailable",
                                    &[("reason", AuditValue::Text(error.message_code()))],
                                );
                            }
                            self.set_phase(app, phase, queued);
                            return;
                        }
                    }
                }
                self.transcribe_next(app, &settings, &candidate, queued, &mut server, Some(&key))
            } else {
                self.transcribe_next(app, &settings, &candidate, queued, helper, None)
            };
            if stop {
                return;
            }
        }
    }

    /// The first recording that is not waiting for another try. One the server already failed on
    /// comes after those it has not, so it cannot keep the others back.
    fn next_unheld(&self, candidates: Vec<Candidate>) -> Option<Candidate> {
        let now = SystemTime::now();
        let held = self.inner.held.lock();
        let hold = |candidate: &Candidate| held.get(&candidate.recording_id);
        candidates
            .into_iter()
            .filter(|candidate| hold(candidate).is_none_or(|hold| hold.until <= now))
            .min_by_key(|candidate| hold(candidate).map_or(0, |hold| hold.failures))
    }

    /// What the queue waits for after the server turned it away.
    fn wait_out(&self, error: EngineError) -> TranscriptionPhaseDto {
        match error {
            EngineError::KeyRejected => TranscriptionPhaseDto::WaitingForKey,
            EngineError::ServerLimitReached(wait) => {
                *self.inner.server_closed_until.lock() = Some(SystemTime::now() + wait);
                TranscriptionPhaseDto::WaitingForServer
            }
            _ => TranscriptionPhaseDto::WaitingForServer,
        }
    }

    fn hold(&self, recording_id: &str) {
        let mut held = self.inner.held.lock();
        let failures = held.get(recording_id).map_or(0, |hold| hold.failures);
        let wait = HOLD.saturating_mul(1 << failures.min(16)).min(LONGEST_HOLD);
        held.insert(
            recording_id.to_owned(),
            Hold {
                failures: failures + 1,
                until: SystemTime::now() + wait,
            },
        );
    }

    /// Waits for the running backup to release its slot. Returns false when the app quits
    /// first.
    fn wait_for_backup(&self) -> bool {
        while self.inner.state.operation_is_active() {
            if self.inner.shutting_down.load(Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(BACKUP_POLL_INTERVAL);
        }
        !self.inner.shutting_down.load(Ordering::SeqCst)
    }

    fn pending(&self, settings: &TranscriptionSettings) -> Result<Vec<Candidate>, CoreError> {
        let (recordings, rule_names) = {
            let ledger = self.inner.state.ledger.lock();
            let mut rule_names = std::collections::HashMap::new();
            for rule in ledger.backup_rules(true)? {
                for source in ledger.sources_for_rule(&rule.id)? {
                    rule_names.insert(source.id, rule.name.clone());
                }
            }
            (ledger.verified_recordings()?, rule_names)
        };
        let skipped = self.inner.skipped.lock().clone();
        let destination = self.inner.state.destination();
        let mut candidates = pending_candidates(
            recordings,
            settings,
            &destination,
            &self.inner.defaults.former_output_directory,
            &skipped,
            &SourceLabels {
                rule_names,
                offset: Some(clock::local_offset()),
            },
        );
        if let Err(error) = self.inner.state.check_destination() {
            candidates.retain(|candidate| !needs_backup_folder(candidate, &destination, &error));
        }
        Ok(candidates)
    }

    /// Whether `candidate` cannot be read or its transcript written right now, for a reason that is
    /// not its own. The queue finds it again once its folder is back.
    fn is_waiting(&self, candidate: &Candidate) -> bool {
        let state = &self.inner.state;
        !candidate.audio_path.is_file()
            || state
                .check_destination()
                .is_err_and(|error| needs_backup_folder(candidate, &state.destination(), &error))
    }

    /// Transcribes one recording and records the outcome. Returns whether the pass must stop.
    fn transcribe_next(
        &self,
        app: &AppHandle,
        settings: &TranscriptionSettings,
        candidate: &Candidate,
        queued: u64,
        engine: &mut dyn TranscriptionEngine,
        server_key: Option<&str>,
    ) -> bool {
        let item = candidate.display_name();
        let cancel = {
            let mut runtime = self.inner.runtime.lock();
            runtime.job.phase = TranscriptionPhaseDto::Transcribing;
            runtime.job.current_item = Some(item.clone());
            runtime.job.percent = 0;
            runtime.job.queued_count = queued;
            runtime.job_cancel.clone()
        };
        self.publish(app);

        let (model_audit, model_label) = match &settings.model {
            ModelChoice::Server => (SERVER_MODEL, SERVER_MODEL_LABEL.to_owned()),
            ModelChoice::TinyAsr => (TINY_ASR_MODEL, TINY_ASR_MODEL_LABEL.to_owned()),
            ModelChoice::Cohere => (COHERE_MODEL, COHERE_MODEL_LABEL.to_owned()),
            ModelChoice::Catalog { id } => whisper_model(id)
                .map_or(("custom", id.clone()), |model| {
                    (model.id, model.label.to_owned())
                }),
            ModelChoice::Custom { .. } => ("custom", "custom".to_owned()),
        };
        let progress = {
            let service = self.clone();
            let app = app.clone();
            Box::new(move |percent: i32| service.set_progress(&app, percent))
        };
        let dictionary =
            DictionaryContext::compile(settings.dictionary_enabled, &settings.dictionary);
        let translator = settings
            .translation
            .is_configured()
            .then(|| OllamaTranslator {
                url: settings.translation.ollama_url.clone(),
                model: settings.translation.ollama_model.clone(),
            });
        let started = Instant::now();
        let result = transcribe_one(
            candidate,
            &Job {
                model: self.selected_local_model().as_ref(),
                model_label: &model_label,
                options: &settings.whisper,
                dictionary: &dictionary,
                translation: translator.as_ref().map(|translator| TranslationJob {
                    translator,
                    target_language: &settings.translation.target_language,
                }),
                can_write: &|| self.check_folder(&candidate.output_root).is_ok(),
                cancel,
            },
            engine,
            progress,
        );
        if let (Err(EngineError::KeyRejected), Some(key)) = (&result, server_key) {
            self.reject_server_key(key);
        }
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.finish_item(app, candidate, &item, model_audit, elapsed, result)
    }

    fn set_progress(&self, app: &AppHandle, percent: i32) {
        let percent = u8::try_from(percent.clamp(0, 100)).unwrap_or(0);
        let changed = {
            let mut runtime = self.inner.runtime.lock();
            let changed = runtime.job.percent != percent;
            runtime.job.percent = percent;
            changed
        };
        if changed {
            self.publish(app);
        }
    }

    fn finish_item(
        &self,
        app: &AppHandle,
        candidate: &Candidate,
        item: &str,
        model: &str,
        duration_ms: u64,
        result: Result<Finished, EngineError>,
    ) -> bool {
        let item_field = crate::app_state::loggable_label(item);
        let mut phase = TranscriptionPhaseDto::Idle;
        let stop = match result {
            Ok(finished) => {
                self.inner.held.lock().remove(&candidate.recording_id);
                {
                    let mut runtime = self.inner.runtime.lock();
                    runtime.job.completed_count = runtime.job.completed_count.saturating_add(1);
                    runtime.job.last_completed_at = Some(clock::now_string());
                }
                self.audit(
                    AuditLevel::Info,
                    "transcription.completed",
                    &[
                        ("item", AuditValue::Text(item_field)),
                        ("model", AuditValue::Text(model)),
                        ("count", AuditValue::Unsigned(finished.segments as u64)),
                        ("files", AuditValue::Unsigned(finished.files_written as u64)),
                        (
                            "converted",
                            AuditValue::Unsigned(finished.files_translated as u64),
                        ),
                        (
                            "mode",
                            AuditValue::Text(match finished.start_source {
                                Some(StartSource::FileName) => "file_name_time",
                                Some(StartSource::ModifiedTime) => "modified_time",
                                None => "elapsed_time",
                            }),
                        ),
                        ("duration_ms", AuditValue::Unsigned(duration_ms)),
                    ],
                );
                false
            }
            Err(EngineError::Cancelled) => {
                self.audit(
                    AuditLevel::Info,
                    "transcription.cancelled",
                    &[("item", AuditValue::Text(item_field))],
                );
                true
            }
            Err(
                error @ (EngineError::KeyRejected
                | EngineError::ServerUnavailable
                | EngineError::ServerLimitReached(_)),
            ) => {
                // Not the recording's fault: it stays in the queue, and the phase says what for.
                if error != EngineError::KeyRejected {
                    self.hold(&candidate.recording_id);
                }
                phase = self.wait_out(error);
                self.audit(
                    AuditLevel::Warning,
                    "transcription.postponed",
                    &[
                        ("item", AuditValue::Text(item_field)),
                        ("model", AuditValue::Text(model)),
                        ("reason", AuditValue::Text(error.message_code())),
                    ],
                );
                true
            }
            Err(error) if self.is_waiting(candidate) => {
                self.audit(
                    AuditLevel::Warning,
                    "transcription.postponed",
                    &[
                        ("item", AuditValue::Text(item_field)),
                        ("model", AuditValue::Text(model)),
                        ("reason", AuditValue::Text(error.message_code())),
                    ],
                );
                false
            }
            Err(error) => {
                // A missing model fails every recording the same way, so it is not held against
                // this one. An unreachable Ollama would too, but the transcript was already
                // written and transcribing again just to fail again is the expensive part, so
                // the recording is skipped and the pass stops.
                let model_problem = matches!(
                    error,
                    EngineError::ModelUnavailable | EngineError::BundledModelUnavailable
                );
                let stop = model_problem || error == EngineError::TranslationUnavailable;
                if !model_problem {
                    self.inner
                        .skipped
                        .lock()
                        .insert(candidate.recording_id.clone());
                    let mut runtime = self.inner.runtime.lock();
                    runtime.job.failed_count = runtime.job.failed_count.saturating_add(1);
                }
                let public = public_error(error.message_code(), true);
                self.inner.state.report_public_failure(
                    "transcription",
                    "transcribe",
                    &public,
                    Some(item),
                );
                self.audit(
                    AuditLevel::Warning,
                    "transcription.failed",
                    &[
                        ("item", AuditValue::Text(item_field)),
                        ("model", AuditValue::Text(model)),
                        ("reason", AuditValue::Text(error.message_code())),
                    ],
                );
                self.inner.runtime.lock().error = Some(public);
                stop
            }
        };
        {
            let mut runtime = self.inner.runtime.lock();
            runtime.job.current_item = None;
            runtime.job.percent = 0;
            if stop {
                runtime.job.phase = phase;
            }
        }
        self.publish(app);
        stop
    }

    fn set_phase(&self, app: &AppHandle, phase: TranscriptionPhaseDto, queued: u64) {
        let changed = {
            let mut runtime = self.inner.runtime.lock();
            // The key's state is not part of the job, and may be the only thing that changed.
            let changed = runtime.job.phase != phase
                || runtime.job.queued_count != queued
                || phase == TranscriptionPhaseDto::WaitingForKey;
            runtime.job.phase = phase;
            runtime.job.queued_count = queued;
            runtime.job.current_item = None;
            runtime.job.percent = 0;
            changed
        };
        if changed {
            self.publish(app);
        }
    }

    /// Shows an error that stays true until something changes, once.
    fn show_error(&self, app: &AppHandle, error: EngineError) {
        let public = public_error(error.message_code(), false);
        if self.inner.runtime.lock().error.replace(public.clone()) != Some(public) {
            self.publish(app);
        }
    }

    fn show_output_failure(&self, app: &AppHandle) {
        let public = public_error(EngineError::OutputFailed.message_code(), true);
        self.inner
            .state
            .report_public_failure("transcription", "queue", &public, None);
        self.inner.runtime.lock().error = Some(public);
        self.publish(app);
    }
}

/// Whether `candidate` cannot be read or its transcript written for `error`, the reason the backup
/// folder cannot be used.
fn needs_backup_folder(candidate: &Candidate, backup_folder: &Path, error: &CoreError) -> bool {
    let depends = |path| depends_on_backup_folder(path, backup_folder, error);
    // One that only cannot be written still gives its recordings.
    let is_readable =
        matches!(error, CoreError::DestinationPermissionDenied) && backup_folder.read_dir().is_ok();
    depends(&candidate.output_root) || !is_readable && depends(&candidate.audio_path)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use backup_core::{ledger::VerifiedRecording, source::SourceRecord};

    use super::*;
    use crate::transcription::{
        queue::tests::recording,
        tests::{another_disk, service},
    };

    fn candidate(id: &str) -> Candidate {
        Candidate {
            recording_id: id.to_owned(),
            relative_path: format!("{id}.WAV").into(),
            audio_path: format!("{id}.WAV").into(),
            output_root: "transcripts".into(),
            missing: Vec::new(),
            missing_translations: Vec::new(),
            source: String::new(),
            name_start: None,
            modified_at: None,
        }
    }

    #[test]
    fn an_unusable_backup_folder_holds_back_only_what_depends_on_it() {
        let (service, root) = service();
        let (current, earlier) = (root.path().join("Backup Mic"), root.path().join("Earlier"));
        std::fs::create_dir(&earlier).unwrap();
        let verified_at = "2026-10-28T02:00:00Z";
        {
            let mut ledger = service.inner.state.ledger.lock();
            let source = SourceRecord {
                id: recording("", "", "").source_id,
                rule_id: ledger.dji_rule().unwrap().id,
                volume_uuid: "11111111-1111-4111-8111-111111111111".to_owned(),
                legacy_slot: None,
                display_name: "TX01".to_owned(),
            };
            ledger.upsert_source(&source, verified_at).unwrap();
        }
        for (folder, id, archive_root) in [
            (&current, "current", None),
            (&earlier, "earlier", Some(earlier.clone())),
        ] {
            let name = format!("{id}.m4a");
            std::fs::write(folder.join(&name), "audio").unwrap();
            let recording = VerifiedRecording {
                archive_root,
                backup_run_id: id.to_owned(),
                ..recording(id, &name, verified_at)
            };
            let mut ledger = service.inner.state.ledger.lock();
            ledger
                .begin_backup_run(id, &recording.source_id, verified_at, 4)
                .unwrap();
            ledger.commit_verified_recording(&recording).unwrap();
        }
        let pending = |output_directory| {
            let settings = TranscriptionSettings {
                enabled: true,
                include_existing_recordings: true,
                output_directory,
                ..TranscriptionSettings::default()
            };
            service.pending(&settings).unwrap()
        };
        let ids = |candidates: Vec<Candidate>| {
            let ids = candidates
                .into_iter()
                .map(|candidate| candidate.recording_id);
            ids.collect::<Vec<_>>()
        };
        let candidates = pending(None);
        assert_eq!(ids(candidates.clone()), ["current", "earlier"]);
        assert!(
            !candidates
                .iter()
                .any(|candidate| service.is_waiting(candidate))
        );

        service.inner.state.runtime.lock().destination_identity = Some(another_disk());
        assert_eq!(ids(pending(None)), ["earlier"]);
        assert_eq!(ids(pending(Some(current.join("text")))), [""; 0]);
        assert!(service.is_waiting(&candidates[0]), "found before the swap");
        assert!(!service.is_waiting(&candidates[1]));
        for candidate in &candidates {
            let created = service.create_output_folder(&candidate.output_root);
            assert_eq!(created.is_ok(), candidate.recording_id == "earlier");
        }
        assert!(!current.join("transcripts").exists());

        service.inner.state.runtime.lock().destination_identity = None;
        let set_mode = |mode| {
            std::fs::set_permissions(&current, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let elsewhere = || Some(earlier.join("text"));
        set_mode(0o500);
        assert_eq!(ids(pending(None)), ["earlier"]);
        assert_eq!(ids(pending(elsewhere())), ["current", "earlier"]);
        set_mode(0o000);
        assert_eq!(ids(pending(elsewhere())), ["earlier"]);
        set_mode(0o700);
    }

    #[test]
    fn a_recording_the_server_failed_on_lets_the_others_go_first() {
        let (service, _root) = service();
        let next = || {
            let queue = ["old", "middle", "new"].map(candidate);
            service
                .next_unheld(queue.into())
                .map(|candidate| candidate.recording_id)
        };
        let wait_is_over = |id: &str| {
            service.inner.held.lock().get_mut(id).unwrap().until = SystemTime::now();
        };
        assert_eq!(next().as_deref(), Some("old"));
        service.hold("old");
        assert_eq!(next().as_deref(), Some("middle"));
        wait_is_over("old");
        assert_eq!(next().as_deref(), Some("middle"), "it has not failed yet");
        service.hold("middle");
        service.hold("new");
        assert_eq!(next().as_deref(), Some("old"));
        service.hold("old");
        assert_eq!(next(), None);

        for _ in 0..40 {
            service.hold("old");
        }
        let wait = service.inner.held.lock()["old"].until;
        assert!(wait <= SystemTime::now() + LONGEST_HOLD);
        service.request_run();
        assert_eq!(next().as_deref(), Some("old"));
    }

    #[test]
    fn a_used_up_day_closes_the_server_until_it_is_over_or_the_user_asks() {
        let (service, _root) = service();
        let closed = || *service.inner.server_closed_until.lock();
        assert_eq!(
            service.wait_out(EngineError::ServerUnavailable),
            TranscriptionPhaseDto::WaitingForServer
        );
        assert_eq!(closed(), None);
        let hour = Duration::from_secs(60 * 60);
        assert_eq!(
            service.wait_out(EngineError::ServerLimitReached(hour)),
            TranscriptionPhaseDto::WaitingForServer
        );
        assert!(closed().unwrap() > SystemTime::now() + hour / 2);
        service.request_run();
        assert_eq!(closed(), None);
    }
}
