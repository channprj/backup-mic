use std::{
    fmt::Write as _,
    fs, io,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::{
    artifact::{OutputFormat, VerifiedArtifact},
    error::CoreError,
    filesystem::{
        canonical_regular_file, is_recognized_session_name, is_safe_additional_relative_path,
        is_safe_relative_path, modified_nanos,
    },
    hash::{FileDigest, hash_file},
    recording::{AdditionalFileObservation, RecordingObservation},
    rule::{BackupRule, DateFolderLayout, destination_stem},
    rule_scanner::{RuleFileObservation, SelectedFileKind},
    source::SourceId,
    state::Transmitter,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationDisposition {
    Copy,
    Reuse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationPlan {
    pub source: RecordingObservation,
    pub source_sha256: Option<String>,
    pub relative_destination: PathBuf,
    pub disposition: DestinationDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdditionalFilePlan {
    pub source: AdditionalFileObservation,
    pub source_sha256: Option<String>,
    pub relative_destination: PathBuf,
    pub disposition: DestinationDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleDestinationPlan {
    pub source: RuleFileObservation,
    pub source_sha256: Option<String>,
    pub relative_destination: PathBuf,
    pub disposition: DestinationDisposition,
}

/// Whether another recording in the ledger already has this relative path, in whichever backup
/// folder: the ledger holds each relative path once.
pub type PathTaken<'a> = &'a dyn Fn(&Path) -> Result<bool, CoreError>;

/// Where the file a ledger row names is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchivedCopy {
    /// In this backup folder. Its content is not checked.
    Present(PathBuf),
    /// Not in its folder, which can be read or is itself gone from a disk that is there.
    Missing,
    /// In an earlier backup folder that cannot be read now, such as one on an unplugged disk.
    Away,
}

/// Looks for a ledger row's file in the folder the row is in: `archive_root`, or without one the
/// current backup folder.
pub fn find_archived_copy(
    destination_root: &Path,
    archive_root: Option<&Path>,
    relative_path: &Path,
) -> Result<ArchivedCopy, CoreError> {
    let root = archive_root.unwrap_or(destination_root);
    // A refused folder still answers for the metadata of its files, but not for its contents.
    if let Err(error) = fs::read_dir(root) {
        let is_gone = matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        );
        return match archive_root {
            // Nothing brings a deleted folder back, so waiting for it would leave the recorder with
            // the only copy.
            Some(_) if is_gone && !disk_is_away(root) => Ok(ArchivedCopy::Missing),
            Some(_) => Ok(ArchivedCopy::Away),
            None => Err(CoreError::DestinationUnavailable),
        };
    }
    match fs::symlink_metadata(root.join(relative_path)) {
        Ok(_) => Ok(ArchivedCopy::Present(root.to_path_buf())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ArchivedCopy::Missing),
        Err(_) if archive_root.is_some() => Ok(ArchivedCopy::Away),
        Err(_) => Err(CoreError::DestinationUnavailable),
    }
}

/// Whether the folder is on another disk than the startup disk and that disk is not mounted, as far
/// as the path tells.
// shortcut: another disk with the same name passes for it, which costs an earlier folder's
// recordings a second copy; keep the disk's UUID with `archive_root` when that matters.
pub fn disk_is_away(folder: &Path) -> bool {
    let Some(name) = disk_name_in_path(folder) else {
        return false;
    };
    let device = |path: &Path| fs::metadata(path).ok().map(|metadata| metadata.dev());
    let volumes = Path::new("/Volumes");
    device(&volumes.join(name)).is_none_or(|mounted| Some(mounted) == device(volumes))
}

pub fn disk_name_in_path(folder: &Path) -> Option<String> {
    let name = folder.strip_prefix("/Volumes").ok()?.components().next()?;
    Some(name.as_os_str().to_string_lossy().into_owned())
}

pub fn plan_rule_file(
    source_root: &Path,
    destination_root: &Path,
    rule: &BackupRule,
    source_id: &SourceId,
    source: RuleFileObservation,
    existing: Option<&VerifiedArtifact>,
    taken: PathTaken<'_>,
) -> Result<RuleDestinationPlan, CoreError> {
    validate_rule_observation(&source)?;
    let source_path = canonical_regular_file(source_root, &source.relative_path)?;
    let source_digest = hash_file(&source_path)?;
    if source_digest.size != source.size {
        return Err(CoreError::SourceChanged);
    }
    plan_rule_file_with_digest(
        destination_root,
        rule,
        source_id,
        source,
        source_digest,
        existing,
        taken,
    )
}

pub fn plan_rule_file_with_digest(
    destination_root: &Path,
    rule: &BackupRule,
    source_id: &SourceId,
    source: RuleFileObservation,
    source_digest: FileDigest,
    existing: Option<&VerifiedArtifact>,
    taken: PathTaken<'_>,
) -> Result<RuleDestinationPlan, CoreError> {
    validate_rule_observation(&source)?;
    if source_digest.size != source.size
        || source_digest.sha256.len() != 64
        || !source_digest
            .sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(CoreError::SourceChanged);
    }
    if let Some(existing) = existing
        && let Some(relative_destination) =
            reusable_rule_artifact(destination_root, source.kind, &source_digest, existing)?
    {
        return Ok(RuleDestinationPlan {
            source,
            source_sha256: Some(source_digest.sha256),
            relative_destination,
            disposition: DestinationDisposition::Reuse,
        });
    }
    let default_relative = default_rule_destination(rule, source_id, &source)?;
    let (relative_destination, disposition) =
        choose_available_name(destination_root, &default_relative, &source_digest, taken)?;
    Ok(RuleDestinationPlan {
        source,
        source_sha256: Some(source_digest.sha256),
        relative_destination,
        disposition,
    })
}

pub fn plan_rule_file_from_metadata(
    source_root: &Path,
    destination_root: &Path,
    rule: &BackupRule,
    source_id: &SourceId,
    source: RuleFileObservation,
    existing: Option<(&VerifiedArtifact, &str)>,
    taken: PathTaken<'_>,
) -> Result<RuleDestinationPlan, CoreError> {
    validate_rule_observation(&source)?;
    let source_path = canonical_regular_file(source_root, &source.relative_path)?;
    let metadata = fs::symlink_metadata(&source_path).map_err(CoreError::CopyFailed)?;
    if metadata.len() != source.size || modified_nanos(&metadata)? != source.modified_nanos {
        return Err(CoreError::SourceChanged);
    }
    if let Some((artifact, source_sha256)) = existing {
        if source_sha256.len() != 64 || !source_sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(CoreError::LedgerCorrupt);
        }
        let relative_destination = reusable_rule_artifact_from_metadata(
            destination_root,
            source.kind,
            source.size,
            artifact,
        )?;
        return Ok(RuleDestinationPlan {
            source,
            source_sha256: Some(source_sha256.to_owned()),
            relative_destination,
            disposition: DestinationDisposition::Reuse,
        });
    }

    let default_relative = default_rule_destination(rule, source_id, &source)?;
    match fs::symlink_metadata(destination_root.join(&default_relative)) {
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && !taken(&default_relative)? =>
        {
            Ok(RuleDestinationPlan {
                source,
                source_sha256: None,
                relative_destination: default_relative,
                disposition: DestinationDisposition::Copy,
            })
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(CoreError::CopyFailed(error))
        }
        _ => plan_rule_file(
            source_root,
            destination_root,
            rule,
            source_id,
            source,
            None,
            taken,
        ),
    }
}

fn default_rule_destination(
    rule: &BackupRule,
    source_id: &SourceId,
    source: &RuleFileObservation,
) -> Result<PathBuf, CoreError> {
    let relative = match source.kind {
        SelectedFileKind::RecordingWav => recording_rule_destination(rule, source)?,
        SelectedFileKind::Companion => PathBuf::from(&rule.archive_directory_name)
            .join("source-extras")
            .join(source_evidence_key(source_id))
            .join(&source.relative_path),
    };
    if !is_safe_additional_relative_path(&relative) {
        return Err(CoreError::InvalidRequest);
    }
    Ok(relative)
}

fn validate_rule_observation(source: &RuleFileObservation) -> Result<(), CoreError> {
    if !is_safe_additional_relative_path(&source.relative_path)
        || source
            .relative_path
            .file_name()
            .and_then(|name| name.to_str())
            != Some(source.file_name.as_str())
        || (source.kind == SelectedFileKind::RecordingWav
            && !source
                .relative_path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("wav")))
    {
        return Err(CoreError::InvalidRequest);
    }
    if let Some(session) = &source.session_relative_path
        && (!is_safe_relative_path(session) || !source.relative_path.starts_with(session))
    {
        return Err(CoreError::InvalidRequest);
    }
    Ok(())
}

