//! Whether the backup folder can be used, and following it when it moves.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

use backup_core::backup::available_space;
use backup_core::destination::{disk_is_away, disk_name_in_path};
use backup_core::error::{CoreError, PublicError};
use backup_core::events::ActivitySeverity;
use backup_core::initial_setup::{DESTINATION_IDENTITY_SETTING, DESTINATION_SETTING};
use backup_core::ledger::DestinationRecord;
use backup_core::state::{BackupPhase, DeletionPhase};
use tauri::AppHandle;

use crate::clock;
use crate::commands::destination_path_is_allowed;
use crate::dto::{CloudDto, StorageDto, StorageStatusDto, safe_label};
use crate::platform::macos::folder::{
    FolderIdentity, check_write_access, external_volume_name, is_icloud_item, is_on_startup_disk,
    volume_is_mounted, volume_uuid,
};

use crate::transcription::backup_folder_changed;

use super::reporting::activity_entry;
use super::{AppState, publish_locked};

/// Without a disk event the folder is looked at rarely while it is usable, because each look reads
/// it and a busy external disk never sleeps, and more often while it is not, because nothing
/// reports that a folder came back.
const USABLE_INTERVAL: Duration = Duration::from_secs(30);
const UNUSABLE_INTERVAL: Duration = Duration::from_secs(5);

/// How long a look waits for the ledger, which a Trash check holds for as long as it reads files.
const LEDGER_WAIT: Duration = Duration::from_millis(100);

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct StorageLook {
    pub(super) changed: bool,
    pub(super) followed: bool,
}

impl AppState {
    /// Fails with the reason when the backup folder cannot be used right now.
    pub fn check_destination(&self) -> Result<(), CoreError> {
        let (destination, identity) = {
            let runtime = self.runtime.lock();
            (
                runtime.destination.clone(),
                runtime.destination_identity.clone(),
            )
        };
        check_folder(&destination, identity.as_ref())
    }

    /// `error`, or the reason the backup folder cannot be used when that explains it better: a
    /// disk that was pulled fails whatever was being read or written at that moment.
    pub(crate) fn explain_with_destination(&self, error: CoreError) -> CoreError {
        if matches!(
            error,
            CoreError::Cancelled
                | CoreError::DeviceRemoved
                | CoreError::Busy
                | CoreError::Ledger(_)
                | CoreError::LedgerIo(_)
                | CoreError::LedgerCorrupt
        ) {
            return error;
        }
        self.check_destination().err().unwrap_or(error)
    }

    /// Looks at the backup folder again and publishes what changed.
    pub(crate) fn refresh_storage(&self, app: &AppHandle) {
        let look = self.look_at_storage();
        if look.changed {
            publish_locked(app, &mut self.runtime.lock());
        }
        if !look.followed {
            return;
        }
        backup_folder_changed(app);
        if let Err(error) = self.record_activity(
            app,
            activity_entry("destination_followed", None, ActivitySeverity::Info),
        ) {
            self.report_failure(
                "follow_destination",
                "activity_persistence",
                &error,
                None,
                None,
            );
        }
    }

    pub(crate) fn storage_interval(&self) -> Duration {
        if self.storage_is_usable() {
            USABLE_INTERVAL
        } else {
            UNUSABLE_INTERVAL
        }
    }

    /// As of the last look.
    pub(crate) fn storage_is_usable(&self) -> bool {
        self.runtime
            .lock()
            .snapshot
            .storage
            .as_ref()
            .is_none_or(|storage| storage.status == StorageStatusDto::Available)
    }

    /// Whether the folder became usable again since the last call.
    pub(crate) fn take_storage_recovery(&self) -> bool {
        std::mem::take(&mut self.runtime.lock().storage_recovered)
    }

