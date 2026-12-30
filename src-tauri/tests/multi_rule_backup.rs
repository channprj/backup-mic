use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use backup_core::{
    artifact::{
        AudioDescription, ConversionStatus, OutputFormat, RetirementStatus, VerifiedArtifact,
        VerifiedAudioProperties,
    },
    backup::{CancellationToken, CopyFaultPoint},
    batch::BatchPhase,
    clock::Clock,
    deletion::TrashAdapter,
    error::CoreError,
    hash::hash_file,
    ledger::{Ledger, VerifiedRecording},
    preferences::PreferenceLimit,
    rule::{BackupRule, BackupRuleDraft, compile_rule},
    rule_scanner::scan_rule_once,
    source::{MountedSourceAuthority, SourceId, SourceRecord},
    state::{BackupPhase, CurrentStage},
};
use backup_mic_lib::{
    app_state::AppState,
    dto::AppSnapshotDto,
    orchestrator::{
        NoSourceCopyFaults, SourceCopyFaults, overall_backup_phase, run_matched_sources_observed,
        run_matched_sources_with_adapters,
    },
    platform::{device_registry::MountedVolume, macos::audio::AudioTools},
    rule_runtime::MatchedSource,
};
use tempfile::{TempDir, tempdir};
use time::UtcOffset;

struct InstantClock;

struct BackupTrash;

impl TrashAdapter for BackupTrash {
    fn move_to_trash(&self, absolute_path: &Path) -> Result<(), CoreError> {
        fs::remove_file(absolute_path).map_err(CoreError::CopyFailed)
    }
}

impl Clock for InstantClock {
    fn sleep(&self, _duration: Duration) {}
}

#[derive(Default)]
struct CountingClock {
    sleeps: AtomicUsize,
}

impl Clock for CountingClock {
    fn sleep(&self, _duration: Duration) {
        self.sleeps.fetch_add(1, Ordering::SeqCst);
    }
}

struct FakeAudioTools;

impl AudioTools for FakeAudioTools {
    fn inspect(&self, path: &Path) -> Result<AudioDescription, CoreError> {
        if path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("wav"))
        {
            Ok(AudioDescription {
                container: "WAVE".to_owned(),
                codec: "lpcm".to_owned(),
                sample_rate_hz: 48_000,
                channels: 1,
                audio_bytes: 96_000,
                packets: 48_000,
                frames_per_packet: 1,
                valid_frames: 48_000,
                total_frames: 48_000,
                priming_frames: 0,
                remainder_frames: 0,
                duration_micros: 1_000_000,
            })
        } else {
            Ok(AudioDescription {
                container: "m4af".to_owned(),
                codec: "aac".to_owned(),
                sample_rate_hz: 48_000,
                channels: 1,
                audio_bytes: 4,
                packets: 47,
                frames_per_packet: 1_024,
                valid_frames: 48_000,
                total_frames: 50_176,
                priming_frames: 2_112,
                remainder_frames: 64,
                duration_micros: 1_000_000,
            })
        }
    }

    fn convert_aac_lc_128k(
        &self,
        _input: &Path,
        output: &Path,
        _cancellation: &CancellationToken,
    ) -> Result<(), CoreError> {
        fs::write(output, b"m4a!").map_err(CoreError::CopyFailed)
    }
}

/// Edits the ledger behind the pipeline so the recording no longer qualifies for the
/// header-only mark, then reports the WAV as header-only. The mark fails inside the cohort.
struct HeaderOnlyAfterLedgerEdit {
    ledger_path: std::path::PathBuf,
}

impl AudioTools for HeaderOnlyAfterLedgerEdit {
    fn inspect(&self, _path: &Path) -> Result<AudioDescription, CoreError> {
        let connection = rusqlite::Connection::open(&self.ledger_path).unwrap();
        connection.busy_timeout(Duration::from_secs(5)).unwrap();
        connection
            .execute(
                "UPDATE recordings SET conversion_error_code = 'audio_conversion_failed'",
                [],
            )
            .unwrap();
        Ok(AudioDescription {
            container: "WAVE".to_owned(),
            codec: "lpcm".to_owned(),
            sample_rate_hz: 48_000,
            channels: 1,
            audio_bytes: 0,
            packets: 0,
            frames_per_packet: 1,
            valid_frames: 0,
            total_frames: 0,
            priming_frames: 0,
            remainder_frames: 0,
            duration_micros: 0,
        })
    }

    fn convert_aac_lc_128k(
        &self,
        _input: &Path,
        _output: &Path,
        _cancellation: &CancellationToken,
    ) -> Result<(), CoreError> {
        Err(CoreError::AudioToolFailed)
    }
}

struct FailSource {
    source_id: SourceId,
}

impl SourceCopyFaults for FailSource {
    fn check(&self, source_id: &SourceId, point: CopyFaultPoint) -> Result<(), CoreError> {
        if source_id == &self.source_id && point == CopyFaultPoint::SourceOpen {
            return Err(CoreError::CopyFailed(std::io::Error::other(
                "injected source failure",
            )));
        }
        Ok(())
    }
}