fn recording_rule_destination(
    rule: &BackupRule,
    source: &RuleFileObservation,
) -> Result<PathBuf, CoreError> {
    let source_stem = source
        .relative_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or(CoreError::InvalidRequest)?;
    let stem = destination_stem(rule, source_stem)?;
    let date = source.archive_date;
    let file_name = format!(
        "{:02}{:02}{:02}-{stem}.wav",
        date.year().rem_euclid(100),
        date.month() as u8,
        date.day()
    );
    let directory = recording_archive_directory(rule, date);
    Ok(directory.join(file_name))
}

pub(crate) fn recording_archive_directory(rule: &BackupRule, date: time::Date) -> PathBuf {
    let archive = PathBuf::from(&rule.archive_directory_name);
    match rule.date_folder_layout {
        DateFolderLayout::YearMonthDay => archive
            .join(date.year().to_string())
            .join(format!("{:02}", date.month() as u8))
            .join(format!("{:02}", date.day())),
        DateFolderLayout::YearMonth => archive
            .join(date.year().to_string())
            .join(format!("{:02}", date.month() as u8)),
        DateFolderLayout::CompactDate => archive.join(format!(
            "{:02}{:02}{:02}",
            date.year().rem_euclid(100),
            date.month() as u8,
            date.day()
        )),
    }
}

