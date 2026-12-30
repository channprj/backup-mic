//! Choosing and changing the backup folder, and completing first-run setup.

use std::fs;
use std::path::{Path, PathBuf};

use backup_core::deletion::ProposalInvalidation;
use backup_core::error::CoreError;
use backup_core::ledger::{ArchivedFile, DestinationRecord};
use backup_core::state::DeletionPhase;
use tauri::AppHandle;

use crate::clock;
use crate::commands::destination_path_is_allowed;
use crate::dto::{AppSnapshotDto, FolderChangeDto, SetupStateDto, destination_display_for};
use crate::platform::macos::folder::FolderIdentity;

use super::storage::{check_folder, encode_identity, encode_path};
use super::{AppState, publish_locked};

/// Which backed-up files a folder has, by place and size. Their contents are read again before
/// anything relies on them.
#[derive(Debug, Default, PartialEq, Eq)]
struct FolderContents {
    found_ids: Vec<String>,
    recording_count: u64,
    recording_bytes: u64,
    missing_count: u64,
}

impl AppState {
    /// Makes `picked` the backup folder when it has every recording of the current one. Otherwise
    /// asks first, by putting the change in the snapshot. Returns whether the folder changed.
    pub fn pick_destination(&self, picked: PathBuf) -> Result<bool, CoreError> {
        let current = self.destination();
        let contents = self.contents_of(&picked)?;
        let stays = picked == fs::canonicalize(&current).unwrap_or(current)
            && self.check_destination().is_ok();
        if contents.missing_count == 0 || stays {
            self.change_destination(picked, &contents.found_ids)?;
            return Ok(true);
        }
        self.ask_about_folder(picked, &contents);
        Ok(false)
    }

    /// Changes to the folder the user was asked about: always, or only when nothing is missing
    /// from it any more. Returns whether the folder changed.
    pub fn confirm_folder_change(&self, only_if_complete: bool) -> Result<bool, CoreError> {
        let _guard = self.hold_operation()?;
        let picked = self
            .runtime
            .lock()
            .picked_folder
            .clone()
            .ok_or(CoreError::InvalidRequest)?;
        check_folder(&picked, None)?;
        if !destination_path_is_allowed(&picked)
            || !self.destination_is_separate_from_mounted_sources(&picked)
        {
            return Err(CoreError::InvalidRequest);
        }
        let contents = self.contents_of(&picked)?;
        if only_if_complete && contents.missing_count > 0 {
            self.ask_about_folder(picked, &contents);
            return Ok(false);
        }
        self.change_destination(picked, &contents.found_ids)?;
        Ok(true)
    }

    pub fn cancel_folder_change(&self) {
        let mut runtime = self.runtime.lock();
        runtime.picked_folder = None;
        runtime.snapshot.folder_change = None;
    }

    fn contents_of(&self, folder: &Path) -> Result<FolderContents, CoreError> {
        let files = self.ledger.lock().archived_files()?;
        Ok(folder_contents(&files, folder))
    }

    fn ask_about_folder(&self, picked: PathBuf, contents: &FolderContents) {
        let mut runtime = self.runtime.lock();
        runtime.snapshot.folder_change = Some(FolderChangeDto {
            destination_display: display_of(&picked).unwrap_or_default(),
            recording_count: contents.recording_count,
            recording_bytes: contents.recording_bytes,
            missing_count: contents.missing_count,
        });
        runtime.picked_folder = Some(picked);
    }

    fn change_destination(&self, picked: PathBuf, found_ids: &[String]) -> Result<(), CoreError> {
        let (current, setup_state) = {
            let runtime = self.runtime.lock();
            (runtime.destination.clone(), runtime.snapshot.setup_state)
        };
        let identity = FolderIdentity::of(&picked);
        self.ledger.lock().change_destination(
            DestinationRecord {
                path_json: &encode_path(&picked)?,
                identity_json: encode_identity(&identity).as_deref(),
                require_settings_review: setup_state == SetupStateDto::NeedsDestination,
                updated_at: &clock::now_string(),
            },
            &current,
            &picked,
            found_ids,
        )?;
        self.adopt_destination(picked, identity);
        self.cancel_folder_change();
        self.look_at_storage();
        // The caller starts the backup that a folder which became usable would otherwise start.
        self.take_storage_recovery();
        Ok(())
    }

    /// Switches the running app to a folder the ledger already has.
    pub(super) fn adopt_destination(&self, destination: PathBuf, identity: FolderIdentity) {
        self.proposals
            .lock()
            .invalidate(ProposalInvalidation::DestinationChanged);
        let mut runtime = self.runtime.lock();
        runtime.snapshot.destination_display = display_of(&destination);
        runtime.destination = destination;
        runtime.destination_identity = Some(identity);
        runtime.destination_configured = true;
        runtime.snapshot.current_log_available = true;
        runtime.destination_generation = runtime.destination_generation.saturating_add(1);
        runtime.rule_deletions.clear();
        runtime.rule_scan_generations.clear();
        runtime.awaiting_rule_deletion = None;
        for source in &mut runtime.snapshot.sources {
            source.deletion_ready = false;
            source.retirement_outcome = DeletionPhase::Inactive;
        }
        if runtime.snapshot.setup_state == SetupStateDto::NeedsDestination {
            runtime.snapshot.setup_state = SetupStateDto::NeedsSettingsReview;
        }
    }

    pub fn complete_initial_setup_for_state(
        &self,
        app: &AppHandle,
        occurred_at: &str,
    ) -> Result<AppSnapshotDto, CoreError> {
        if self.runtime.lock().snapshot.setup_state != SetupStateDto::NeedsSettingsReview {
            return Err(CoreError::InvalidRequest);
        }
        self.check_destination()?;
        self.ledger.lock().complete_initial_setup(occurred_at)?;
        let mut runtime = self.runtime.lock();
        runtime.snapshot.setup_state = SetupStateDto::Ready;
        publish_locked(app, &mut runtime);
        Ok(runtime.snapshot.clone())
    }
}

fn display_of(destination: &Path) -> Option<String> {
    let home = directories::BaseDirs::new().map(|directories| directories.home_dir().to_owned());
    destination_display_for(destination, home.as_deref(), true)
}

fn folder_contents(files: &[ArchivedFile], folder: &Path) -> FolderContents {
    let mut contents = FolderContents::default();
    for file in files {
        let found = fs::symlink_metadata(folder.join(&file.relative_path))
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == file.byte_count);
        if found {
            contents.found_ids.push(file.id.clone());
        }
        if file.is_recording && file.in_current_folder {
            contents.recording_count += 1;
            contents.recording_bytes = contents.recording_bytes.saturating_add(file.byte_count);
            contents.missing_count += u64::from(!found);
        }
    }
    contents
}
