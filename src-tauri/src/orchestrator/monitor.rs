//! The Disk Arbitration thread: device events and the periodic rescan.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, mpsc};
use std::thread;
use std::thread::JoinHandle;
use std::time::Instant;

use backup_core::error::CoreError;
use backup_core::rule::compile_rule;
use backup_core::rule_scanner::scan_rule_once;
use tauri::AppHandle;

use crate::app_state::AppState;
use crate::clock;
use crate::lifecycle::StartupRecord;
use crate::platform::device_registry::DeviceRegistry;
use crate::platform::macos::DiskArbitrationMonitor;
use crate::rescan::{RescanDecision, RescanScheduler};
use crate::transcription::backup_folder_changed;

use super::run::{BackupTrigger, start_backup};
use super::shared::{adapter_public_error, matched_legacy_transmitter};

pub struct DeviceOrchestrator {
    stop: Arc<AtomicBool>,
    monitor: Option<DiskArbitrationMonitor>,
    thread: Option<JoinHandle<()>>,
}

/// A backup that should start, kept until it does.
#[derive(Debug, Default)]
struct BackupIntent {
    trigger: Option<BackupTrigger>,
    waits_for_storage: bool,
    /// How many backups had started when it was last asked for.
    asked_after: u64,
}

impl BackupIntent {
    /// The first reason stays the one the run is logged with.
    fn request(&mut self, state: &AppState, trigger: BackupTrigger) {
        self.trigger.get_or_insert(trigger);
        self.asked_after = state.started_backups();
    }

    /// What to start now. A start the backup folder refused is not tried again until the folder
    /// can be used, so the failure is reported once. While automatic backup is off only the user's
    /// own request starts; what else waits is kept for when it is on again. A backup that started
    /// after the last request has covered it.
    fn due(&mut self, state: &AppState, is_manual: bool) -> Option<BackupTrigger> {
        if self.asked_after != state.started_backups() {
            *self = Self::default();
        }
        let trigger = self
            .trigger
            .filter(|_| !self.waits_for_storage || state.storage_is_usable())?;
        if is_manual {
            Some(BackupTrigger::Manual)
        } else {
            state.automatic_backup_enabled().then_some(trigger)
        }
    }

    /// Returns whether `result` is a failure to report.
    fn settle(&mut self, result: &Result<(), CoreError>) -> bool {
        self.waits_for_storage = false;
        match result {
            Err(CoreError::Busy) => false,
            Ok(()) | Err(CoreError::DeviceRemoved) => {
                self.trigger = None;
                false
            }
            Err(error) if error.is_unusable_destination() => {
                self.waits_for_storage = true;
                true
            }
            Err(_) => {
                self.trigger = None;
                true
            }
        }
    }
}

