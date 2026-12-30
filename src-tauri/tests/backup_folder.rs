//! What a backup does when the backup folder changes, moves away or loses files.

use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use backup_core::{
    artifact::{AudioDescription, OutputFormat},
    backup::{CancellationToken, CopyFaultPoint},
    clock::Clock,
    deletion::{DeletionOutcome, TrashAdapter},
    error::CoreError,
    ledger::{Ledger, VerifiedRecording},
    preferences::PreferenceFlag,
    rule::{BackupRuleDraft, compile_rule},
    rule_scanner::scan_rule_once,
    source::{MountedSourceAuthority, SourceId, SourceRecord},
};
use backup_mic_lib::{
    app_state::AppState,
    orchestrator::{
        NoSourceCopyFaults, SourceCopyFaults, SourceRunOutcome, confirm_rule_trash_with_adapter,
        prepare_rule_trash, run_matched_sources_with_adapters,
    },
    platform::{device_registry::MountedVolume, macos::audio::AudioTools},
    rule_runtime::MatchedSource,
};
use tempfile::{TempDir, tempdir};
use time::{OffsetDateTime, UtcOffset};

struct InstantClock;

impl Clock for InstantClock {
    fn sleep(&self, _duration: Duration) {}
}

struct RemovingTrash;

impl TrashAdapter for RemovingTrash {
    fn move_to_trash(&self, absolute_path: &Path) -> Result<(), CoreError> {
        if absolute_path.is_dir() {
            fs::remove_dir_all(absolute_path)
        } else {
            fs::remove_file(absolute_path)
        }
        .map_err(CoreError::CopyFailed)
    }
}

struct FakeAudioTools;