fn source_evidence_key(source_id: &SourceId) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"backup-mic-source-evidence-v1\0");
    hasher.update(source_id.as_str().as_bytes());
    let mut encoded = String::with_capacity(24);
    for byte in hasher.finalize().iter().take(12) {
        write!(&mut encoded, "{byte:02x}").expect("writing to a String cannot fail");
    }
    encoded
}

fn reusable_rule_artifact(
    destination_root: &Path,
    kind: SelectedFileKind,
    source_digest: &FileDigest,
    existing: &VerifiedArtifact,
) -> Result<Option<PathBuf>, CoreError> {
    if !is_safe_relative_path(&existing.relative_path) {
        return Err(CoreError::InvalidRequest);
    }
    if (kind == SelectedFileKind::Companion || existing.format == OutputFormat::Wav)
        && (existing.byte_count != source_digest.size || existing.sha256 != source_digest.sha256)
    {
        return Ok(None);
    }
    let Some(disposition) = disposition_for(
        &destination_root.join(&existing.relative_path),
        &FileDigest {
            size: existing.byte_count,
            sha256: existing.sha256.clone(),
        },
    )?
    else {
        return Ok(None);
    };
    Ok((disposition == DestinationDisposition::Reuse).then(|| existing.relative_path.clone()))
}

fn reusable_rule_artifact_from_metadata(
    destination_root: &Path,
    kind: SelectedFileKind,
    source_size: u64,
    existing: &VerifiedArtifact,
) -> Result<PathBuf, CoreError> {
    if !is_safe_relative_path(&existing.relative_path)
        || ((kind == SelectedFileKind::Companion || existing.format == OutputFormat::Wav)
            && existing.byte_count != source_size)
    {
        return Err(CoreError::InvalidRequest);
    }
    let metadata = fs::symlink_metadata(destination_root.join(&existing.relative_path))
        .map_err(|_| CoreError::DestinationUnavailable)?;
    if metadata.file_type().is_symlink()
        || !metadata.file_type().is_file()
        || metadata.len() != existing.byte_count
    {
        return Err(CoreError::DestinationUnavailable);
    }
    Ok(existing.relative_path.clone())
}

pub fn plan_additional_file(
    source_root: &Path,
    destination_root: &Path,
    transmitter: Transmitter,
    source: AdditionalFileObservation,
) -> Result<AdditionalFilePlan, CoreError> {
    if !is_safe_additional_relative_path(&source.relative_path)
        || source
            .relative_path
            .file_name()
            .and_then(|name| name.to_str())
            != Some(source.file_name.as_str())
    {
        return Err(CoreError::InvalidRequest);
    }
    let mut components = source.relative_path.components();
    let session = components
        .next()
        .map(|component| PathBuf::from(component.as_os_str()))
        .ok_or(CoreError::InvalidRequest)?;
    if !is_recognized_session_name(&session)
        || components.next().is_none()
        || components.next().is_some()
    {
        return Err(CoreError::InvalidRequest);
    }
    let date = session_date(&session)?;
    let source_digest = hash_file(&source_root.join(&source.relative_path))?;
    if source_digest.size != source.size {
        return Err(CoreError::SourceChanged);
    }
    let default_relative = PathBuf::from("source-extras")
        .join(date.year().to_string())
        .join(date.to_string())
        .join(transmitter_name(transmitter))
        .join(&source.relative_path);
    if !is_safe_additional_relative_path(&default_relative) {
        return Err(CoreError::InvalidRequest);
    }
    let (relative_destination, disposition) =
        choose_available_name(destination_root, &default_relative, &source_digest, &|_| {
            Ok(false)
        })?;
    Ok(AdditionalFilePlan {
        source,
        source_sha256: Some(source_digest.sha256),
        relative_destination,
        disposition,
    })
}

