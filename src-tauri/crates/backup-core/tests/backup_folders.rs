use std::path::Path;

use backup_core::{
    additional_file::{AdditionalFileClass, VerifiedAdditionalFile},
    artifact::{ConversionStatus, OutputFormat, RetirementStatus, VerifiedArtifact},
    batch::FrozenPreferences,
    initial_setup::{DESTINATION_IDENTITY_SETTING, DESTINATION_SETTING},
    ledger::{DestinationRecord, Ledger, VerifiedRecording},
    source::{SourceId, SourceRecord},
};
use tempfile::tempdir;

const NOW: &str = "2026-08-11T00:00:00Z";

fn ledger(path: &Path) -> (Ledger, SourceId) {
    let mut ledger = Ledger::open(path.join("ledger.sqlite3")).unwrap();
    let source = SourceRecord {
        id: SourceId::new(),
        rule_id: ledger.dji_rule().unwrap().id,
        volume_uuid: "folder-device".to_owned(),
        legacy_slot: None,
        display_name: "Recorder".to_owned(),
    };
    ledger.upsert_source(&source, NOW).unwrap();
    ledger
        .begin_batch_run(
            "run",
            &source.id,
            NOW,
            0,
            FrozenPreferences {
                automatic_backup: true,
                m4a_conversion: false,
                automatic_trash: false,
            },
        )
        .unwrap();
    (ledger, source.id)
}

fn recording(id: &str, source_id: &SourceId) -> VerifiedRecording {
    let sha256 = "a".repeat(64);
    VerifiedRecording {
        id: id.to_owned(),
        source_id: source_id.clone(),
        source_relative_path: format!("{id}.wav").into(),
        source_size: 10,
        source_mtime_ns: 1,
        source_sha256: sha256.clone(),
        artifact: VerifiedArtifact {
            relative_path: format!("archive/{id}.wav").into(),
            format: OutputFormat::Wav,
            byte_count: 10,
            sha256,
            audio: None,
        },
        conversion_status: ConversionStatus::NotRequired,
        conversion_error_code: None,
        retirement_status: RetirementStatus::Present,
        retired_session_relative_path: None,
        verified_at: NOW.to_owned(),
        backup_run_id: "run".to_owned(),
        archive_root: None,
    }
}

fn companion(id: &str, source_id: &SourceId) -> VerifiedAdditionalFile {
    let sha256 = "b".repeat(64);
    VerifiedAdditionalFile {
        id: id.to_owned(),
        source_id: source_id.clone(),
        source_relative_path: format!("{id}.txt").into(),
        source_size: 5,
        source_mtime_ns: 1,
        source_sha256: sha256.clone(),
        artifact_relative_path: format!("extras/{id}.txt").into(),
        artifact_size: 5,
        artifact_sha256: sha256,
        classification: AdditionalFileClass::Other,
        backup_run_id: "run".to_owned(),
        archive_root: None,
    }
}

fn change(ledger: &mut Ledger, from: &str, to: &str, found: &[&str]) {
    let path_json = format!("\"{to}\"");
    ledger
        .change_destination(
            DestinationRecord {
                path_json: &path_json,
                identity_json: Some("{}"),
                require_settings_review: false,
                updated_at: NOW,
            },
            Path::new(from),
            Path::new(to),
            &found.iter().map(ToString::to_string).collect::<Vec<_>>(),
        )
        .unwrap();
}

fn folder_of(ledger: &Ledger, id: &str) -> Option<String> {
    let root = match ledger.verified_recording(id).unwrap() {
        Some(row) => row.archive_root,
        None => {
            ledger
                .verified_additional_file(id)
                .unwrap()
                .unwrap()
                .archive_root
        }
    };
    root.map(|root| root.to_str().unwrap().to_owned())
}

#[test]
fn every_file_keeps_its_folder_when_the_backup_folder_changes_back_and_forth() {
    let state = tempdir().unwrap();
    let (mut ledger, source_id) = ledger(state.path());
    for id in ["kept", "copied"] {
        ledger
            .commit_verified_recording(&recording(id, &source_id))
            .unwrap();
    }
    ledger
        .commit_verified_additional_file(&companion("notes", &source_id))
        .unwrap();
    assert_eq!(ledger.current_folder_totals().unwrap(), (2, 20));

    change(&mut ledger, "/a", "/b", &["copied"]);
    assert_eq!(folder_of(&ledger, "kept").as_deref(), Some("/a"));
    assert_eq!(folder_of(&ledger, "copied"), None);
    assert_eq!(folder_of(&ledger, "notes").as_deref(), Some("/a"));
    assert_eq!(ledger.current_folder_totals().unwrap(), (1, 10));
    assert_eq!(
        ledger.setting(DESTINATION_SETTING).unwrap().as_deref(),
        Some("\"/b\"")
    );
    assert_eq!(
        ledger
            .setting(DESTINATION_IDENTITY_SETTING)
            .unwrap()
            .as_deref(),
        Some("{}")
    );

    ledger
        .commit_verified_recording(&recording("new", &source_id))
        .unwrap();
    change(&mut ledger, "/b", "/a", &[]);
    assert_eq!(folder_of(&ledger, "kept"), None);
    assert_eq!(folder_of(&ledger, "notes"), None);
    assert_eq!(folder_of(&ledger, "copied").as_deref(), Some("/b"));
    assert_eq!(folder_of(&ledger, "new").as_deref(), Some("/b"));

    change(&mut ledger, "/a", "/b", &[]);
    assert_eq!(folder_of(&ledger, "kept").as_deref(), Some("/a"));
    assert_eq!(folder_of(&ledger, "copied"), None);
    assert_eq!(folder_of(&ledger, "new"), None);
}

#[test]
fn a_fresh_companion_copy_replaces_the_row_and_its_folder() {
    let state = tempdir().unwrap();
    let (mut ledger, source_id) = ledger(state.path());
    let mut original = companion("notes", &source_id);
    original.archive_root = Some("/a".into());
    ledger.commit_verified_additional_file(&original).unwrap();
    assert!(
        ledger
            .relative_path_is_taken(&original.artifact_relative_path, None)
            .unwrap()
    );
    assert!(
        !ledger
            .relative_path_is_taken(&original.artifact_relative_path, Some("notes"))
            .unwrap()
    );

    let fresh = VerifiedAdditionalFile {
        id: "unused".to_owned(),
        artifact_relative_path: "extras/notes-copy.txt".into(),
        archive_root: None,
        ..original
    };
    let id = ledger
        .replace_verified_additional_file_from_fresh_copy(&fresh)
        .unwrap();

    assert_eq!(id, "notes");
    let stored = ledger.verified_additional_file("notes").unwrap().unwrap();
    assert_eq!(stored.artifact_relative_path, fresh.artifact_relative_path);
    assert_eq!(stored.archive_root, None);
}