impl AudioTools for FakeAudioTools {
    fn inspect(&self, path: &Path) -> Result<AudioDescription, CoreError> {
        let is_wav = path.extension().is_some_and(|extension| extension == "wav");
        Ok(AudioDescription {
            container: if is_wav { "WAVE" } else { "m4af" }.to_owned(),
            codec: if is_wav { "lpcm" } else { "aac" }.to_owned(),
            sample_rate_hz: 48_000,
            channels: 1,
            audio_bytes: if is_wav { 96_000 } else { 4 },
            packets: if is_wav { 48_000 } else { 47 },
            frames_per_packet: if is_wav { 1 } else { 1_024 },
            valid_frames: 48_000,
            total_frames: if is_wav { 48_000 } else { 50_176 },
            priming_frames: if is_wav { 0 } else { 2_112 },
            remainder_frames: if is_wav { 0 } else { 64 },
            duration_micros: 1_000_000,
        })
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

/// One recorder with one recording and its note, and a folder to back it up to.
struct Fixture {
    root: TempDir,
    state: AppState,
    source: MatchedSource,
}

impl Fixture {
    fn new() -> Self {
        let root = tempdir().unwrap();
        let recorder = root.path().join("recorder");
        for folder in ["first", "second"] {
            fs::create_dir(root.path().join(folder)).unwrap();
        }
        let root_path = fs::canonicalize(root.path()).unwrap();
        fs::create_dir_all(recorder.join("RECORD/FOLDER01")).unwrap();
        write_pcm_wav(&recorder.join("RECORD/FOLDER01/REC0001.wav"), 17);
        fs::write(recorder.join("RECORD/FOLDER01/REC0001.txt"), b"a note").unwrap();
        let ledger = Ledger::open(root.path().join("ledger.sqlite3")).unwrap();
        let state = AppState::new_with_failure_root(
            ledger,
            root_path.join("first"),
            true,
            false,
            root.path().join("failure-logs"),
        )
        .unwrap();
        let rule = state
            .save_backup_rule_for_state(
                BackupRuleDraft {
                    id: None,
                    name: "ZOOM".to_owned(),
                    archive_directory_name: "Zoom H1n".to_owned(),
                    enabled: true,
                    volume_name_glob: "ZOOM*".to_owned(),
                    required_path_globs: vec!["RECORD/**".to_owned()],
                    backup_file_globs: vec![
                        "RECORD/**/*.wav".to_owned(),
                        "RECORD/**/*.txt".to_owned(),
                    ],
                    session_directory_globs: vec!["RECORD/FOLDER*".to_owned()],
                    filename_prefix: "zoom-".to_owned(),
                    filename_suffix: String::new(),
                    date_folder_layout: Default::default(),
                },
                "2026-08-10T00:00:00Z",
            )
            .unwrap();
        let volume_uuid = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_owned();
        let source = SourceRecord {
            id: SourceId::new(),
            rule_id: rule.id.clone(),
            volume_uuid: volume_uuid.clone(),
            legacy_slot: None,
            display_name: "ZOOM_REC".to_owned(),
        };
        state
            .upsert_source_for_state(&source, "2026-08-10T00:00:00Z")
            .unwrap();
        let mounted = MountedVolume {
            descriptor: backup_core::device::VolumeDescriptor {
                volume_uuid,
                mount_root: recorder.clone(),
                protocol: "USB".to_owned(),
                is_internal: false,
                is_removable: true,
                is_writable: true,
                media_name: "Generic Recorder".to_owned(),
                nominal_capacity: 32_000_000_000,
                mount_generation: 1,
            },
            display_name: "ZOOM_REC".to_owned(),
        };
        let initial_fingerprint = scan_rule_once(
            &recorder,
            &compile_rule(rule.clone()).unwrap(),
            UtcOffset::UTC,
        )
        .unwrap()
        .fingerprint;
        let source = MatchedSource {
            authority: MountedSourceAuthority {
                source,
                descriptor: mounted.descriptor.clone(),
            },
            rule,
            mounted,
            initial_fingerprint,
        };
        state.install_matched_source_for_state(source.clone());
        Self {
            root,
            state,
            source,
        }
    }

    fn keep_wav(self) -> Self {
        self.convert_to_m4a(false);
        self
    }

    fn convert_to_m4a(&self, enabled: bool) {
        let preferences = self
            .state
            .persist_flag(
                PreferenceFlag::M4aConversion,
                enabled,
                "2026-08-10T00:00:00Z",
            )
            .unwrap();
        self.state.apply_persisted_preferences(preferences);
    }

    /// Canonical, as a folder from the folder panel is.
    fn folder(&self, name: &str) -> PathBuf {
        fs::canonicalize(self.root.path()).unwrap().join(name)
    }

    fn run(&self) -> Result<SourceRunOutcome, CoreError> {
        self.run_with(&NoSourceCopyFaults)
    }

    fn run_with(&self, faults: &dyn SourceCopyFaults) -> Result<SourceRunOutcome, CoreError> {
        run_matched_sources_with_adapters(
            &self.state,
            std::slice::from_ref(&self.source),
            &FakeAudioTools,
            faults,
            &RemovingTrash,
            &InstantClock,
            &CancellationToken::default(),
        )
        .map(|mut outcomes| outcomes.remove(0))
    }

    fn back_up(&self) -> SourceRunOutcome {
        let outcome = self.run().unwrap();
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        outcome
    }

    fn trash_originals(&self) -> Result<DeletionOutcome, CoreError> {
        let now = OffsetDateTime::from_unix_timestamp(1_786_320_000).unwrap();
        let source_id = &self.source.authority.source.id;
        let proposal = prepare_rule_trash(&self.state, source_id, now)?;
        confirm_rule_trash_with_adapter(
            &self.state,
            source_id,
            &proposal.proposal_id,
            now + time::Duration::seconds(1),
            &RemovingTrash,
            &mut || {},
        )
        .map(|report| report.outcome)
    }

    fn switch_to(&self, name: &str) {
        if !self.state.pick_destination(self.folder(name)).unwrap() {
            assert!(self.state.confirm_folder_change(false).unwrap());
        }
        assert_eq!(self.state.destination(), self.folder(name));
    }

    /// Refusing to be read is how a folder is away without a disk to unplug. `0o700` ends it.
    fn set_mode(&self, name: &str, mode: u32) {
        fs::set_permissions(self.folder(name), fs::Permissions::from_mode(mode)).unwrap();
    }

    fn recordings(&self) -> Vec<VerifiedRecording> {
        Ledger::open(self.root.path().join("ledger.sqlite3"))
            .unwrap()
            .verified_recordings()
            .unwrap()
    }

    fn original_is_there(&self) -> bool {
        self.root
            .path()
            .join("recorder/RECORD/FOLDER01/REC0001.wav")
            .exists()
    }

    /// The backed-up files in a folder, relative to it and without the log.
    fn files_in(&self, name: &str) -> Vec<String> {
        let folder = self.folder(name);
        let mut files = Vec::new();
        let mut directories = vec![folder.clone()];
        while let Some(directory) = directories.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let relative = path.strip_prefix(&folder).unwrap();
                if relative.starts_with("logs") {
                    continue;
                }
                if path.is_dir() {
                    directories.push(path);
                } else {
                    files.push(relative.to_string_lossy().into_owned());
                }
            }
        }
        files.sort();
        files
    }
}