pub fn plan_recording(
    source_root: &Path,
    destination_root: &Path,
    _transmitter: Transmitter,
    source: RecordingObservation,
) -> Result<DestinationPlan, CoreError> {
    if !is_safe_relative_path(&source.relative_path)
        || source
            .relative_path
            .file_name()
            .and_then(|name| name.to_str())
            != Some(source.file_name.as_str())
        || source.file_name.starts_with('.')
    {
        return Err(CoreError::InvalidRequest);
    }
    let source_path = source_root.join(&source.relative_path);
    let source_digest = hash_file(&source_path)?;
    if source_digest.size != source.size {
        return Err(CoreError::SourceChanged);
    }
    let directory = PathBuf::from(source.parsed_name.destination_date.year().to_string())
        .join(source.parsed_name.destination_date.to_string());
    let default_relative = directory.join(&source.file_name);
    if !is_safe_relative_path(&default_relative) {
        return Err(CoreError::InvalidRequest);
    }
    let (relative_destination, disposition) =
        choose_available_name(destination_root, &default_relative, &source_digest, &|_| {
            Ok(false)
        })?;
    Ok(DestinationPlan {
        source,
        source_sha256: Some(source_digest.sha256),
        relative_destination,
        disposition,
    })
}

pub fn required_copy_bytes(plans: &[DestinationPlan]) -> Result<u64, CoreError> {
    plans
        .iter()
        .filter(|plan| plan.disposition == DestinationDisposition::Copy)
        .try_fold(0_u64, |total, plan| {
            total
                .checked_add(plan.source.size)
                .ok_or(CoreError::InvalidRequest)
        })
}

pub fn required_additional_copy_bytes(plans: &[AdditionalFilePlan]) -> Result<u64, CoreError> {
    plans
        .iter()
        .filter(|plan| plan.disposition == DestinationDisposition::Copy)
        .try_fold(0_u64, |total, plan| {
            total
                .checked_add(plan.source.size)
                .ok_or(CoreError::InvalidRequest)
        })
}

pub fn capacity_is_sufficient(available: u64, required: u64, reserve: u64) -> bool {
    required
        .checked_add(reserve)
        .is_some_and(|minimum| available >= minimum)
}

fn choose_available_name(
    destination_root: &Path,
    default_relative: &Path,
    source_digest: &FileDigest,
    taken: PathTaken<'_>,
) -> Result<(PathBuf, DestinationDisposition), CoreError> {
    if !taken(default_relative)? {
        match disposition_for(&destination_root.join(default_relative), source_digest)? {
            None => return Ok((default_relative.to_path_buf(), DestinationDisposition::Copy)),
            Some(DestinationDisposition::Reuse) => {
                return Ok((
                    default_relative.to_path_buf(),
                    DestinationDisposition::Reuse,
                ));
            }
            Some(DestinationDisposition::Copy) => {}
        }
    }

    for prefix_length in (8..=source_digest.sha256.len()).step_by(4) {
        let candidate = with_hash_suffix(default_relative, &source_digest.sha256[..prefix_length])?;
        if taken(&candidate)? {
            continue;
        }
        match disposition_for(&destination_root.join(&candidate), source_digest)? {
            None => return Ok((candidate, DestinationDisposition::Copy)),
            Some(DestinationDisposition::Reuse) => {
                return Ok((candidate, DestinationDisposition::Reuse));
            }
            Some(DestinationDisposition::Copy) => {}
        }
    }
    Err(CoreError::DestinationUnavailable)
}

fn disposition_for(
    path: &Path,
    source_digest: &FileDigest,
) -> Result<Option<DestinationDisposition>, CoreError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(CoreError::CopyFailed(error)),
    };
    if !metadata.file_type().is_file() {
        return Err(CoreError::DestinationUnavailable);
    }
    if metadata.len() == source_digest.size {
        let existing_digest = hash_file(path)?;
        if existing_digest == *source_digest {
            return Ok(Some(DestinationDisposition::Reuse));
        }
    }
    Ok(Some(DestinationDisposition::Copy))
}

fn with_hash_suffix(path: &Path, hash_prefix: &str) -> Result<PathBuf, CoreError> {
    let parent = path.parent().ok_or(CoreError::InvalidRequest)?;
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or(CoreError::InvalidRequest)?;
    if let (Some(stem), Some(extension)) = (
        path.file_stem().and_then(|value| value.to_str()),
        path.extension().and_then(|value| value.to_str()),
    ) {
        Ok(parent.join(format!("{stem}-{hash_prefix}.{extension}")))
    } else {
        Ok(parent.join(format!("{file_name}-{hash_prefix}")))
    }
}