/// Fails a source read the way a pulled recorder does: the read error arrives first.
struct UnplugDuringCopy {
    source_id: SourceId,
    failed: AtomicBool,
}

impl SourceCopyFaults for UnplugDuringCopy {
    fn check(&self, source_id: &SourceId, point: CopyFaultPoint) -> Result<(), CoreError> {
        if source_id == &self.source_id && point == CopyFaultPoint::SourceOpen {
            self.failed.store(true, Ordering::SeqCst);
            return Err(CoreError::CopyFailed(std::io::Error::from_raw_os_error(6)));
        }
        Ok(())
    }
}

/// Delivers the unmount a moment after the read error, as Disk Arbitration does.
struct UnmountAfterFailureClock<'a> {
    faults: &'a UnplugDuringCopy,
    mount_root: std::path::PathBuf,
    sleeps_after_failure: AtomicUsize,
}

impl Clock for UnmountAfterFailureClock<'_> {
    fn sleep(&self, _duration: Duration) {
        if self.faults.failed.load(Ordering::SeqCst) {
            self.sleeps_after_failure.fetch_add(1, Ordering::SeqCst);
            let _ = fs::remove_dir_all(&self.mount_root);
        }
    }
}

struct EditRuleClock {
    state: AppState,
    draft: BackupRuleDraft,
    edited: AtomicBool,
}

impl Clock for EditRuleClock {
    fn sleep(&self, _duration: Duration) {
        if !self.edited.swap(true, Ordering::SeqCst) {
            self.state
                .save_backup_rule_for_state(self.draft.clone(), "2026-08-10T00:01:00Z")
                .unwrap();
        }
    }
}

struct Fixture {
    _state_root: TempDir,
    _destination: TempDir,
    ledger_path: std::path::PathBuf,
    state: AppState,
}

impl Fixture {
    fn new() -> Self {
        let state_root = tempdir().unwrap();
        let destination = tempdir().unwrap();
        let ledger_path = state_root.path().join("ledger.sqlite3");
        let ledger = Ledger::open(&ledger_path).unwrap();
        let state = AppState::new(ledger, destination.path().to_path_buf(), true, false).unwrap();
        Self {
            _state_root: state_root,
            _destination: destination,
            ledger_path,
            state,
        }
    }

    fn add_source(
        &self,
        name: &str,
        archive: &str,
        prefix: &str,
        uuid: &str,
    ) -> (TempDir, MatchedSource) {
        let source_root = tempdir().unwrap();
        let directory = source_root.path().join("RECORD/FOLDER01");
        fs::create_dir_all(&directory).unwrap();
        write_pcm_wav(&directory.join("REC0001.WAV"), 17);
        let draft = BackupRuleDraft {
            id: None,
            name: name.to_owned(),
            archive_directory_name: archive.to_owned(),
            enabled: true,
            volume_name_glob: format!("{name}_*"),
            required_path_globs: vec!["RECORD/**".to_owned()],
            backup_file_globs: vec!["RECORD/**/*.WAV".to_owned()],
            session_directory_globs: vec!["RECORD/FOLDER*".to_owned()],
            filename_prefix: prefix.to_owned(),
            filename_suffix: String::new(),
            date_folder_layout: Default::default(),
        };
        let rule = self
            .state
            .save_backup_rule_for_state(draft, "2026-08-10T00:00:00Z")
            .unwrap();
        let source = SourceRecord {
            id: SourceId::new(),
            rule_id: rule.id.clone(),
            volume_uuid: uuid.to_owned(),
            legacy_slot: None,
            display_name: format!("{name}_REC"),
        };
        self.state
            .upsert_source_for_state(&source, "2026-08-10T00:00:00Z")
            .unwrap();
        let mounted = MountedVolume {
            descriptor: backup_core::device::VolumeDescriptor {
                volume_uuid: uuid.to_owned(),
                mount_root: source_root.path().to_path_buf(),
                protocol: "USB".to_owned(),
                is_internal: false,
                is_removable: true,
                is_writable: true,
                media_name: "Generic Recorder".to_owned(),
                nominal_capacity: 32_000_000_000,
                mount_generation: 1,
            },
            display_name: format!("{name}_REC"),
        };
        let fingerprint = scan_rule_once(
            source_root.path(),
            &compile_rule(rule.clone()).unwrap(),
            UtcOffset::UTC,
        )
        .unwrap()
        .fingerprint;
        let matched = MatchedSource {
            authority: MountedSourceAuthority {
                source,
                descriptor: mounted.descriptor.clone(),
            },
            rule,
            mounted,
            initial_fingerprint: fingerprint,
        };
        self.state.install_matched_source_for_state(matched.clone());
        (source_root, matched)
    }