#[test]
fn a_folder_that_already_has_every_backup_is_used_without_a_question() {
    let fixture = Fixture::new();
    fixture.back_up();
    let files = fixture.files_in("first");
    assert_eq!(files.len(), 2);
    copy_tree(&fixture.folder("first"), &fixture.folder("second"));
    fs::remove_dir_all(fixture.folder("first")).unwrap();

    assert!(
        fixture
            .state
            .pick_destination(fixture.folder("second"))
            .unwrap()
    );

    assert_eq!(fixture.state.snapshot().folder_change, None);
    assert!(fixture.recordings()[0].archive_root.is_none());
    let outcome = fixture.back_up();
    assert!(outcome.deletion_ready);
    assert_eq!(fixture.files_in("second"), files);
    assert!(!fixture.folder("first").exists());
    assert_eq!(fixture.trash_originals().unwrap(), DeletionOutcome::Deleted);
}

#[test]
fn a_folder_without_the_backups_is_used_only_after_an_answer() {
    let fixture = Fixture::new();
    fixture.back_up();
    let bytes = fixture.recordings()[0].artifact.byte_count;

    assert!(
        !fixture
            .state
            .pick_destination(fixture.folder("second"))
            .unwrap()
    );
    let question = fixture.state.snapshot().folder_change.unwrap();
    assert_eq!(
        (
            question.recording_count,
            question.recording_bytes,
            question.missing_count
        ),
        (1, bytes, 1)
    );
    assert_eq!(fixture.state.destination(), fixture.folder("first"));

    // Not copied over yet, so checking again asks again.
    assert!(!fixture.state.confirm_folder_change(true).unwrap());
    assert!(fixture.state.snapshot().folder_change.is_some());

    fixture.state.cancel_folder_change();
    assert_eq!(fixture.state.snapshot().folder_change, None);
    assert!(matches!(
        fixture.state.confirm_folder_change(false),
        Err(CoreError::InvalidRequest)
    ));
    assert_eq!(fixture.state.destination(), fixture.folder("first"));

    fixture
        .state
        .pick_destination(fixture.folder("second"))
        .unwrap();
    copy_tree(&fixture.folder("first"), &fixture.folder("second"));
    assert!(fixture.state.confirm_folder_change(true).unwrap());
    assert_eq!(fixture.state.snapshot().folder_change, None);
    assert_eq!(fixture.state.destination(), fixture.folder("second"));
}