fn session_date(session: &Path) -> Result<time::Date, CoreError> {
    let name = session.to_str().ok_or(CoreError::InvalidRequest)?;
    let encoded = name.split('_').nth(2).ok_or(CoreError::InvalidRequest)?;
    let year = encoded
        .get(0..4)
        .and_then(|value| value.parse().ok())
        .ok_or(CoreError::InvalidRequest)?;
    let month = encoded
        .get(4..6)
        .and_then(|value| value.parse::<u8>().ok())
        .and_then(|value| time::Month::try_from(value).ok())
        .ok_or(CoreError::InvalidRequest)?;
    let day = encoded
        .get(6..8)
        .and_then(|value| value.parse().ok())
        .ok_or(CoreError::InvalidRequest)?;
    time::Date::from_calendar_date(year, month, day).map_err(|_| CoreError::InvalidRequest)
}

fn transmitter_name(transmitter: Transmitter) -> &'static str {
    match transmitter {
        Transmitter::Tx01 => "TX01",
        Transmitter::Tx02 => "TX02",
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;
    use time::macros::date;

    use crate::recording::ParsedRecordingName;

    use super::*;

    fn observed(file_name: &str, size: u64) -> RecordingObservation {
        RecordingObservation {
            relative_path: PathBuf::from(file_name),
            file_name: file_name.to_owned(),
            size,
            modified_nanos: 42,
            parsed_name: ParsedRecordingName {
                transmitter_hint: Some(Transmitter::Tx01),
                destination_date: date!(2026 - 08 - 09),
                used_fallback_date: false,
            },
        }
    }

    #[test]
    fn stores_all_transmitters_together_in_the_date_folder() {
        let source = tempdir().unwrap();
        let destination = tempdir().unwrap();
        let file_name = "TX01_MIC001_20260809_010203.wav";
        fs::write(source.path().join(file_name), b"audio").unwrap();

        let plan = plan_recording(
            source.path(),
            destination.path(),
            Transmitter::Tx01,
            observed(file_name, 5),
        )
        .unwrap();

        assert_eq!(plan.disposition, DestinationDisposition::Copy);
        assert_eq!(
            plan.relative_destination,
            Path::new("2026/2026-08-09").join(file_name)
        );
    }

    #[test]
    fn reuses_equal_content_and_suffixes_a_real_name_collision() {
        let source = tempdir().unwrap();
        let destination = tempdir().unwrap();
        let file_name = "TX01_MIC001_20260809_010203.wav";
        fs::write(source.path().join(file_name), b"source audio").unwrap();
        let destination_directory = destination.path().join("2026/2026-08-09");
        fs::create_dir_all(&destination_directory).unwrap();
        fs::write(destination_directory.join(file_name), b"different audio").unwrap();

        let collision = plan_recording(
            source.path(),
            destination.path(),
            Transmitter::Tx01,
            observed(file_name, 12),
        )
        .unwrap();
        assert_eq!(collision.disposition, DestinationDisposition::Copy);
        assert_ne!(
            collision.relative_destination.file_name().unwrap(),
            file_name
        );
        assert!(
            collision
                .relative_destination
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .starts_with("TX01_MIC001_20260809_010203-")
        );

        fs::write(
            destination.path().join(&collision.relative_destination),
            b"source audio",
        )
        .unwrap();
        let reused = plan_recording(
            source.path(),
            destination.path(),
            Transmitter::Tx01,
            observed(file_name, 12),
        )
        .unwrap();
        assert_eq!(reused.disposition, DestinationDisposition::Reuse);
        assert_eq!(reused.relative_destination, collision.relative_destination);
    }

    #[test]
    fn capacity_keeps_the_whole_reserve_and_rejects_overflow() {
        assert!(capacity_is_sufficient(110, 10, 100));
        assert!(!capacity_is_sufficient(109, 10, 100));
        assert!(!capacity_is_sufficient(u64::MAX, u64::MAX, 1));
    }

    #[test]
    fn rejects_a_file_name_that_does_not_match_the_scanned_relative_path() {
        let source = tempdir().unwrap();
        let destination = tempdir().unwrap();
        let file_name = "TX01_MIC001_20260809_010203.wav";
        fs::write(source.path().join(file_name), b"audio").unwrap();
        let mut candidate = observed(file_name, 5);
        candidate.file_name = "../../escape.wav".to_owned();

        assert!(matches!(
            plan_recording(
                source.path(),
                destination.path(),
                Transmitter::Tx01,
                candidate
            ),
            Err(CoreError::InvalidRequest)
        ));
    }
}