    /// Every daily audit log line written under the destination, in file order.
    fn audit_log(&self) -> String {
        fn collect(directory: &Path, output: &mut String) {
            let Ok(entries) = fs::read_dir(directory) else {
                return;
            };
            let mut paths = entries
                .map(|entry| entry.unwrap().path())
                .collect::<Vec<_>>();
            paths.sort();
            for path in paths {
                if path.is_dir() {
                    collect(&path, output);
                } else {
                    output.push_str(&fs::read_to_string(path).unwrap());
                }
            }
        }
        let mut output = String::new();
        collect(&self._destination.path().join("logs"), &mut output);
        output
    }

    fn recordings(&self) -> Vec<backup_core::ledger::VerifiedRecording> {
        Ledger::open(&self.ledger_path)
            .unwrap()
            .verified_recordings()
            .unwrap()
    }
}

#[test]
fn two_rules_with_equal_source_names_complete_independent_m4a_barriers() {
    let fixture = Fixture::new();
    let (zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    );
    let (sony_root, sony) = fixture.add_source(
        "SONY",
        "Sony PCM",
        "sony-",
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
    );

    let outcomes = run_matched_sources_with_adapters(
        &fixture.state,
        &[zoom.clone(), sony.clone()],
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
    )
    .unwrap();

    assert_eq!(outcomes.len(), 2);
    assert!(outcomes.iter().all(|outcome| {
        outcome.phase == BackupPhase::CompletedDeletionPending
            && outcome.deletion_ready
            && outcome.error.is_none()
    }));
    assert_eq!(
        overall_backup_phase(&outcomes),
        BackupPhase::CompletedDeletionPending
    );
    let recordings = fixture.recordings();
    assert_eq!(recordings.len(), 2);
    assert!(recordings.iter().all(|recording| {
        !fixture
            ._destination
            .path()
            .join(recording.artifact.relative_path.with_extension("wav"))
            .exists()
    }));
    assert!(
        Ledger::open(&fixture.ledger_path)
            .unwrap()
            .pending_superseded_wavs()
            .unwrap()
            .is_empty()
    );
    for (matched, root, archive, prefix) in [
        (&zoom, &zoom_root, "Zoom H1n", "zoom-"),
        (&sony, &sony_root, "Sony PCM", "sony-"),
    ] {
        let recording = recordings
            .iter()
            .find(|recording| recording.source_id == matched.authority.source.id)
            .unwrap();
        assert_eq!(recording.artifact.format, OutputFormat::M4a);
        assert_eq!(recording.artifact.audio.as_ref().unwrap().codec, "aac");
        assert!(recording.artifact.relative_path.starts_with(archive));
        assert!(
            recording
                .artifact
                .relative_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains(prefix)
        );
        let source_digest = hash_file(&root.path().join("RECORD/FOLDER01/REC0001.WAV")).unwrap();
        assert_eq!(recording.source_sha256, source_digest.sha256);
        let ledger = Ledger::open(&fixture.ledger_path).unwrap();
        let superseded = ledger
            .superseded_wav_evidence(&recording.id)
            .unwrap()
            .unwrap();
        assert_eq!(superseded.1, source_digest.size);
        assert_eq!(superseded.2, source_digest.sha256);
        assert_eq!(
            hash_file(
                &fixture
                    ._destination
                    .path()
                    .join(&recording.artifact.relative_path)
            )
            .unwrap()
            .sha256,
            recording.artifact.sha256
        );
        let outcome = outcomes
            .iter()
            .find(|outcome| outcome.source_id == matched.authority.source.id)
            .unwrap();
        assert_eq!(
            ledger
                .batch_run_evidence(&outcome.batch_run_id)
                .unwrap()
                .unwrap()
                .phase,
            BatchPhase::M4aCohortVerified
        );
    }
}

#[test]
fn the_configured_free_space_reserve_refuses_a_run_and_preserves_every_source() {
    let fixture = Fixture::new();
    let (zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    );
    let source_file = zoom_root.path().join("RECORD/FOLDER01/REC0001.WAV");
    let before = fs::read(&source_file).unwrap();

    // The largest reserve the setting allows cannot be satisfied by any test volume, so a run that
    // reads the preference must refuse. With the reserve still compiled in at 10 GiB this passes.
    let preferences = fixture
        .state
        .persist_limit(
            PreferenceLimit::FreeSpaceReserveGib,
            PreferenceLimit::FreeSpaceReserveGib.range().1,
            "2026-08-19T00:00:00Z",
        )
        .unwrap();
    fixture.state.apply_persisted_preferences(preferences);

    let result = run_matched_sources_with_adapters(
        &fixture.state,
        std::slice::from_ref(&zoom),
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
    );

    assert!(
        matches!(result, Err(CoreError::InsufficientCapacity)),
        "the run must refuse before copying, got {result:?}"
    );
    assert_eq!(fs::read(&source_file).unwrap(), before);
    assert!(fixture.recordings().is_empty());

    // A reserve the volume can satisfy lets the same run through, so the refusal came from the
    // preference and not from the fixture.
    let preferences = fixture
        .state
        .persist_limit(
            PreferenceLimit::FreeSpaceReserveGib,
            PreferenceLimit::FreeSpaceReserveGib.range().0,
            "2026-08-19T00:00:01Z",
        )
        .unwrap();
    fixture.state.apply_persisted_preferences(preferences);
    let outcomes = run_matched_sources_with_adapters(
        &fixture.state,
        std::slice::from_ref(&zoom),
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].error.is_none());
    assert_eq!(fixture.recordings().len(), 1);
}