#[test]
fn the_folder_does_not_change_while_a_backup_runs() {
    let fixture = Fixture::new();
    fixture.back_up();
    fixture
        .state
        .pick_destination(fixture.folder("second"))
        .unwrap();

    let running = fixture.state.begin_operation().unwrap();
    assert!(matches!(
        fixture.state.confirm_folder_change(false),
        Err(CoreError::Busy)
    ));
    assert_eq!(fixture.state.destination(), fixture.folder("first"));
    drop(running);
    assert!(fixture.state.confirm_folder_change(false).unwrap());
}

#[test]
fn a_recording_backed_up_in_an_earlier_folder_is_verified_there_and_not_copied_again() {
    let fixture = Fixture::new();
    fixture.back_up();
    let files = fixture.files_in("first");
    fixture.switch_to("second");

    let outcome = fixture.back_up();

    assert!(outcome.deletion_ready);
    assert_eq!(fixture.files_in("first"), files);
    assert!(fixture.files_in("second").is_empty());
    assert_eq!(
        fixture.recordings()[0].archive_root,
        Some(fixture.folder("first"))
    );
    assert_eq!(fixture.trash_originals().unwrap(), DeletionOutcome::Deleted);
    assert!(!fixture.original_is_there());
}

#[test]
fn a_damaged_backup_in_an_earlier_folder_keeps_the_original() {
    let fixture = Fixture::new();
    fixture.back_up();
    fixture.switch_to("second");
    fixture.back_up();
    let backup = fixture
        .folder("first")
        .join(&fixture.recordings()[0].artifact.relative_path);
    fs::write(backup, b"m4a?").unwrap();

    assert!(!matches!(
        fixture.trash_originals(),
        Ok(DeletionOutcome::Deleted)
    ));
    assert!(fixture.original_is_there());
}

#[test]
fn an_earlier_folder_that_is_away_still_counts_but_keeps_the_original() {
    let fixture = Fixture::new();
    fixture.back_up();
    fixture.switch_to("second");
    fixture.back_up();
    fixture.set_mode("first", 0o000);

    // The evidence of the last run names a folder that cannot be read now.
    assert!(fixture.trash_originals().is_err());

    let outcome = fixture.back_up();
    assert!(!outcome.deletion_ready);
    assert!(fixture.files_in("second").is_empty());
    assert!(fixture.trash_originals().is_err());
    assert!(fixture.original_is_there());

    fixture.set_mode("first", 0o700);
    assert!(fixture.back_up().deletion_ready);
    assert_eq!(fixture.trash_originals().unwrap(), DeletionOutcome::Deleted);
}

#[test]
fn a_backup_deleted_from_an_earlier_folder_is_made_again_in_the_current_one() {
    let fixture = Fixture::new();
    fixture.back_up();
    let files = fixture.files_in("first");
    fixture.switch_to("second");
    for file in &files {
        fs::remove_file(fixture.folder("first").join(file)).unwrap();
    }

    let outcome = fixture.back_up();

    assert!(outcome.deletion_ready);
    assert!(fixture.files_in("first").is_empty());
    assert_eq!(fixture.files_in("second").len(), 2);
    let recordings = fixture.recordings();
    assert_eq!(recordings.len(), 1);
    assert_eq!(recordings[0].archive_root, None);
    assert_eq!(fixture.trash_originals().unwrap(), DeletionOutcome::Deleted);
}

#[test]
fn a_deleted_backup_folder_is_made_up_for_in_the_folder_that_took_its_place() {
    for deleted_before_the_change in [true, false] {
        let fixture = Fixture::new();
        fixture.back_up();
        let files = fixture.files_in("first");
        if deleted_before_the_change {
            fs::remove_dir_all(fixture.folder("first")).unwrap();
        }
        fixture.switch_to("second");
        if !deleted_before_the_change {
            fs::remove_dir_all(fixture.folder("first")).unwrap();
        }

        let outcome = fixture.back_up();

        assert_eq!(fixture.files_in("second"), files);
        assert!(!fixture.folder("first").exists());
        assert!(outcome.deletion_ready);
        assert_eq!(fixture.recordings()[0].archive_root, None);
        assert_eq!(fixture.trash_originals().unwrap(), DeletionOutcome::Deleted);
    }
}