    pub(super) fn look_at_storage(&self) -> StorageLook {
        let (mut destination, generation, mut identity, previous) = {
            let runtime = self.runtime.lock();
            if !runtime.destination_configured {
                return StorageLook::default();
            }
            (
                runtime.destination.clone(),
                runtime.destination_generation,
                runtime.destination_identity.clone(),
                runtime.snapshot.storage.clone(),
            )
        };
        let mut result = check_folder(&destination, identity.as_ref());
        let mut followed = false;
        if matches!(
            result,
            Err(CoreError::DestinationFolderMissing | CoreError::DestinationVolumeMissing)
        ) && let Some(moved) = identity
            .as_ref()
            .and_then(|identity| self.moved_folder(identity, &destination))
        {
            match self.follow_folder(&destination, generation, &moved) {
                Ok(true) => {
                    destination = moved;
                    identity = self.runtime.lock().destination_identity.clone();
                    result = check_folder(&destination, identity.as_ref());
                    followed = true;
                }
                // The run that holds the folder fails on its own, and the next look follows.
                Ok(false) | Err(CoreError::Busy) => {}
                Err(error) => {
                    self.report_failure("follow_destination", "persistence", &error, None, None);
                }
            }
        }
        let was_usable = previous
            .as_ref()
            .is_some_and(|storage| storage.status == StorageStatusDto::Available);
        if result.is_ok() && !was_usable {
            identity = Some(self.renew_identity(&destination, identity));
        }

        let totals = self
            .ledger
            .try_lock_for(LEDGER_WAIT)
            .and_then(|ledger| ledger.current_folder_totals().ok())
            .or_else(|| {
                previous
                    .as_ref()
                    .map(|storage| (storage.recording_count, storage.recording_bytes))
            });
        let Some((recording_count, recording_bytes)) = totals else {
            return StorageLook {
                changed: followed,
                followed,
            };
        };
        let storage = StorageDto {
            status: status_of(&result),
            volume_name: identity
                .and_then(|identity| identity.volume_name)
                .or_else(|| disk_name_in_path(&destination))
                .map(|name| safe_label(&name)),
            free_bytes: result
                .is_ok()
                .then(|| available_space(&destination).ok())
                .flatten(),
            cloud: cloud_of(&destination),
            recording_count,
            recording_bytes,
        };
        let mut runtime = self.runtime.lock();
        if runtime.destination != destination {
            return StorageLook {
                changed: followed,
                followed,
            };
        }
        // A look that ran at the same time may have found the folder already.
        runtime.storage_recovered |= result.is_ok()
            && runtime
                .snapshot
                .storage
                .as_ref()
                .is_some_and(|storage| storage.status != StorageStatusDto::Available);
        let changed = followed
            || previous
                .as_ref()
                .is_none_or(|previous| is_worth_showing(previous, &storage));
        if changed {
            runtime.snapshot.storage = Some(storage);
        }
        let mut cleared = false;
        if result.is_ok() {
            if is_unusable(&runtime.snapshot.error) {
                runtime.snapshot.error = None;
                runtime.snapshot.phase = BackupPhase::Idle;
                runtime.snapshot.message_code = "idle".to_owned();
                runtime.storage_recovered = true;
                cleared = true;
            }
            for source in &mut runtime.snapshot.sources {
                if is_unusable(&source.error) {
                    source.error = None;
                    if source.phase == BackupPhase::Error {
                        source.phase = BackupPhase::Idle;
                    }
                    if source.retirement_outcome == DeletionPhase::Refused {
                        source.retirement_outcome = DeletionPhase::Inactive;
                    }
                    cleared = true;
                }
            }
        }
        StorageLook {
            changed: changed || cleared,
            followed,
        }
    }

    /// Where the bookmark finds the folder, when the app may go on using it there.
    fn moved_folder(&self, identity: &FolderIdentity, known: &Path) -> Option<PathBuf> {
        let moved = fs::canonicalize(identity.locate()?.0).ok()?;
        (moved != known
            && !is_in_trash(&moved)
            && destination_path_is_allowed(&moved)
            && self.destination_is_separate_from_mounted_sources(&moved)
            && check_folder(&moved, Some(identity)).is_ok())
        .then_some(moved)
    }

    /// The files moved with their folder, so the ledger's rows stay as they are. Returns false, and
    /// changes nothing, when the user has chosen a folder since `destination` was looked at.
    fn follow_folder(
        &self,
        destination: &Path,
        generation: u64,
        moved: &Path,
    ) -> Result<bool, CoreError> {
        let _guard = self.hold_operation()?;
        if !self.destination_snapshot_is_current(destination, generation) {
            return Ok(false);
        }
        let identity = FolderIdentity::of(moved);
        self.ledger.lock().persist_destination(DestinationRecord {
            path_json: &encode_path(moved)?,
            identity_json: encode_identity(&identity).as_deref(),
            require_settings_review: false,
            updated_at: &clock::now_string(),
        })?;
        self.adopt_destination(moved.to_path_buf(), identity);
        Ok(true)
    }