#[test]
fn two_sources_share_one_stability_interval() {
    let fixture = Fixture::new();
    let (_zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "abababab-abab-4bab-8bab-abababababab",
    );
    let (_sony_root, sony) = fixture.add_source(
        "SONY",
        "Sony PCM",
        "sony-",
        "cdcdcdcd-cdcd-4dcd-8dcd-cdcdcdcdcdcd",
    );
    let clock = CountingClock::default();

    let outcomes = run_matched_sources_with_adapters(
        &fixture.state,
        &[zoom, sony],
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &clock,
        &CancellationToken::default(),
    )
    .unwrap();

    assert_eq!(outcomes.len(), 2);
    assert_eq!(clock.sleeps.load(Ordering::SeqCst), 1);
}

#[test]
fn one_source_copy_failure_does_not_block_the_other_source_cohort() {
    let fixture = Fixture::new();
    let (_zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    );
    let (sony_root, sony) = fixture.add_source(
        "SONY",
        "Sony PCM",
        "sony-",
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
    );

    let outcomes = run_matched_sources_with_adapters(
        &fixture.state,
        &[zoom.clone(), sony.clone()],
        &FakeAudioTools,
        &FailSource {
            source_id: sony.authority.source.id.clone(),
        },
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
    )
    .unwrap();

    let zoom_outcome = outcomes
        .iter()
        .find(|outcome| outcome.source_id == zoom.authority.source.id)
        .unwrap();
    let sony_outcome = outcomes
        .iter()
        .find(|outcome| outcome.source_id == sony.authority.source.id)
        .unwrap();
    assert_eq!(zoom_outcome.phase, BackupPhase::CompletedDeletionPending);
    assert!(zoom_outcome.deletion_ready);
    assert_eq!(sony_outcome.phase, BackupPhase::PartialFailure);
    assert_eq!(
        sony_outcome.error.as_ref().unwrap().message_code,
        "copy_failed"
    );
    let log = fixture.audit_log();
    let failure = log
        .lines()
        .find(|line| line.contains("operation.failed"))
        .unwrap();
    assert!(failure.contains("operation=\"backup_run\" stage=\"copy\" error_code=\"copy_failed\""));
    assert!(failure.contains("item=\"REC0001.WAV\""));
    assert!(failure.contains(&format!(
        "run=\"{}\" source=\"SONY_REC\"",
        &sony_outcome.batch_run_id[..8]
    )));
    assert!(
        log.lines()
            .any(|line| line.contains("ERROR backup.source_complete")
                && line.contains("source=\"SONY_REC\" mode=\"partial_failure\""))
    );
    assert!(!sony_outcome.deletion_ready);
    assert_eq!(overall_backup_phase(&outcomes), BackupPhase::PartialFailure);
    assert!(
        sony_root
            .path()
            .join("RECORD/FOLDER01/REC0001.WAV")
            .is_file()
    );
    let recordings = fixture.recordings();
    assert_eq!(recordings.len(), 1);
    assert_eq!(recordings[0].source_id, zoom.authority.source.id);
    assert_eq!(recordings[0].artifact.format, OutputFormat::M4a);
    assert_eq!(
        Ledger::open(&fixture.ledger_path)
            .unwrap()
            .batch_run_evidence(&sony_outcome.batch_run_id)
            .unwrap()
            .unwrap()
            .phase,
        BatchPhase::Copying
    );
}

#[test]
fn a_read_error_followed_by_an_unmount_is_reported_as_a_removed_device() {
    let fixture = Fixture::new();
    let (_zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    );
    let (sony_root, sony) = fixture.add_source(
        "SONY",
        "Sony PCM",
        "sony-",
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
    );
    let faults = UnplugDuringCopy {
        source_id: sony.authority.source.id.clone(),
        failed: AtomicBool::new(false),
    };
    let clock = UnmountAfterFailureClock {
        faults: &faults,
        mount_root: sony_root.path().to_path_buf(),
        sleeps_after_failure: AtomicUsize::new(0),
    };

    let outcomes = run_matched_sources_with_adapters(
        &fixture.state,
        &[zoom.clone(), sony.clone()],
        &FakeAudioTools,
        &faults,
        &BackupTrash,
        &clock,
        &CancellationToken::default(),
    )
    .unwrap();

    let sony_outcome = outcomes
        .iter()
        .find(|outcome| outcome.source_id == sony.authority.source.id)
        .unwrap();
    let zoom_outcome = outcomes
        .iter()
        .find(|outcome| outcome.source_id == zoom.authority.source.id)
        .unwrap();
    assert_eq!(
        sony_outcome.error.as_ref().unwrap().message_code,
        "device_removed"
    );
    assert_eq!(clock.sleeps_after_failure.load(Ordering::SeqCst), 1);
    assert_eq!(zoom_outcome.phase, BackupPhase::CompletedDeletionPending);
    assert!(zoom_outcome.error.is_none());
    let log = fixture.audit_log();
    let interrupted = log
        .lines()
        .find(|line| line.contains("backup.source_complete") && line.contains("SONY_REC"))
        .unwrap();
    assert!(interrupted.contains(" WARN "));
    assert!(interrupted.contains("mode=\"device_removed\" stage=\"copy\" item=\"REC0001.WAV\""));
    assert!(!log.contains("operation.failed"));
}