#[test]
fn a_file_deleted_from_the_backup_is_copied_again_and_costs_nothing_else() {
    for fixture in [Fixture::new(), Fixture::new().keep_wav()] {
        fixture.back_up();
        let files = fixture.files_in("first");
        assert_eq!(files.len(), 2);
        write_pcm_wav(
            &fixture
                .root
                .path()
                .join("recorder/RECORD/FOLDER01/REC0002.wav"),
            23,
        );
        for file in &files {
            fs::remove_file(fixture.folder("first").join(file)).unwrap();
            fixture.back_up();

            let after = fixture.files_in("first");
            assert!(after.contains(file), "{file} is missing from {after:?}");
            assert_eq!(after.len(), 3);
            assert_eq!(fixture.recordings().len(), 2);
        }
    }
}

#[test]
fn a_backup_that_differs_from_its_record_is_never_overwritten() {
    let fixture = Fixture::new().keep_wav();
    fixture.back_up();
    let backup = fixture
        .folder("first")
        .join(&fixture.recordings()[0].artifact.relative_path);
    fs::write(&backup, b"edited by hand").unwrap();

    assert!(!matches!(
        fixture.run(),
        Ok(SourceRunOutcome { error: None, .. })
    ));

    assert_eq!(fs::read(&backup).unwrap(), b"edited by hand");
}

#[test]
fn a_new_recording_never_gets_a_name_that_a_backup_in_an_earlier_folder_has() {
    let fixture = Fixture::new();
    fixture.back_up();
    fixture.switch_to("second");
    let recorder = fixture.root.path().join("recorder/RECORD");
    let first = recorder.join("FOLDER01/REC0001.wav");
    let modified = fs::metadata(&first).unwrap().modified().unwrap();
    // The same name and date in another session would be filed under the same path.
    fs::create_dir(recorder.join("FOLDER02")).unwrap();
    let second = recorder.join("FOLDER02/REC0001.wav");
    write_pcm_wav(&second, 23);
    fs::File::options()
        .write(true)
        .open(&second)
        .unwrap()
        .set_modified(modified)
        .unwrap();

    fixture.back_up();

    let recordings = fixture.recordings();
    assert_eq!(recordings.len(), 2);
    assert_ne!(
        recordings[0].artifact.relative_path,
        recordings[1].artifact.relative_path
    );
    assert_eq!(fixture.files_in("second").len(), 1);
}

#[test]
fn a_session_split_over_two_folders_survives_switching_back_and_forth() {
    let fixture = Fixture::new();
    fixture.back_up();
    fixture.switch_to("second");
    write_pcm_wav(
        &fixture
            .root
            .path()
            .join("recorder/RECORD/FOLDER01/REC0002.wav"),
        23,
    );
    fixture.back_up();
    assert_eq!(fixture.files_in("second").len(), 1);

    // Only the recording that is in the second folder is missing from the first one.
    assert!(
        !fixture
            .state
            .pick_destination(fixture.folder("first"))
            .unwrap()
    );
    let question = fixture.state.snapshot().folder_change.unwrap();
    assert_eq!((question.recording_count, question.missing_count), (1, 1));
    assert!(fixture.state.confirm_folder_change(false).unwrap());

    let mut roots = fixture
        .recordings()
        .into_iter()
        .map(|recording| recording.archive_root)
        .collect::<Vec<_>>();
    roots.sort();
    assert_eq!(roots, [None, Some(fixture.folder("second"))]);
    let (first, second) = (fixture.files_in("first"), fixture.files_in("second"));

    assert!(fixture.back_up().deletion_ready);

    assert_eq!(fixture.files_in("first"), first);
    assert_eq!(fixture.files_in("second"), second);

    // One half of the session cannot be verified, so none of it goes to the Trash.
    fixture.set_mode("second", 0o000);
    assert!(fixture.trash_originals().is_err());
    assert!(!fixture.back_up().deletion_ready);
    assert!(fixture.original_is_there());
    fixture.set_mode("second", 0o700);
    assert!(fixture.back_up().deletion_ready);
    assert_eq!(fixture.trash_originals().unwrap(), DeletionOutcome::Deleted);
}