    /// Remembers the folder at `destination` when nothing is stored for it yet, its disk has another
    /// name or UUID, or the bookmark is stale or finds another folder.
    fn renew_identity(&self, destination: &Path, stored: Option<FolderIdentity>) -> FolderIdentity {
        let canonical = fs::canonicalize(destination).ok();
        if let Some(stored) = stored.as_ref()
            && let Some((located, false)) = stored.locate()
            && Some(&located) == canonical.as_ref()
            && stored.volume_name == external_volume_name(destination)
            && stored.volume_uuid == volume_uuid(destination)
        {
            return stored.clone();
        }
        let identity = FolderIdentity::of(destination);
        if stored.as_ref() != Some(&identity)
            && let Some(encoded) = encode_identity(&identity)
        {
            match self.store_identity(destination, &encoded) {
                Ok(()) => {
                    let mut runtime = self.runtime.lock();
                    if runtime.destination == destination {
                        runtime.destination_identity = Some(identity.clone());
                    }
                }
                Err(error) => {
                    self.report_failure("follow_destination", "persistence", &error, None, None);
                }
            }
        }
        identity
    }

    /// Leaves the identity alone when the ledger already has another folder, which the user chose
    /// since `destination` was looked at.
    fn store_identity(&self, destination: &Path, identity: &str) -> Result<(), CoreError> {
        let destination = encode_path(destination)?;
        let mut ledger = self.ledger.lock();
        if ledger
            .setting(DESTINATION_SETTING)?
            .is_some_and(|stored| stored != destination)
        {
            return Ok(());
        }
        ledger.set_setting(DESTINATION_IDENTITY_SETTING, identity, &clock::now_string())
    }
}

const UNUSABLE_CODES: [&str; 3] = [
    "destination_volume_missing",
    "destination_folder_missing",
    "destination_permission_denied",
];

fn is_unusable(error: &Option<PublicError>) -> bool {
    error
        .as_ref()
        .is_some_and(|error| UNUSABLE_CODES.contains(&error.message_code.as_str()))
}

pub(super) fn encode_path(path: &Path) -> Result<String, CoreError> {
    serde_json::to_string(&path.to_string_lossy()).map_err(|_| CoreError::InvalidRequest)
}

pub(super) fn encode_identity(identity: &FolderIdentity) -> Option<String> {
    serde_json::to_string(identity).ok()
}

/// Tries what a backup needs. `identity` is what was stored for the folder, if anything was.
pub(super) fn check_folder(
    folder: &Path,
    identity: Option<&FolderIdentity>,
) -> Result<(), CoreError> {
    let uuid = identity.and_then(|identity| identity.volume_uuid.as_deref());
    // There is always a startup disk, and only one. On a new Mac or after a restore it has another
    // UUID, and no other disk will ever be connected for the folder.
    let was_on_startup_disk = identity.is_some_and(|identity| identity.volume_name.is_none());
    let refused = |error: &io::Error| error.kind() == io::ErrorKind::PermissionDenied;
    match fs::metadata(folder) {
        // Another disk with the same name is mounted where the backup disk was.
        Ok(_)
            if uuid.is_some()
                && volume_uuid(folder).as_deref() != uuid
                && !(was_on_startup_disk && is_on_startup_disk(folder)) =>
        {
            return Err(CoreError::DestinationVolumeMissing);
        }
        Ok(metadata) if metadata.is_dir() => {
            // macOS still answers for the metadata of a protected folder whose contents it refuses.
            match fs::read_dir(folder).and_then(|_| check_write_access(folder)) {
                Ok(()) => return Ok(()),
                // The folder can be read, and a copy to it says what is wrong.
                Err(error) if error.raw_os_error() == Some(libc::EROFS) => return Ok(()),
                Err(error) if refused(&error) => {
                    return Err(CoreError::DestinationPermissionDenied);
                }
                Err(_) => {}
            }
        }
        Err(error) if refused(&error) => return Err(CoreError::DestinationPermissionDenied),
        Ok(_) | Err(_) => {}
    }
    let is_away = uuid
        .filter(|_| !was_on_startup_disk)
        .map_or_else(|| disk_is_away(folder), |uuid| !volume_is_mounted(uuid));
    Err(if is_away {
        CoreError::DestinationVolumeMissing
    } else {
        CoreError::DestinationFolderMissing
    })
}

fn is_in_trash(folder: &Path) -> bool {
    folder.components().any(|component| {
        matches!(component, Component::Normal(name) if name == ".Trash" || name == ".Trashes")
    })
}