impl DeviceOrchestrator {
    pub fn start(app: AppHandle, state: AppState, startup: StartupRecord) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let monitor = DiskArbitrationMonitor::start(sender)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("backup-mic-device-events".to_owned())
            .spawn(move || {
                startup.write(&state);
                state.refresh_storage(&app);
                let mut storage_due = Instant::now() + state.storage_interval();
                let mut registry = DeviceRegistry::default();
                let mut scheduler = RescanScheduler::new(state.rescan_interval());
                let mut intent = BackupIntent::default();
                while !thread_stop.load(Ordering::SeqCst) {
                    // Device events arrive at once; the timeout only paces the rescans.
                    match receiver.recv_timeout(std::time::Duration::from_secs(1)) {
                        Ok(event) => {
                            storage_due = Instant::now();
                            for lifecycle in registry.apply(event) {
                                if state.handle_lifecycle(&app, lifecycle).is_some() {
                                    intent.request(&state, BackupTrigger::DeviceDetected);
                                }
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => {
                            if thread_stop.load(Ordering::SeqCst) {
                                break;
                            }
                            let error = adapter_public_error("device_monitor_disconnected", true);
                            state.report_public_failure(
                                "device_lifecycle",
                                "event_channel",
                                &error,
                                None,
                            );
                            break;
                        }
                    }
                    let now = Instant::now();
                    if now >= storage_due {
                        state.refresh_storage(&app);
                        storage_due = now + state.storage_interval();
                    }
                    if state.take_storage_recovery() {
                        backup_folder_changed(&app);
                        if state.automatic_backup_enabled() {
                            intent.request(&state, BackupTrigger::DestinationAvailable);
                        }
                    }
                    scheduler.set_interval(state.rescan_interval(), now);
                    let matched_sources = state.matched_sources();
                    for source_id in scheduler.mounted_sources() {
                        if !matched_sources.contains_key(&source_id) {
                            scheduler.unmount(&source_id);
                        }
                    }
                    let local_offset = clock::local_offset();
                    for (source_id, matched) in &matched_sources {
                        if !scheduler.is_mounted(source_id) {
                            scheduler.mount(
                                source_id.clone(),
                                matched.initial_fingerprint.clone(),
                                now,
                            );
                        }
                    }
                    for source_id in scheduler.due_sources(now) {
                        if !state.automatic_backup_enabled() {
                            scheduler.defer(&source_id, now);
                            continue;
                        }
                        let Some(matched) = matched_sources.get(&source_id) else {
                            scheduler.unmount(&source_id);
                            continue;
                        };
                        let fingerprint = compile_rule(matched.rule.clone()).and_then(|rule| {
                            scan_rule_once(
                                &matched.authority.descriptor.mount_root,
                                &rule,
                                local_offset,
                            )
                            .map(|scan| scan.fingerprint)
                        });
                        match fingerprint {
                            Ok(fingerprint) => {
                                if matches!(
                                    scheduler.observe(
                                        source_id.clone(),
                                        fingerprint,
                                        now,
                                        state.operation_is_active(),
                                    ),
                                    RescanDecision::RequestBackup | RescanDecision::KeepPending
                                ) {
                                    intent.request(&state, BackupTrigger::SourceChanged);
                                }
                            }
                            Err(error) => {
                                scheduler.defer(&source_id, now);
                                let transmitter = matched_legacy_transmitter(matched);
                                state.report_failure(
                                    "automatic_rescan",
                                    "metadata_scan",
                                    &error,
                                    transmitter,
                                    None,
                                );
                                state.set_error(&app, error, transmitter);
                            }
                        }
                    }
                    let is_manual = matched_sources
                        .keys()
                        .any(|source_id| state.manual_backup_should_start_for(source_id));
                    if is_manual {
                        intent.request(&state, BackupTrigger::Manual);
                    }
                    if matched_sources.is_empty() {
                        intent = BackupIntent::default();
                    }
                    let Some(trigger) = intent.due(&state, is_manual) else {
                        continue;
                    };
                    let result = start_backup(app.clone(), state.clone(), trigger);
                    let is_failure = intent.settle(&result);
                    match result {
                        Ok(()) => scheduler.mark_backup_started(),
                        Err(error) if is_failure => {
                            let waits_for_storage = error.is_unusable_destination();
                            state.report_failure(
                                "automatic_backup",
                                "operation_start",
                                &error,
                                None,
                                None,
                            );
                            state.set_error(&app, error, None);
                            scheduler.mark_backup_started();
                            if waits_for_storage {
                                state.refresh_storage(&app);
                                storage_due = now + state.storage_interval();
                            }
                        }
                        Err(_) => {}
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            stop,
            monitor: Some(monitor),
            thread: Some(thread),
        })
    }
}

impl Drop for DeviceOrchestrator {
    fn drop(&mut self) {
        // Stop is set first: dropping the monitor disconnects the channel, which wakes the
        // thread, and it must not take that for a failure.
        self.stop.store(true, Ordering::SeqCst);
        self.monitor.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use backup_core::ledger::Ledger;
    use backup_core::preferences::PreferenceFlag;
    use tempfile::{TempDir, tempdir};

    use crate::dto::{StorageDto, StorageStatusDto};

    use super::*;

    struct Fixture {
        state: AppState,
        _root: TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempdir().unwrap();
            let ledger = Ledger::open(root.path().join("ledger.sqlite3")).unwrap();
            let state = AppState::new(ledger, root.path().to_path_buf(), true, false).unwrap();
            Self { state, _root: root }
        }

        fn storage_is(&self, status: StorageStatusDto) {
            self.state.runtime.lock().snapshot.storage = Some(StorageDto {
                status,
                volume_name: None,
                free_bytes: None,
                cloud: None,
                recording_count: 0,
                recording_bytes: 0,
            });
        }

        fn switch_automatic_backup(&self, enabled: bool) {
            let preferences = self
                .state
                .persist_flag(
                    PreferenceFlag::AutomaticBackup,
                    enabled,
                    "2026-08-10T00:00:00Z",
                )
                .unwrap();
            self.state.apply_persisted_preferences(preferences);
        }
    }

    #[test]
    fn a_backup_waits_for_its_folder_and_starts_when_the_folder_is_back() {
        let fixture = Fixture::new();
        let mut intent = BackupIntent::default();
        assert_eq!(intent.due(&fixture.state, false), None);
        intent.request(&fixture.state, BackupTrigger::DeviceDetected);
        intent.request(&fixture.state, BackupTrigger::DestinationAvailable);
        fixture.storage_is(StorageStatusDto::VolumeMissing);
        let first = Some(BackupTrigger::DeviceDetected);
        assert_eq!(intent.due(&fixture.state, false), first);

        assert!(intent.settle(&Err(CoreError::DestinationVolumeMissing)));
        assert_eq!(intent.due(&fixture.state, false), None);
        fixture.storage_is(StorageStatusDto::Available);
        assert_eq!(intent.due(&fixture.state, false), first);

        assert!(!intent.settle(&Err(CoreError::Busy)));
        assert_eq!(intent.due(&fixture.state, false), first);
        assert!(!intent.settle(&Ok(())));
        assert_eq!(intent.due(&fixture.state, false), None);
    }

    #[test]
    fn a_backup_nobody_asked_for_waits_while_automatic_backup_is_off() {
        let fixture = Fixture::new();
        for refused in [CoreError::DestinationVolumeMissing, CoreError::Busy] {
            let mut intent = BackupIntent::default();
            intent.request(&fixture.state, BackupTrigger::DeviceDetected);
            intent.settle(&Err(refused));

            fixture.switch_automatic_backup(false);
            assert_eq!(intent.due(&fixture.state, false), None);
            assert_eq!(
                intent.due(&fixture.state, true),
                Some(BackupTrigger::Manual)
            );
            fixture.switch_automatic_backup(true);
            assert_eq!(
                intent.due(&fixture.state, false),
                Some(BackupTrigger::DeviceDetected)
            );
        }
    }

    #[test]
    fn a_backup_that_started_since_takes_the_place_of_the_waiting_one() {
        let fixture = Fixture::new();
        let state = &fixture.state;
        let mut intent = BackupIntent::default();
        intent.request(state, BackupTrigger::DeviceDetected);
        intent.settle(&Err(CoreError::DestinationVolumeMissing));

        // Choosing the folder again starts a backup itself.
        let run = state.begin_operation().unwrap();
        state.count_started_backup();
        assert_eq!(intent.due(state, false), None);
        drop(run);
        assert_eq!(intent.due(state, false), None);

        // What is new since that backup started still gets its own.
        intent.request(state, BackupTrigger::DeviceDetected);
        state.count_started_backup();
        intent.request(state, BackupTrigger::SourceChanged);
        intent.settle(&Err(CoreError::Busy));
        assert_eq!(
            intent.due(state, false),
            Some(BackupTrigger::DeviceDetected)
        );
    }

    #[test]
    fn other_work_does_not_take_the_place_of_a_waiting_backup() {
        let fixture = Fixture::new();
        let state = &fixture.state;
        let mut intent = BackupIntent::default();
        intent.request(state, BackupTrigger::DestinationAvailable);
        let trash = state.begin_operation().unwrap();
        intent.settle(&Err(CoreError::Busy));
        drop(trash);
        assert_eq!(
            intent.due(state, false),
            Some(BackupTrigger::DestinationAvailable)
        );
    }

    #[test]
    fn a_backup_that_cannot_start_for_another_reason_is_reported_and_dropped() {
        let fixture = Fixture::new();
        let mut intent = BackupIntent::default();
        intent.request(&fixture.state, BackupTrigger::SourceChanged);
        assert!(intent.settle(&Err(CoreError::InvalidRequest)));
        assert_eq!(intent.due(&fixture.state, false), None);
    }
}