#[test]
fn a_run_without_its_folder_says_so_and_creates_nothing() {
    let fixture = Fixture::new();
    fixture.back_up();
    fs::rename(fixture.folder("first"), fixture.folder("moved")).unwrap();

    assert!(matches!(
        fixture.run(),
        Err(CoreError::DestinationFolderMissing)
    ));

    assert!(!fixture.folder("first").exists());
    assert!(fixture.original_is_there());
}

/// Takes the backup folder away while a recording is being copied, as a pulled disk does.
struct FolderLeavesDuringCopy {
    from: PathBuf,
    to: PathBuf,
}

impl SourceCopyFaults for FolderLeavesDuringCopy {
    fn check(&self, _source_id: &SourceId, point: CopyFaultPoint) -> Result<(), CoreError> {
        if point == CopyFaultPoint::SourceOpen && self.from.exists() {
            fs::rename(&self.from, &self.to).unwrap();
        }
        Ok(())
    }
}

#[test]
fn a_folder_that_leaves_during_a_copy_is_the_reason_the_run_gives() {
    let fixture = Fixture::new();

    let result = fixture.run_with(&FolderLeavesDuringCopy {
        from: fixture.folder("first"),
        to: fixture.folder("away"),
    });

    assert!(matches!(result, Err(CoreError::DestinationFolderMissing)));
    assert!(!fixture.folder("first").exists());
    assert!(fixture.original_is_there());

    fs::rename(fixture.folder("away"), fixture.folder("first")).unwrap();
    assert!(fixture.back_up().deletion_ready);
    assert_eq!(fixture.files_in("first").len(), 2);
}

#[test]
fn a_wav_in_an_earlier_folder_that_cannot_be_written_waits_and_holds_up_nothing() {
    let fixture = Fixture::new().keep_wav();
    fixture.back_up();
    let wav = fixture.recordings()[0].artifact.relative_path.clone();
    fixture.switch_to("second");
    write_pcm_wav(
        &fixture
            .root
            .path()
            .join("recorder/RECORD/FOLDER01/REC0002.wav"),
        23,
    );
    fixture.convert_to_m4a(true);
    let day = Path::new("first").join(wav.parent().unwrap());
    fixture.set_mode(day.to_str().unwrap(), 0o500);

    for _ in 0..2 {
        let outcome = fixture.back_up();
        assert!(!outcome.deletion_ready);
        let [converted] = &fixture.files_in("second")[..] else {
            panic!("only the new recording belongs in the current folder");
        };
        assert!(converted.ends_with("REC0002.m4a"));
        assert!(fixture.folder("first").join(&wav).exists());
    }

    fixture.set_mode(day.to_str().unwrap(), 0o700);
    assert!(fixture.back_up().deletion_ready);
    assert!(fixture.recordings().iter().all(|recording| {
        recording
            .artifact
            .relative_path
            .extension()
            .is_some_and(|extension| extension == "m4a")
    }));
}

/// Makes an earlier folder refuse to be read while its copies are read again, as a pulled disk does.
struct FolderIsAwayDuringRun(PathBuf);

impl SourceCopyFaults for FolderIsAwayDuringRun {
    fn check(&self, _source_id: &SourceId, point: CopyFaultPoint) -> Result<(), CoreError> {
        if point == CopyFaultPoint::SourceOpen {
            fs::set_permissions(&self.0, fs::Permissions::from_mode(0o000)).unwrap();
        }
        Ok(())
    }
}