#[test]
fn the_audit_log_follows_each_file_and_tells_a_repeat_run_apart() {
    let fixture = Fixture::new();
    let (_zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    );
    let run = || {
        run_matched_sources_with_adapters(
            &fixture.state,
            std::slice::from_ref(&zoom),
            &FakeAudioTools,
            &NoSourceCopyFaults,
            &BackupTrash,
            &InstantClock,
            &CancellationToken::default(),
        )
        .unwrap()
    };

    let first = run();
    let second = run();

    assert_eq!(second[0].phase, BackupPhase::NothingNew);
    let log = fixture.audit_log();
    let first_run = format!(
        "run=\"{}\" source=\"ZOOM_REC\"",
        &first[0].batch_run_id[..8]
    );
    let second_run = format!(
        "run=\"{}\" source=\"ZOOM_REC\"",
        &second[0].batch_run_id[..8]
    );
    let lines_of = |run: &str| {
        log.lines()
            .filter(|line| line.contains(run))
            .map(|line| line.split_once(' ').unwrap().1.to_owned())
            .collect::<Vec<_>>()
    };
    let first_lines = lines_of(&first_run);
    assert_eq!(first_lines.len(), 4, "{log}");
    assert!(first_lines[0].starts_with("INFO backup.source_started"));
    assert!(first_lines[0].ends_with("files=1 copy_files=1 bytes=96044"));
    assert!(first_lines[1].starts_with("INFO backup.file_copied"));
    assert!(first_lines[1].contains("item=\"REC0001.WAV\" bytes=96044 duration_ms="));
    assert!(first_lines[2].starts_with("INFO backup.file_converted"));
    assert!(first_lines[2].contains("source_bytes=96044 output_bytes=4 duration_ms="));
    assert!(first_lines[3].starts_with("INFO backup.source_complete"));
    assert!(first_lines[3].contains("mode=\"completed\" files=1 copied=1 converted=1"));
    let second_lines = lines_of(&second_run);
    assert_eq!(second_lines.len(), 2, "{log}");
    assert!(second_lines[1].contains("mode=\"nothing_new\" files=1 copied=0 converted=0"));
}

#[test]
fn a_failed_header_only_mark_finishes_the_run_instead_of_hanging() {
    let fixture = Fixture::new();
    let (_zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    );
    let state = fixture.state.clone();
    let tools = HeaderOnlyAfterLedgerEdit {
        ledger_path: fixture.ledger_path.clone(),
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let outcomes = run_matched_sources_with_adapters(
            &state,
            &[zoom],
            &tools,
            &NoSourceCopyFaults,
            &BackupTrash,
            &InstantClock,
            &CancellationToken::default(),
        )
        .map(|outcomes| {
            outcomes
                .into_iter()
                .map(|outcome| outcome.error.map(|error| error.message_code))
                .collect::<Vec<_>>()
        });
        let _ = sender.send(outcomes);
    });

    let errors = receiver
        .recv_timeout(Duration::from_secs(20))
        .expect("the run must not wait on the ledger lock it already holds")
        .unwrap();

    assert_eq!(errors, vec![Some("invalid_request".to_owned())]);
}