fn status_of(result: &Result<(), CoreError>) -> StorageStatusDto {
    match result {
        Ok(()) => StorageStatusDto::Available,
        Err(CoreError::DestinationVolumeMissing) => StorageStatusDto::VolumeMissing,
        Err(CoreError::DestinationPermissionDenied) => StorageStatusDto::PermissionDenied,
        Err(_) => StorageStatusDto::FolderMissing,
    }
}

fn cloud_of(folder: &Path) -> Option<CloudDto> {
    let library = directories::BaseDirs::new()?.home_dir().join("Library");
    if folder.starts_with(library.join("Mobile Documents")) || is_icloud_item(folder) {
        Some(CloudDto::Icloud)
    } else if folder.starts_with(library.join("CloudStorage")) {
        Some(CloudDto::Other)
    } else {
        None
    }
}

/// Free space moves all the time. A step counts once it is 1 GB, or 1% when less than 100 GB is
/// left.
fn is_worth_showing(previous: &StorageDto, current: &StorageDto) -> bool {
    let free_moved = match (previous.free_bytes, current.free_bytes) {
        (Some(previous), Some(current)) => {
            let step = (previous / 100).clamp(1, 1_000_000_000);
            previous.abs_diff(current) >= step
        }
        (previous, current) => previous != current,
    };
    free_moved
        || StorageDto {
            free_bytes: None,
            ..previous.clone()
        } != StorageDto {
            free_bytes: None,
            ..current.clone()
        }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;

    use backup_core::audit_log::{AuditDurability, AuditEvent, AuditLevel, AuditValue};
    use backup_core::device::VolumeDescriptor;
    use backup_core::ledger::Ledger;
    use backup_core::source::{MountedSourceAuthority, SourceId, SourceRecord};
    use tempfile::{TempDir, tempdir};
    use time::macros::datetime;

    use crate::dto::SourceSnapshotDto;
    use crate::platform::device_registry::MountedVolume;
    use crate::rule_runtime::MatchedSource;

    use super::*;

    struct Fixture {
        root: TempDir,
        state: AppState,
    }

    impl Fixture {
        /// Starts the app the way an installation without a stored identity does.
        fn new() -> Self {
            let root = tempdir().unwrap();
            let folder = fs::canonicalize(root.path()).unwrap().join("backup");
            fs::create_dir(&folder).unwrap();
            let state = Self::start(&root, folder);
            Self { root, state }
        }

        fn start(root: &TempDir, folder: PathBuf) -> AppState {
            AppState::new_with_failure_root(
                Ledger::open(root.path().join("ledger.sqlite3")).unwrap(),
                folder,
                true,
                false,
                root.path().join("failure-logs"),
            )
            .unwrap()
        }

        fn folder(&self, name: &str) -> PathBuf {
            fs::canonicalize(self.root.path()).unwrap().join(name)
        }

        fn status(&self) -> StorageStatusDto {
            self.state.look_at_storage();
            self.storage().status
        }

        fn storage(&self) -> StorageDto {
            self.state.snapshot().storage.unwrap()
        }

        fn setting(&self, key: &str) -> Option<String> {
            self.state.ledger.lock().setting(key).unwrap()
        }

        /// As if the backup folder had been chosen on a disk with another UUID.
        fn choose_on_another_disk(&self) {
            let identity = FolderIdentity {
                bookmark: None,
                volume_uuid: Some("00000000-0000-4000-8000-000000000000".to_owned()),
                volume_name: Some("Backup Disk".to_owned()),
            };
            self.state.runtime.lock().destination_identity = Some(identity);
        }

        fn write_log(&self) -> Result<PathBuf, CoreError> {
            self.state.append_audit(
                &AuditEvent {
                    occurred_at: datetime!(2026-08-10 09:30:15 +09:00),
                    level: AuditLevel::Info,
                    code: "backup_started",
                    transmitter: None,
                    fields: &[("run", AuditValue::Text("3a8a0a38"))],
                },
                AuditDurability::Buffered,
            )
        }
    }

    #[test]
    fn an_existing_installation_remembers_its_folder_at_the_first_look() {
        let fixture = Fixture::new();
        assert_eq!(fixture.setting(DESTINATION_IDENTITY_SETTING), None);

        let look = fixture.state.look_at_storage();

        assert!(look.changed && !look.followed);
        let storage = fixture.storage();
        assert_eq!(storage.status, StorageStatusDto::Available);
        assert_eq!((storage.recording_count, storage.recording_bytes), (0, 0));
        assert!(storage.free_bytes.is_some_and(|bytes| bytes > 0));
        assert_eq!((storage.volume_name, storage.cloud), (None, None));
        let stored = fixture.setting(DESTINATION_IDENTITY_SETTING).unwrap();
        let identity: FolderIdentity = serde_json::from_str(&stored).unwrap();
        assert!(identity.bookmark.is_some() && identity.volume_uuid.is_some());

        // Nothing changed, so nothing is published or written again.
        assert_eq!(fixture.state.look_at_storage(), StorageLook::default());
        assert_eq!(fixture.setting(DESTINATION_IDENTITY_SETTING), Some(stored));
        // The first look finds a usable folder; it did not come back.
        assert!(!fixture.state.take_storage_recovery());
    }

    #[test]
    fn a_missing_folder_is_reported_never_made_again_and_resumes_when_it_is_back() {
        let fixture = Fixture::new();
        assert_eq!(fixture.status(), StorageStatusDto::Available);
        let folder = fixture.folder("backup");
        fs::remove_dir(&folder).unwrap();

        assert_eq!(fixture.status(), StorageStatusDto::FolderMissing);
        assert_eq!(fixture.storage().free_bytes, None);
        assert_eq!(fixture.state.storage_interval(), UNUSABLE_INTERVAL);
        assert!(matches!(
            fixture.write_log(),
            Err(CoreError::DestinationFolderMissing)
        ));
        fixture.state.report_failure(
            "automatic_backup",
            "operation_start",
            &CoreError::DestinationFolderMissing,
            None,
            None,
        );
        assert!(!folder.exists());
        assert!(fixture.root.path().join("failure-logs").is_dir());
        fixture.state.runtime.lock().snapshot.error =
            Some(CoreError::DestinationFolderMissing.public(None));

        fs::create_dir(&folder).unwrap();
        assert_eq!(fixture.status(), StorageStatusDto::Available);
        assert_eq!(fixture.state.snapshot().error, None);
        assert_eq!(fixture.state.storage_interval(), USABLE_INTERVAL);
        assert!(fixture.state.take_storage_recovery());
        assert!(!fixture.state.take_storage_recovery());
        fixture.write_log().unwrap();
    }

    #[test]
    fn a_returned_folder_clears_the_error_of_every_recorder_it_caused() {
        let fixture = Fixture::new();
        fixture.state.look_at_storage();
        fs::remove_dir(fixture.folder("backup")).unwrap();
        fixture.state.look_at_storage();
        let failed = |error: &CoreError| {
            let mut source = SourceSnapshotDto::idle(
                SourceId::new().as_str().to_owned(),
                "Zoom".to_owned(),
                "ZOOM".to_owned(),
                None,
            );
            source.phase = BackupPhase::Error;
            source.retirement_outcome = DeletionPhase::Refused;
            source.error = Some(error.public(None));
            source
        };
        let other_failure = failed(&CoreError::HashMismatch);
        {
            let mut runtime = fixture.state.runtime.lock();
            runtime.snapshot.sources = vec![
                failed(&CoreError::DestinationFolderMissing),
                other_failure.clone(),
            ];
        }

        fs::create_dir(fixture.folder("backup")).unwrap();
        assert!(fixture.state.look_at_storage().changed);

        let [waited, other] = &fixture.state.snapshot().sources[..] else {
            panic!("both recorders are still listed");
        };
        assert_eq!((waited.phase, &waited.error), (BackupPhase::Idle, &None));
        assert_eq!(waited.retirement_outcome, DeletionPhase::Inactive);
        assert_eq!(*other, other_failure);
    }

    #[test]
    fn another_disk_at_the_same_path_is_a_missing_disk_and_is_never_written_to() {
        let fixture = Fixture::new();
        fixture.choose_on_another_disk();

        assert_eq!(fixture.status(), StorageStatusDto::VolumeMissing);

        let storage = fixture.storage();
        assert_eq!(storage.volume_name.as_deref(), Some("Backup Disk"));
        assert_eq!(storage.free_bytes, None);
        assert!(matches!(
            fixture.write_log(),
            Err(CoreError::DestinationVolumeMissing)
        ));
        assert!(matches!(
            fixture
                .state
                .explain_with_destination(CoreError::DestinationUnavailable),
            CoreError::DestinationVolumeMissing
        ));
        fixture.state.report_failure(
            "automatic_backup",
            "operation_start",
            &CoreError::DestinationVolumeMissing,
            None,
            None,
        );
        assert_eq!(fs::read_dir(fixture.folder("backup")).unwrap().count(), 0);
        // The disk that is there must not take over the identity.
        assert_eq!(fixture.setting(DESTINATION_IDENTITY_SETTING), None);
    }

    /// A new Mac or a restored startup disk has the app's data and the folder at the same paths,
    /// but another UUID.
    #[test]
    fn a_folder_on_the_startup_disk_survives_a_move_to_another_mac() {
        let fixture = Fixture::new();
        fixture.state.look_at_storage();
        let here = fixture.state.runtime.lock().destination_identity.clone();
        let from_another_mac = FolderIdentity {
            volume_uuid: Some("00000000-0000-4000-8000-000000000000".to_owned()),
            ..here.clone().unwrap()
        };
        fixture
            .state
            .ledger
            .lock()
            .set_setting(
                DESTINATION_IDENTITY_SETTING,
                &encode_identity(&from_another_mac).unwrap(),
                &clock::now_string(),
            )
            .unwrap();

        let restarted = Fixture::start(&fixture.root, fixture.folder("backup"));
        assert!(restarted.check_destination().is_ok());
        restarted.look_at_storage();

        assert_eq!(
            restarted.snapshot().storage.unwrap().status,
            StorageStatusDto::Available
        );
        assert_eq!(
            fixture.setting(DESTINATION_IDENTITY_SETTING),
            encode_identity(&here.unwrap())
        );

        // Without the folder there is still no disk to wait for.
        assert!(matches!(
            check_folder(&fixture.folder("not moved over"), Some(&from_another_mac)),
            Err(CoreError::DestinationFolderMissing)
        ));
    }

    #[test]
    fn a_volume_without_a_uuid_is_known_by_its_path() {
        let folder = tempdir().unwrap();
        let identity = FolderIdentity::default();
        assert!(check_folder(folder.path(), Some(&identity)).is_ok());

        let away = Path::new("/Volumes/Backup Mic test disk that does not exist/backup");
        for identity in [None, Some(&identity)] {
            assert!(matches!(
                check_folder(away, identity),
                Err(CoreError::DestinationVolumeMissing)
            ));
        }
    }

    #[test]
    fn a_folder_macos_refuses_is_not_a_missing_folder() {
        let fixture = Fixture::new();
        let folder = fixture.folder("backup");
        for mode in [0o000, 0o500] {
            fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(fixture.status(), StorageStatusDto::PermissionDenied);
            assert!(matches!(
                fixture.state.check_destination(),
                Err(CoreError::DestinationPermissionDenied)
            ));
        }
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(fixture.status(), StorageStatusDto::Available);
        assert!(fixture.state.take_storage_recovery());
    }

    #[test]
    fn a_folder_moved_and_renamed_is_followed_and_stays_followed_after_a_restart() {
        let fixture = Fixture::new();
        fixture.state.look_at_storage();
        fs::create_dir(fixture.folder("elsewhere")).unwrap();
        let moved = fixture.folder("elsewhere/recordings");
        fs::rename(fixture.folder("backup"), &moved).unwrap();

        let look = fixture.state.look_at_storage();

        assert!(look.changed && look.followed);
        assert_eq!(fixture.state.destination(), moved);
        assert_eq!(fixture.storage().status, StorageStatusDto::Available);
        assert!(!fixture.folder("backup").exists());
        assert_eq!(
            fixture.setting(DESTINATION_SETTING),
            Some(encode_path(&moved).unwrap())
        );
        assert_eq!(fixture.state.look_at_storage(), StorageLook::default());

        // The stored identity belongs to the new place.
        let restarted = Fixture::start(&fixture.root, moved);
        assert!(!restarted.look_at_storage().followed);
        assert!(restarted.check_destination().is_ok());
    }

    #[test]
    fn a_running_backup_keeps_its_folder_until_it_ends() {
        let fixture = Fixture::new();
        fixture.state.look_at_storage();
        fs::rename(fixture.folder("backup"), fixture.folder("renamed")).unwrap();

        let running = fixture.state.begin_operation().unwrap();
        assert_eq!(fixture.status(), StorageStatusDto::FolderMissing);
        assert_eq!(fixture.state.destination(), fixture.folder("backup"));
        drop(running);

        assert!(fixture.state.look_at_storage().followed);
        assert_eq!(fixture.state.destination(), fixture.folder("renamed"));
        assert!(fixture.state.take_storage_recovery());
    }

    #[test]
    fn a_look_never_undoes_the_folder_chosen_while_it_ran() {
        let fixture = Fixture::new();
        fixture.state.look_at_storage();
        let started_from = fixture.state.backup_destination_snapshot();
        fs::rename(fixture.folder("backup"), fixture.folder("moved")).unwrap();
        let picked = fixture.folder("picked");
        fs::create_dir(&picked).unwrap();
        assert!(fixture.state.pick_destination(picked.clone()).unwrap());
        let stored = || {
            (
                fixture.setting(DESTINATION_SETTING),
                fixture.setting(DESTINATION_IDENTITY_SETTING),
            )
        };
        let chosen = stored();

        let (from, generation) = &started_from;
        assert!(
            !fixture
                .state
                .follow_folder(from, *generation, &fixture.folder("moved"))
                .unwrap()
        );
        fixture.state.renew_identity(from, None);

        assert_eq!(fixture.state.destination(), picked);
        assert_eq!(stored(), chosen);

        // The user may also have made the folder again where it was.
        let started_from = fixture.state.backup_destination_snapshot();
        fixture.state.pick_destination(picked.clone()).unwrap();
        assert!(
            !fixture
                .state
                .follow_folder(&picked, started_from.1, &fixture.folder("moved"))
                .unwrap()
        );
        assert_eq!(fixture.state.destination(), picked);
    }

    #[test]
    fn a_folder_in_the_trash_is_missing() {
        let fixture = Fixture::new();
        fixture.state.look_at_storage();
        fs::create_dir(fixture.folder(".Trash")).unwrap();
        fs::rename(fixture.folder("backup"), fixture.folder(".Trash/backup")).unwrap();

        assert!(!fixture.state.look_at_storage().followed);
        assert_eq!(fixture.storage().status, StorageStatusDto::FolderMissing);
        assert_eq!(fixture.state.destination(), fixture.folder("backup"));
    }

    #[test]
    fn a_folder_moved_onto_a_recorder_is_not_followed() {
        let fixture = Fixture::new();
        fixture.state.look_at_storage();
        let recorder = fixture.folder("recorder");
        fs::create_dir(&recorder).unwrap();
        let rule = fixture.state.ledger.lock().backup_rules(true).unwrap()[0].clone();
        let descriptor = VolumeDescriptor {
            volume_uuid: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_owned(),
            mount_root: recorder.clone(),
            protocol: "USB".to_owned(),
            is_internal: false,
            is_removable: true,
            is_writable: true,
            media_name: "Generic Recorder".to_owned(),
            nominal_capacity: 32_000_000_000,
            mount_generation: 1,
        };
        fixture
            .state
            .install_matched_source_for_state(MatchedSource {
                authority: MountedSourceAuthority {
                    source: SourceRecord {
                        id: SourceId::new(),
                        rule_id: rule.id.clone(),
                        volume_uuid: descriptor.volume_uuid.clone(),
                        legacy_slot: None,
                        display_name: "RECORDER".to_owned(),
                    },
                    descriptor: descriptor.clone(),
                },
                rule,
                mounted: MountedVolume {
                    descriptor,
                    display_name: "RECORDER".to_owned(),
                },
                initial_fingerprint: Default::default(),
            });
        fs::rename(fixture.folder("backup"), recorder.join("backup")).unwrap();

        assert!(!fixture.state.look_at_storage().followed);
        assert_eq!(fixture.storage().status, StorageStatusDto::FolderMissing);
    }

    #[test]
    fn a_folder_in_a_cloud_folder_is_named_as_one() {
        let home = directories::BaseDirs::new().unwrap().home_dir().to_owned();
        for (folder, cloud) in [
            (
                "Library/Mobile Documents/com~apple~CloudDocs/Recordings",
                Some(CloudDto::Icloud),
            ),
            (
                "Library/CloudStorage/Dropbox/Recordings",
                Some(CloudDto::Other),
            ),
            ("Library/Recordings", None),
        ] {
            assert_eq!(cloud_of(&home.join(folder)), cloud, "{folder}");
        }
    }

    #[test]
    fn small_moves_of_the_free_space_are_not_published() {
        let storage = |free_bytes| StorageDto {
            status: StorageStatusDto::Available,
            volume_name: None,
            free_bytes: Some(free_bytes),
            cloud: None,
            recording_count: 1,
            recording_bytes: 1,
        };
        let roomy = storage(500_000_000_000);
        assert!(!is_worth_showing(&roomy, &storage(499_000_000_001)));
        assert!(is_worth_showing(&roomy, &storage(499_000_000_000)));
        let tight = storage(10_000_000_000);
        assert!(!is_worth_showing(&tight, &storage(9_900_000_001)));
        assert!(is_worth_showing(&tight, &storage(9_900_000_000)));
        assert!(is_worth_showing(
            &roomy,
            &StorageDto {
                recording_count: 2,
                ..roomy.clone()
            }
        ));
    }

    struct DiskImage {
        file: PathBuf,
        mounted_at: Option<PathBuf>,
    }

    impl DiskImage {
        fn create(file: PathBuf) -> Self {
            run(
                "hdiutil",
                &[
                    "create",
                    "-size",
                    "64m",
                    "-fs",
                    "APFS",
                    "-volname",
                    "Backup Disk",
                    file.to_str().unwrap(),
                ],
            );
            Self {
                file,
                mounted_at: None,
            }
        }

        fn attach(&mut self, mount_point: &Path) {
            fs::create_dir_all(mount_point).unwrap();
            run(
                "hdiutil",
                &[
                    "attach",
                    self.file.to_str().unwrap(),
                    "-nobrowse",
                    "-noautoopen",
                    "-mountpoint",
                    mount_point.to_str().unwrap(),
                ],
            );
            self.mounted_at = Some(mount_point.to_owned());
        }

        fn detach(&mut self) {
            if let Some(mount_point) = self.mounted_at.take() {
                run(
                    "hdiutil",
                    &["detach", "-force", mount_point.to_str().unwrap()],
                );
            }
        }
    }

    impl Drop for DiskImage {
        fn drop(&mut self) {
            if let Some(mount_point) = self.mounted_at.take() {
                let _ = Command::new("hdiutil")
                    .args(["detach", "-force"])
                    .arg(mount_point)
                    .status();
            }
        }
    }

    fn run(program: &str, arguments: &[&str]) {
        let output = Command::new(program).args(arguments).output().unwrap();
        assert!(
            output.status.success(),
            "{program} {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// `cargo test -p backup-mic --lib a_real_disk -- --ignored`
    #[test]
    #[ignore = "creates and mounts disk images"]
    fn a_real_disk_is_missed_recognized_and_followed() {
        let images = tempdir().unwrap();
        let root = fs::canonicalize(images.path()).unwrap();
        let mut disk = DiskImage::create(root.join("disk.dmg"));
        let mut impostor = DiskImage::create(root.join("impostor.dmg"));
        let mount_point = root.join("mounted");
        disk.attach(&mount_point);
        let folder = mount_point.join("backup");
        fs::create_dir(&folder).unwrap();
        let state_root = tempdir().unwrap();
        let fixture = Fixture {
            state: Fixture::start(&state_root, folder.clone()),
            root: state_root,
        };

        assert_eq!(fixture.status(), StorageStatusDto::Available);
        assert_eq!(
            fixture.storage().volume_name.as_deref(),
            Some("Backup Disk")
        );
        fixture.write_log().unwrap();

        disk.detach();
        assert_eq!(fixture.status(), StorageStatusDto::VolumeMissing);
        assert!(matches!(
            fixture.write_log(),
            Err(CoreError::DestinationVolumeMissing)
        ));
        assert!(!folder.exists());

        // Another disk with the same name and the same folder takes its place.
        impostor.attach(&mount_point);
        fs::create_dir(&folder).unwrap();
        assert_eq!(fixture.status(), StorageStatusDto::VolumeMissing);
        assert!(fixture.write_log().is_err());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        impostor.detach();

        disk.attach(&mount_point);
        assert_eq!(fixture.status(), StorageStatusDto::Available);
        assert!(fixture.state.take_storage_recovery());

        run(
            "diskutil",
            &["rename", mount_point.to_str().unwrap(), "Renamed Disk"],
        );
        assert_eq!(fixture.status(), StorageStatusDto::Available);
        disk.detach();
        assert_eq!(fixture.status(), StorageStatusDto::VolumeMissing);

        // A renamed disk is mounted under its new name, here as another mount point.
        let renamed = root.join("renamed");
        disk.attach(&renamed);
        assert!(fixture.state.look_at_storage().followed);
        assert_eq!(fixture.state.destination(), renamed.join("backup"));
        assert_eq!(
            fixture.storage().volume_name.as_deref(),
            Some("Renamed Disk")
        );
        assert!(fixture.state.take_storage_recovery());
        fixture.write_log().unwrap();
        assert!(!folder.exists());
        disk.detach();
    }
}