#[test]
fn an_earlier_folder_that_leaves_during_a_run_costs_only_its_own_recordings() {
    for note_is_read_first in [true, false] {
        let fixture = Fixture::new().keep_wav();
        let recorder = fixture.root.path().join("recorder/RECORD/FOLDER01");
        if !note_is_read_first {
            fs::remove_file(recorder.join("REC0001.txt")).unwrap();
        }
        fixture.back_up();
        fixture.switch_to("second");
        let before = fixture.recordings();
        write_pcm_wav(&recorder.join("REC0002.wav"), 23);

        let outcome = fixture
            .run_with(&FolderIsAwayDuringRun(fixture.folder("first")))
            .unwrap();

        assert_eq!(outcome.error, None);
        assert!(!outcome.deletion_ready);
        assert_eq!(outcome.verified_files, 1);
        assert_eq!(fixture.files_in("second").len(), 1);
        assert!(fixture.recordings().contains(&before[0]));

        fixture.set_mode("first", 0o700);
        fixture.back_up();
        assert_eq!(fixture.files_in("second").len(), 1);
    }
}

#[test]
fn an_earlier_folder_that_leaves_after_one_of_its_wavs_was_read_does_not_end_the_run() {
    struct LeavesAtTheSecondRecording(FolderIsAwayDuringRun, AtomicUsize);

    impl SourceCopyFaults for LeavesAtTheSecondRecording {
        fn check(&self, source_id: &SourceId, point: CopyFaultPoint) -> Result<(), CoreError> {
            let is_open = point == CopyFaultPoint::SourceOpen;
            if is_open && self.1.fetch_add(1, Ordering::Relaxed) == 1 {
                self.0.check(source_id, point)?;
            }
            Ok(())
        }
    }

    let fixture = Fixture::new().keep_wav();
    let recorder = fixture.root.path().join("recorder/RECORD/FOLDER01");
    fs::remove_file(recorder.join("REC0001.txt")).unwrap();
    write_pcm_wav(&recorder.join("REC0002.wav"), 23);
    fixture.back_up();
    fixture.switch_to("second");
    fixture.convert_to_m4a(true);

    let outcome = fixture
        .run_with(&LeavesAtTheSecondRecording(
            FolderIsAwayDuringRun(fixture.folder("first")),
            AtomicUsize::new(0),
        ))
        .unwrap();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.verified_files, 1);
    assert!(!outcome.deletion_ready);
    let ledger = Ledger::open(fixture.root.path().join("ledger.sqlite3")).unwrap();
    assert!(ledger.unfinished_backup_runs().unwrap().is_empty());
    assert!(fixture.files_in("second").is_empty());

    fixture.set_mode("first", 0o700);
    assert!(fixture.back_up().deletion_ready);
    let recordings = fixture.recordings();
    assert_eq!(recordings.len(), 2);
    assert!(
        recordings
            .iter()
            .all(|recording| recording.artifact.format == OutputFormat::M4a)
    );
}

#[test]
fn a_cancelled_run_stops_even_when_an_earlier_folder_left() {
    struct CancelledWithoutTheFolder(FolderIsAwayDuringRun);

    impl SourceCopyFaults for CancelledWithoutTheFolder {
        fn check(&self, source_id: &SourceId, point: CopyFaultPoint) -> Result<(), CoreError> {
            self.0.check(source_id, point)?;
            Err(CoreError::Cancelled)
        }
    }

    let fixture = Fixture::new();
    fixture.back_up();
    fixture.switch_to("second");
    let result = fixture.run_with(&CancelledWithoutTheFolder(FolderIsAwayDuringRun(
        fixture.folder("first"),
    )));
    fixture.set_mode("first", 0o700);

    assert!(matches!(result, Err(CoreError::Cancelled)));
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn write_pcm_wav(path: &Path, sample: i16) {
    let data_bytes = 96_000_u32;
    let mut bytes = Vec::with_capacity(44 + 96_000);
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
    for _ in 0..48_000 {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, bytes).unwrap();
}