#[test]
fn rule_edits_are_frozen_for_the_current_run_and_apply_to_only_new_files_next_run() {
    let fixture = Fixture::new();
    let (zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    );
    let mut edited = draft_from_rule(&zoom.rule);
    edited.filename_prefix = "field-".to_owned();
    let _operation = fixture.state.begin_operation().unwrap();
    let edit_clock = EditRuleClock {
        state: fixture.state.clone(),
        draft: edited,
        edited: AtomicBool::new(false),
    };

    run_matched_sources_with_adapters(
        &fixture.state,
        std::slice::from_ref(&zoom),
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &edit_clock,
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(fixture.state.snapshot().setting_applies_next_run);
    let first = fixture.recordings();
    assert_eq!(first.len(), 1);
    assert!(
        first[0]
            .artifact
            .relative_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("zoom-REC0001")
    );

    write_pcm_wav(&zoom_root.path().join("RECORD/FOLDER01/REC0002.WAV"), 29);
    run_matched_sources_with_adapters(
        &fixture.state,
        std::slice::from_ref(&zoom),
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
    )
    .unwrap();
    let recordings = fixture.recordings();
    assert_eq!(recordings.len(), 2);
    let names = recordings
        .iter()
        .map(|recording| {
            recording
                .artifact
                .relative_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    assert!(names.iter().any(|name| name.contains("zoom-REC0001")));
    assert!(names.iter().any(|name| name.contains("field-REC0002")));
}

#[test]
fn archive_and_layout_changes_leave_existing_artifacts_in_place() {
    let fixture = Fixture::new();
    let (zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Original Archive",
        "zoom-",
        "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
    );

    run_matched_sources_with_adapters(
        &fixture.state,
        std::slice::from_ref(&zoom),
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
    )
    .unwrap();
    let first = fixture.recordings().pop().unwrap();
    let first_path = first.artifact.relative_path.clone();
    let first_bytes = fs::read(fixture._destination.path().join(&first_path)).unwrap();

    let mut edited = draft_from_rule(&zoom.rule);
    edited.archive_directory_name = "Future Archive".to_owned();
    edited.date_folder_layout = backup_core::rule::DateFolderLayout::CompactDate;
    fixture
        .state
        .save_backup_rule_for_state(edited, "2026-08-10T00:01:00Z")
        .unwrap();
    write_pcm_wav(&zoom_root.path().join("RECORD/FOLDER01/REC0002.WAV"), 29);

    run_matched_sources_with_adapters(
        &fixture.state,
        std::slice::from_ref(&zoom),
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
    )
    .unwrap();

    let recordings = fixture.recordings();
    let unchanged = recordings
        .iter()
        .find(|recording| recording.source_relative_path.ends_with("REC0001.WAV"))
        .unwrap();
    let new = recordings
        .iter()
        .find(|recording| recording.source_relative_path.ends_with("REC0002.WAV"))
        .unwrap();
    assert_eq!(unchanged.artifact.relative_path, first_path);
    assert_eq!(
        fs::read(fixture._destination.path().join(&first_path)).unwrap(),
        first_bytes
    );
    let components = new
        .artifact
        .relative_path
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        components.first().map(String::as_str),
        Some("Future Archive")
    );
    assert!(
        components.get(1).is_some_and(|date| {
            date.len() == 6 && date.bytes().all(|byte| byte.is_ascii_digit())
        })
    );
}

#[test]
fn a_rule_backup_migrates_verified_dji_artifacts_before_reuse_planning() {
    let fixture = Fixture::new();
    let (_zoom_root, zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
    );
    let old_relative = Path::new("2026/08/260814-T01_MIC001_20260814_010203_edit.m4a");
    let old_path = fixture._destination.path().join(old_relative);
    fs::create_dir_all(old_path.parent().unwrap()).unwrap();
    fs::write(&old_path, b"verified legacy m4a").unwrap();
    let digest = hash_file(&old_path).unwrap();
    let dji_source = SourceId::new();
    {
        let mut ledger = Ledger::open(&fixture.ledger_path).unwrap();
        let rule = ledger.dji_rule().unwrap();
        ledger
            .upsert_source(
                &SourceRecord {
                    id: dji_source.clone(),
                    rule_id: rule.id,
                    volume_uuid: "dji-migration-integration".to_owned(),
                    legacy_slot: Some("TX01".to_owned()),
                    display_name: "DJI Mic Mini 2S (TX01)".to_owned(),
                },
                "2026-08-14T00:00:00Z",
            )
            .unwrap();
        ledger
            .begin_batch_run(
                "dji-migration-run",
                &dji_source,
                "2026-08-14T00:00:00Z",
                0,
                backup_core::batch::FrozenPreferences {
                    automatic_backup: true,
                    m4a_conversion: true,
                    automatic_trash: false,
                },
            )
            .unwrap();
        ledger
            .commit_verified_recording(&VerifiedRecording {
                id: "dji-migration-recording".to_owned(),
                source_id: dji_source,
                source_relative_path: "TX_MIC001/TX01_MIC001_20260814_010203_edit.wav".into(),
                source_size: digest.size,
                source_mtime_ns: 1,
                source_sha256: digest.sha256.clone(),
                artifact: VerifiedArtifact {
                    relative_path: old_relative.to_path_buf(),
                    format: OutputFormat::M4a,
                    byte_count: digest.size,
                    sha256: digest.sha256,
                    audio: Some(VerifiedAudioProperties {
                        codec: "aac".to_owned(),
                        sample_rate_hz: 48_000,
                        channel_count: 1,
                        valid_frames: 48_000,
                        duration_micros: 1_000_000,
                    }),
                },
                conversion_status: ConversionStatus::Complete,
                conversion_error_code: None,
                retirement_status: RetirementStatus::Present,
                retired_session_relative_path: None,
                verified_at: "2026-08-14T00:00:01Z".to_owned(),
                backup_run_id: "dji-migration-run".to_owned(),
                archive_root: None,
            })
            .unwrap();
    }

    run_matched_sources_with_adapters(
        &fixture.state,
        std::slice::from_ref(&zoom),
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
    )
    .unwrap();

    let expected =
        Path::new("DJI Mic Mini 2S/2026/08/14/260814-T01_MIC001_20260814_010203_edit.m4a");
    let ledger = Ledger::open(&fixture.ledger_path).unwrap();
    assert_eq!(
        ledger
            .verified_recording("dji-migration-recording")
            .unwrap()
            .unwrap()
            .artifact
            .relative_path,
        expected
    );
    assert!(!old_path.exists());
    assert_eq!(
        fs::read(fixture._destination.path().join(expected)).unwrap(),
        b"verified legacy m4a"
    );
}

#[test]
fn companion_only_rule_completes_a_source_barrier_without_starting_conversion() {
    let fixture = Fixture::new();
    let (source_root, source) = fixture.add_source(
        "NOTES",
        "Field Notes",
        "notes-",
        "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
    );
    let note_path = source_root.path().join("RECORD/FOLDER01/notes.TXT");
    fs::write(&note_path, b"field notes").unwrap();
    let mut edited = draft_from_rule(&source.rule);
    edited.backup_file_globs = vec!["RECORD/**/*.TXT".to_owned()];
    edited.session_directory_globs.clear();
    fixture
        .state
        .save_backup_rule_for_state(edited, "2026-08-10T00:01:00Z")
        .unwrap();

    let outcomes = run_matched_sources_with_adapters(
        &fixture.state,
        std::slice::from_ref(&source),
        &FakeAudioTools,
        &NoSourceCopyFaults,
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
    )
    .unwrap();

    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].deletion_ready);
    let ledger = Ledger::open(&fixture.ledger_path).unwrap();
    assert_eq!(
        ledger
            .batch_run_evidence(&outcomes[0].batch_run_id)
            .unwrap()
            .unwrap()
            .phase,
        BatchPhase::M4aCohortVerified
    );
    assert!(ledger.verified_recordings().unwrap().is_empty());
    let metadata = fs::metadata(&note_path).unwrap();
    let digest = hash_file(&note_path).unwrap();
    assert!(
        ledger
            .verified_additional_file_for_source(
                &source.authority.source.id,
                Path::new("RECORD/FOLDER01/notes.TXT"),
                metadata.len(),
                backup_core::filesystem::modified_nanos(&metadata).unwrap(),
                &digest.sha256,
            )
            .unwrap()
            .is_some()
    );
}

/// Runs the pipeline and returns the snapshots it published, checked for what every run promises.
fn observed_run(
    fixture: &Fixture,
    sources: &[MatchedSource],
    faults: &dyn SourceCopyFaults,
) -> (
    Vec<backup_mic_lib::orchestrator::SourceRunOutcome>,
    Vec<AppSnapshotDto>,
) {
    let mut snapshots = Vec::<AppSnapshotDto>::new();
    let started = Instant::now();
    let outcomes = run_matched_sources_observed(
        &fixture.state,
        sources,
        &FakeAudioTools,
        faults,
        &BackupTrash,
        &InstantClock,
        &CancellationToken::default(),
        &mut |snapshot| snapshots.push(snapshot.clone()),
    )
    .unwrap();
    let ticks = started.elapsed().as_millis() / 250;

    // The first snapshot and each recorder's last one are published whatever the clock says.
    let mut stage_changes = 1 + sources.len() as u128;
    for pair in snapshots.windows(2) {
        let [before, after] = pair else {
            unreachable!()
        };
        assert!(after.revision > before.revision);
        let (earlier, later) = (&before.overall_progress, &after.overall_progress);
        assert!(later.percent >= earlier.percent);
        assert!(later.copied_bytes >= earlier.copied_bytes);
        assert!(later.verified_files >= earlier.verified_files);
        stage_changes += u128::from(before.current_stage != after.current_stage);
    }
    assert!(snapshots.len() as u128 <= stage_changes + ticks);
    let running = &snapshots[..snapshots.len() - 1];
    assert!(running.iter().all(|snapshot| {
        snapshot.message_code == "backup_in_progress"
            && snapshot.overall_progress.percent < 100
            && (snapshot.current_stage.is_none()
                || snapshot
                    .current_item_ordinal
                    .is_some_and(|ordinal| ordinal <= snapshot.overall_progress.total_files))
            && (snapshot.current_stage.is_some() || snapshot.phase == BackupPhase::Scanning)
    }));
    let last = snapshots.last().unwrap();
    assert_eq!(last.current_stage, None);
    assert_eq!(last.current_item_ordinal, None);
    assert!(last.sources.iter().all(|source| !matches!(
        source.phase,
        BackupPhase::Scanning | BackupPhase::Copying | BackupPhase::Verifying
    )));
    (outcomes, snapshots)
}

fn stages(snapshots: &[AppSnapshotDto]) -> Vec<CurrentStage> {
    let mut stages = snapshots
        .iter()
        .filter_map(|snapshot| snapshot.current_stage)
        .collect::<Vec<_>>();
    stages.dedup();
    stages
}

#[test]
fn progress_covers_copies_companions_conversion_and_files_verified_again() {
    let fixture = Fixture::new();
    let (zoom_root, mut zoom) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    );
    let (_sony_root, sony) = fixture.add_source(
        "SONY",
        "Sony PCM",
        "sony-",
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
    );
    let companion = vec![7_u8; 8 * 1024 * 1024];
    fs::write(
        zoom_root.path().join("RECORD/FOLDER01/notes.TXT"),
        &companion,
    )
    .unwrap();
    let mut draft = draft_from_rule(&zoom.rule);
    draft.backup_file_globs.push("RECORD/**/*.TXT".to_owned());
    zoom.rule = fixture
        .state
        .save_backup_rule_for_state(draft, "2026-08-10T00:01:00Z")
        .unwrap();
    let sources = [zoom, sony];

    let (outcomes, snapshots) = observed_run(&fixture, &sources, &NoSourceCopyFaults);

    assert!(outcomes.iter().all(|outcome| outcome.error.is_none()));
    let seen = stages(&snapshots);
    for stage in [
        CurrentStage::Copy,
        CurrentStage::Sha256Verification,
        CurrentStage::Conversion,
        CurrentStage::ArtifactVerification,
    ] {
        assert!(seen.contains(&stage), "{stage:?} was never shown");
    }
    let last = &snapshots.last().unwrap().overall_progress;
    assert_eq!((last.verified_files, last.total_files), (3, 3));
    assert_eq!(last.copied_bytes, last.bytes_requiring_copy);
    assert!(last.copied_bytes > companion.len() as u64);

    // Nothing is new the second time, yet every byte is read and counted again.
    let (_, snapshots) = observed_run(&fixture, &sources, &NoSourceCopyFaults);

    assert!(stages(&snapshots).contains(&CurrentStage::Sha256Verification));
    assert!(!stages(&snapshots).contains(&CurrentStage::Conversion));
    let last = &snapshots.last().unwrap().overall_progress;
    assert_eq!((last.verified_files, last.copied_bytes), (3, 0));
    assert_eq!(last.percent, 99);
}

#[test]
fn a_failed_recorder_leaves_no_progress_behind_and_does_not_hold_back_the_run() {
    let fixture = Fixture::new();
    let (_first_root, first) = fixture.add_source(
        "ZOOM",
        "Zoom H1n",
        "zoom-",
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    );
    let (_second_root, second) = fixture.add_source(
        "SONY",
        "Sony PCM",
        "sony-",
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
    );
    let failed_id = first.authority.source.id.clone();

    let (outcomes, snapshots) = observed_run(
        &fixture,
        &[first, second],
        &FailSource {
            source_id: failed_id.clone(),
        },
    );

    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| outcome.error.is_some())
            .count(),
        1
    );
    let last = snapshots.last().unwrap();
    assert_eq!(last.overall_progress.percent, 99);
    let failed = last
        .sources
        .iter()
        .find(|source| source.source_id == failed_id.as_str())
        .unwrap();
    assert_eq!(failed.phase, BackupPhase::PartialFailure);
    assert_eq!(failed.progress.percent, 0);
}

#[test]
fn an_empty_recorder_does_not_make_the_run_look_finished() {
    let fixture = Fixture::new();
    let mut recorders = [
        fixture.add_source(
            "ZOOM",
            "Zoom H1n",
            "zoom-",
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        ),
        fixture.add_source(
            "SONY",
            "Sony PCM",
            "sony-",
            "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
        ),
    ];
    // Recorders are worked through in the order of their random ids.
    recorders.sort_by(|left, right| left.1.authority.source.id.cmp(&right.1.authority.source.id));
    let [(first_root, first), (_second_root, second)] = recorders;
    fs::remove_file(first_root.path().join("RECORD/FOLDER01/REC0001.WAV")).unwrap();

    let (outcomes, snapshots) = observed_run(&fixture, &[first, second], &NoSourceCopyFaults);

    assert!(outcomes.iter().all(|outcome| outcome.error.is_none()));
    assert_eq!(snapshots[0].phase, BackupPhase::Scanning);
    assert_eq!(snapshots[0].current_stage, None);
}

fn write_pcm_wav(path: &Path, sample: i16) {
    let samples = 48_000_u32;
    let data_bytes = samples * 2;
    let mut bytes = Vec::with_capacity((44 + data_bytes) as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&48_000_u32.to_le_bytes());
    bytes.extend_from_slice(&96_000_u32.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    for _ in 0..samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, bytes).unwrap();
}

fn draft_from_rule(rule: &BackupRule) -> BackupRuleDraft {
    BackupRuleDraft {
        id: Some(rule.id.clone()),
        name: rule.name.clone(),
        archive_directory_name: rule.archive_directory_name.clone(),
        enabled: rule.enabled,
        volume_name_glob: rule.volume_name_glob.clone(),
        required_path_globs: rule.required_path_globs.clone(),
        backup_file_globs: rule.backup_file_globs.clone(),
        session_directory_globs: rule.session_directory_globs.clone(),
        filename_prefix: rule.filename_prefix.clone(),
        filename_suffix: rule.filename_suffix.clone(),
        date_folder_layout: rule.date_folder_layout,
    }
}
