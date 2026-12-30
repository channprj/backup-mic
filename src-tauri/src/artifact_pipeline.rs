use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io,
    io::Write,
    path::{Path, PathBuf},
};

use backup_core::{
    artifact::{
        ConversionStatus, OutputFormat, VerifiedArtifact, is_header_only_wave,
        validate_m4a_artifact,
    },
    backup::CancellationToken,
    deletion::TrashAdapter,
    destination::{ArchivedCopy, PathTaken, find_archived_copy},
    error::CoreError,
    filesystem::{is_safe_relative_path, modified_nanos},
    hash::{hash_file, hash_file_checked, hold_uncached},
    ledger::{Ledger, VerifiedRecording},
    source::SourceId,
    state::CurrentStage,
};
use parking_lot::Mutex;
use tempfile::TempPath;
use uuid::Uuid;

use crate::platform::macos::audio::AudioTools;

pub struct M4aPublishResult {
    pub recording: VerifiedRecording,
    pub superseded_wav: PathBuf,
}

pub struct PreparedM4aArtifact {
    pub recording: VerifiedRecording,
    pub superseded_wav_relative_path: PathBuf,
    pub superseded_wav_size: u64,
    pub superseded_wav_sha256: String,
    recovery_marker: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupersededWavRetirementReport {
    pub moved_to_trash: u64,
    pub already_absent: u64,
}

/// Moves each WAV its verified M4A replaced to the Trash. One whose M4A is gone, or which is in an
/// earlier backup folder that cannot be read now, waits.
///
/// The ledger is locked only around its own calls. Hashing a whole recording under the lock would
/// hang every settings command that needs the ledger.
pub fn retire_superseded_wavs_for_source(
    destination_root: &Path,
    ledger: &Mutex<Ledger>,
    source_id: &SourceId,
    tools: &dyn AudioTools,
    trash: &dyn TrashAdapter,
    cancellation: &CancellationToken,
) -> Result<SupersededWavRetirementReport, CoreError> {
    cancellation.check()?;
    let pending = ledger
        .lock()
        .pending_superseded_wavs()?
        .into_iter()
        .filter(|evidence| evidence.source_id == *source_id)
        .collect::<Vec<_>>();
    let mut evidence_by_path = HashMap::new();
    for evidence in &pending {
        if evidence_by_path
            .insert(
                (
                    evidence.archive_root.clone(),
                    evidence.relative_path.clone(),
                ),
                (evidence.byte_count, evidence.sha256.clone()),
            )
            .is_some_and(|previous| previous != (evidence.byte_count, evidence.sha256.clone()))
        {
            return Err(CoreError::LedgerCorrupt);
        }
    }

    let mut report = SupersededWavRetirementReport {
        moved_to_trash: 0,
        already_absent: 0,
    };
    for evidence in pending {
        cancellation.check()?;
        let recording = ledger
            .lock()
            .verified_recording(&evidence.recording_id)?
            .ok_or(CoreError::LedgerCorrupt)?;
        let ArchivedCopy::Present(root) = find_archived_copy(
            destination_root,
            evidence.archive_root.as_deref(),
            &recording.artifact.relative_path,
        )?
        else {
            continue;
        };
        let canonical_root =
            fs::canonicalize(root).map_err(|_| CoreError::DestinationUnavailable)?;
        let wav_path = canonical_root.join(&evidence.relative_path);
        let metadata = match fs::symlink_metadata(&wav_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                ledger
                    .lock()
                    .mark_superseded_wav_absent_after_conversion(&evidence.recording_id)?;
                report.already_absent = report.already_absent.saturating_add(1);
                continue;
            }
            Err(error) => return Err(CoreError::CopyFailed(error)),
        };
        if recording.source_id != *source_id
            || recording.artifact.format != OutputFormat::M4a
            || recording.conversion_status != ConversionStatus::Complete
            || recording.artifact.audio.is_none()
        {
            return Err(CoreError::LedgerCorrupt);
        }
        let artifact_audio = verify_recorded_m4a(&canonical_root, &recording, tools)?;
        if !metadata.file_type().is_file()
            || metadata.file_type().is_symlink()
            || metadata.len() != evidence.byte_count
        {
            return Err(CoreError::HashMismatch);
        }
        let canonical_wav =
            fs::canonicalize(&wav_path).map_err(|_| CoreError::DestinationUnavailable)?;
        if !canonical_wav.starts_with(&canonical_root) {
            return Err(CoreError::DestinationUnavailable);
        }
        let source_audio = tools.inspect(&canonical_wav)?;
        let verified = validate_m4a_artifact(&source_audio, &artifact_audio)?;
        if recording.artifact.audio.as_ref() != Some(&verified) {
            return Err(CoreError::ArtifactInvalid);
        }
        cancellation.check()?;
        let wav_digest = hash_file(&canonical_wav)?;
        if wav_digest.size != evidence.byte_count || wav_digest.sha256 != evidence.sha256 {
            return Err(CoreError::HashMismatch);
        }
        trash.move_to_trash(&canonical_wav)?;
        ledger
            .lock()
            .mark_superseded_wav_moved_to_trash(&evidence.recording_id)?;
        report.moved_to_trash = report.moved_to_trash.saturating_add(1);
    }
    Ok(report)
}

fn verify_recorded_m4a(
    canonical_root: &Path,
    recording: &VerifiedRecording,
    tools: &dyn AudioTools,
) -> Result<backup_core::artifact::AudioDescription, CoreError> {
    let expected = recording
        .artifact
        .audio
        .as_ref()
        .ok_or(CoreError::LedgerCorrupt)?;
    let artifact_path = resolve_regular(canonical_root, &recording.artifact.relative_path)?;
    let artifact_digest = hash_file(&artifact_path)?;
    if artifact_digest.size != recording.artifact.byte_count
        || artifact_digest.sha256 != recording.artifact.sha256
    {
        return Err(CoreError::HashMismatch);
    }
    let inspected = tools.inspect(&artifact_path)?;
    let declared_total = inspected
        .valid_frames
        .checked_add(inspected.priming_frames)
        .and_then(|frames| frames.checked_add(inspected.remainder_frames));
    if inspected.container != "m4af"
        || inspected.codec != expected.codec
        || inspected.sample_rate_hz != expected.sample_rate_hz
        || inspected.channels != expected.channel_count
        || inspected.valid_frames != expected.valid_frames
        || inspected.duration_micros != expected.duration_micros
        || inspected.audio_bytes == 0
        || inspected.packets == 0
        || inspected.frames_per_packet == 0
        || declared_total != Some(inspected.total_frames)
    {
        return Err(CoreError::ArtifactInvalid);
    }
    Ok(inspected)
}

pub fn order_conversion_cohort(
    mut recordings: Vec<VerifiedRecording>,
) -> Result<Vec<VerifiedRecording>, CoreError> {
    if recordings.is_empty()
        || recordings.iter().any(|recording| recording.id.is_empty())
        || recordings
            .iter()
            .map(|recording| recording.id.as_str())
            .collect::<HashSet<_>>()
            .len()
            != recordings.len()
    {
        return Err(CoreError::InvalidRequest);
    }
    recordings.sort_by(|left, right| {
        left.artifact
            .relative_path
            .cmp(&right.artifact.relative_path)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(recordings)
}

pub fn publish_m4a(
    destination_root: &Path,
    wav: &VerifiedRecording,
    ledger: &mut Ledger,
    tools: &dyn AudioTools,
    cancellation: &CancellationToken,
    observer: &mut dyn FnMut(CurrentStage),
) -> Result<M4aPublishResult, CoreError> {
    let prepared = prepare_m4a(
        destination_root,
        wav,
        &|path| ledger.relative_path_is_taken(path, Some(&wav.id)),
        tools,
        cancellation,
        observer,
    )?;
    ledger.replace_verified_artifact_with_superseded_wav(
        &prepared.recording,
        &prepared.superseded_wav_relative_path,
        prepared.superseded_wav_size,
        &prepared.superseded_wav_sha256,
    )?;
    finalize_prepared_m4a(&prepared)?;
    Ok(M4aPublishResult {
        recording: prepared.recording,
        superseded_wav: prepared.superseded_wav_relative_path,
    })
}

pub fn prove_header_only_wav(
    destination_root: &Path,
    wav: &VerifiedRecording,
    tools: &dyn AudioTools,
) -> Result<bool, CoreError> {
    if wav.artifact.format != OutputFormat::Wav
        || wav.conversion_status != ConversionStatus::NotRequired
        || wav.artifact.audio.is_some()
        || wav.source_size != wav.artifact.byte_count
        || wav.source_sha256 != wav.artifact.sha256
        || !is_safe_relative_path(&wav.artifact.relative_path)
    {
        return Ok(false);
    }
    let canonical_root =
        fs::canonicalize(destination_root).map_err(|_| CoreError::DestinationUnavailable)?;
    let wav_path = resolve_regular(&canonical_root, &wav.artifact.relative_path)?;
    let source_audio = tools.inspect(&wav_path)?;
    if !is_header_only_wave(&source_audio) {
        return Ok(false);
    }
    let digest = hash_file(&wav_path)?;
    if digest.size != wav.artifact.byte_count || digest.sha256 != wav.artifact.sha256 {
        return Err(CoreError::HashMismatch);
    }
    Ok(true)
}

/// Converts a WAV beside it. `destination_root` is the folder the WAV is in.
pub fn prepare_m4a(
    destination_root: &Path,
    wav: &VerifiedRecording,
    taken: PathTaken<'_>,
    tools: &dyn AudioTools,
    cancellation: &CancellationToken,
    observer: &mut dyn FnMut(CurrentStage),
) -> Result<PreparedM4aArtifact, CoreError> {
    cancellation.check()?;
    if wav.artifact.format != OutputFormat::Wav
        || wav.conversion_status != ConversionStatus::NotRequired
        || !is_safe_relative_path(&wav.artifact.relative_path)
    {
        return Err(CoreError::InvalidRequest);
    }
    let canonical_root =
        fs::canonicalize(destination_root).map_err(|_| CoreError::DestinationUnavailable)?;
    let wav_path = resolve_regular(&canonical_root, &wav.artifact.relative_path)?;
    let wav_digest = hash_file(&wav_path)?;
    if wav_digest.size != wav.artifact.byte_count
        || wav_digest.sha256 != wav.artifact.sha256
        || wav.source_size != wav.artifact.byte_count
        || wav.source_sha256 != wav.artifact.sha256
    {
        return Err(CoreError::HashMismatch);
    }
    let source_audio = tools.inspect(&wav_path)?;
    let default_relative = wav.artifact.relative_path.with_extension("m4a");
    if !taken(&default_relative)?
        && let Some(recovered) = recover_finalized_m4a(
            &canonical_root,
            &default_relative,
            wav,
            &source_audio,
            tools,
            cancellation,
            observer,
        )?
    {
        return Ok(recovered);
    }
    let final_relative = choose_m4a_relative(
        &canonical_root,
        &wav.artifact.relative_path,
        &wav.source_sha256,
        taken,
    )?;
    let final_path = canonical_root.join(&final_relative);
    let parent = final_path
        .parent()
        .ok_or(CoreError::DestinationUnavailable)?;
    let stem = final_path
        .file_stem()
        .and_then(|value| value.to_str())
        .ok_or(CoreError::InvalidRequest)?;
    let part_path = parent.join(format!(".{stem}.m4a.part-{}", Uuid::new_v4()));

    observer(CurrentStage::Conversion);
    cancellation.check()?;
    let _uncached = hold_uncached(&wav_path)?;
    if let Err(error) = tools.convert_aac_lc_128k(&wav_path, &part_path, cancellation) {
        cleanup_owned_part(&part_path);
        return Err(error);
    }
    let part = TempPath::try_from_path(part_path).map_err(CoreError::CopyFailed)?;
    fs::File::open(&part)
        .and_then(|file| file.sync_all())
        .map_err(CoreError::SyncFailed)?;

    observer(CurrentStage::ArtifactVerification);
    cancellation.check()?;
    let converted_audio = tools.inspect(&part)?;
    let verified_audio = validate_m4a_artifact(&source_audio, &converted_audio)?;
    let artifact_digest = hash_file(&part)?;
    let marker_path = create_recovery_marker(
        parent,
        &final_path,
        &wav.source_sha256,
        &artifact_digest.sha256,
        artifact_digest.size,
    )?;
    match part.persist_noclobber(&final_path) {
        Ok(()) => {}
        Err(error) => {
            cleanup_recovery_marker(&marker_path, parent)?;
            return Err(CoreError::CopyFailed(error.error));
        }
    }
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(CoreError::SyncFailed)?;

    let mut recording = wav.clone();
    recording.artifact = VerifiedArtifact {
        relative_path: final_relative,
        format: OutputFormat::M4a,
        byte_count: artifact_digest.size,
        sha256: artifact_digest.sha256,
        audio: Some(verified_audio),
    };
    recording.conversion_status = ConversionStatus::Complete;
    recording.conversion_error_code = None;
    Ok(PreparedM4aArtifact {
        recording,
        superseded_wav_relative_path: wav.artifact.relative_path.clone(),
        superseded_wav_size: wav.artifact.byte_count,
        superseded_wav_sha256: wav.artifact.sha256.clone(),
        recovery_marker: Some(marker_path),
    })
}

pub fn finalize_prepared_m4a(prepared: &PreparedM4aArtifact) -> Result<(), CoreError> {
    let Some(marker_path) = &prepared.recovery_marker else {
        return Ok(());
    };
    let parent = marker_path
        .parent()
        .ok_or(CoreError::DestinationUnavailable)?;
    cleanup_recovery_marker(marker_path, parent)
}

#[allow(clippy::too_many_arguments)]
fn recover_finalized_m4a(
    destination_root: &Path,
    final_relative: &Path,
    wav: &VerifiedRecording,
    source_audio: &backup_core::artifact::AudioDescription,
    tools: &dyn AudioTools,
    cancellation: &CancellationToken,
    observer: &mut dyn FnMut(CurrentStage),
) -> Result<Option<PreparedM4aArtifact>, CoreError> {
    let final_path = destination_root.join(final_relative);
    let parent = final_path
        .parent()
        .ok_or(CoreError::DestinationUnavailable)?;
    let markers = recovery_markers(parent, &final_path)?;
    if markers.len() > 1 {
        return Err(CoreError::ArtifactInvalid);
    }
    let Some(marker_path) = markers.into_iter().next() else {
        return Ok(None);
    };
    if !final_path.exists() {
        cleanup_recovery_marker(&marker_path, parent)?;
        return Ok(None);
    }
    cancellation.check()?;
    let marker = read_recovery_marker(&marker_path)?;
    if marker.source_sha256 != wav.source_sha256 {
        return Err(CoreError::ArtifactInvalid);
    }
    let recovered_path = resolve_regular(destination_root, final_relative)?;
    let digest = hash_file(&recovered_path)?;
    if digest.size != marker.artifact_bytes || digest.sha256 != marker.artifact_sha256 {
        return Err(CoreError::ArtifactInvalid);
    }
    observer(CurrentStage::ArtifactVerification);
    let artifact_audio = tools.inspect(&recovered_path)?;
    let verified_audio = validate_m4a_artifact(source_audio, &artifact_audio)?;
    let mut recording = wav.clone();
    recording.artifact = VerifiedArtifact {
        relative_path: final_relative.to_path_buf(),
        format: OutputFormat::M4a,
        byte_count: digest.size,
        sha256: digest.sha256,
        audio: Some(verified_audio),
    };
    recording.conversion_status = ConversionStatus::Complete;
    recording.conversion_error_code = None;
    Ok(Some(PreparedM4aArtifact {
        recording,
        superseded_wav_relative_path: wav.artifact.relative_path.clone(),
        superseded_wav_size: wav.artifact.byte_count,
        superseded_wav_sha256: wav.artifact.sha256.clone(),
        recovery_marker: Some(marker_path),
    }))
}

struct RecoveryMarker {
    source_sha256: String,
    artifact_sha256: String,
    artifact_bytes: u64,
}

fn create_recovery_marker(
    parent: &Path,
    final_path: &Path,
    source_sha256: &str,
    artifact_sha256: &str,
    artifact_bytes: u64,
) -> Result<PathBuf, CoreError> {
    let file_name = final_path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or(CoreError::InvalidRequest)?;
    let marker_path = parent.join(format!(".{file_name}.recovery-{}", Uuid::new_v4()));
    let mut marker = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker_path)
        .map_err(CoreError::CopyFailed)?;
    write!(
        marker,
        "v1\nsource_sha256={source_sha256}\nartifact_sha256={artifact_sha256}\nartifact_bytes={artifact_bytes}\n"
    )
    .map_err(CoreError::CopyFailed)?;
    marker.sync_all().map_err(CoreError::SyncFailed)?;
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(CoreError::SyncFailed)?;
    Ok(marker_path)
}

fn recovery_markers(parent: &Path, final_path: &Path) -> Result<Vec<PathBuf>, CoreError> {
    let file_name = final_path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or(CoreError::InvalidRequest)?;
    let prefix = format!(".{file_name}.recovery-");
    let mut markers = Vec::new();
    for entry in fs::read_dir(parent).map_err(CoreError::CopyFailed)? {
        let entry = entry.map_err(CoreError::CopyFailed)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(id) = name.strip_prefix(&prefix) else {
            continue;
        };
        if Uuid::parse_str(id).is_ok() {
            let metadata = entry.metadata().map_err(CoreError::CopyFailed)?;
            if !metadata.is_file()
                || entry
                    .file_type()
                    .map_err(CoreError::CopyFailed)?
                    .is_symlink()
            {
                return Err(CoreError::ArtifactInvalid);
            }
            markers.push(entry.path());
        }
    }
    Ok(markers)
}

fn read_recovery_marker(path: &Path) -> Result<RecoveryMarker, CoreError> {
    let contents = fs::read_to_string(path).map_err(CoreError::CopyFailed)?;
    if contents.len() > 512 {
        return Err(CoreError::ArtifactInvalid);
    }
    let mut lines = contents.lines();
    if lines.next() != Some("v1") {
        return Err(CoreError::ArtifactInvalid);
    }
    let source_sha256 = lines
        .next()
        .and_then(|line| line.strip_prefix("source_sha256="))
        .filter(|value| is_sha256(value))
        .ok_or(CoreError::ArtifactInvalid)?
        .to_owned();
    let artifact_sha256 = lines
        .next()
        .and_then(|line| line.strip_prefix("artifact_sha256="))
        .filter(|value| is_sha256(value))
        .ok_or(CoreError::ArtifactInvalid)?
        .to_owned();
    let artifact_bytes = lines
        .next()
        .and_then(|line| line.strip_prefix("artifact_bytes="))
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .ok_or(CoreError::ArtifactInvalid)?;
    if lines.next().is_some() {
        return Err(CoreError::ArtifactInvalid);
    }
    Ok(RecoveryMarker {
        source_sha256,
        artifact_sha256,
        artifact_bytes,
    })
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn cleanup_recovery_marker(path: &Path, parent: &Path) -> Result<(), CoreError> {
    fs::remove_file(path).map_err(CoreError::CopyFailed)?;
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(CoreError::SyncFailed)
}

pub fn verify_published_artifact(
    destination_root: &Path,
    live_source_wav: &Path,
    recording: &VerifiedRecording,
    tools: &dyn AudioTools,
    cancellation: &CancellationToken,
) -> Result<(), CoreError> {
    verify_published_artifact_observed(
        destination_root,
        live_source_wav,
        recording,
        tools,
        cancellation,
        &mut |_| {},
    )
}

pub fn verify_published_artifact_observed(
    destination_root: &Path,
    live_source_wav: &Path,
    recording: &VerifiedRecording,
    tools: &dyn AudioTools,
    cancellation: &CancellationToken,
    observer: &mut dyn FnMut(u64),
) -> Result<(), CoreError> {
    let mut on_bytes = |bytes| {
        cancellation.check()?;
        observer(bytes);
        Ok(())
    };
    cancellation.check()?;
    verify_source_metadata(live_source_wav, recording)?;
    let source_digest = hash_file_checked(live_source_wav, &mut on_bytes)?;
    verify_source_metadata(live_source_wav, recording)?;
    if source_digest.size != recording.source_size
        || source_digest.sha256 != recording.source_sha256
    {
        return Err(CoreError::SourceChanged);
    }
    let canonical_root =
        fs::canonicalize(destination_root).map_err(|_| CoreError::DestinationUnavailable)?;
    let artifact_path = resolve_regular(&canonical_root, &recording.artifact.relative_path)?;
    let artifact_digest = hash_file_checked(&artifact_path, &mut on_bytes)?;
    if artifact_digest.size != recording.artifact.byte_count
        || artifact_digest.sha256 != recording.artifact.sha256
    {
        return Err(CoreError::HashMismatch);
    }
    match recording.artifact.format {
        OutputFormat::Wav => {
            if source_digest != artifact_digest {
                return Err(CoreError::HashMismatch);
            }
        }
        OutputFormat::M4a => {
            let source_audio = tools.inspect(live_source_wav)?;
            let artifact_audio = tools.inspect(&artifact_path)?;
            let verified = validate_m4a_artifact(&source_audio, &artifact_audio)?;
            if recording.artifact.audio.as_ref() != Some(&verified) {
                return Err(CoreError::ArtifactInvalid);
            }
        }
    }
    cancellation.check()
}

fn verify_source_metadata(
    live_source_wav: &Path,
    recording: &VerifiedRecording,
) -> Result<(), CoreError> {
    let metadata = fs::symlink_metadata(live_source_wav).map_err(|_| CoreError::SourceChanged)?;
    if !metadata.file_type().is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() != recording.source_size
        || modified_nanos(&metadata).map_err(|_| CoreError::SourceChanged)?
            != recording.source_mtime_ns
    {
        return Err(CoreError::SourceChanged);
    }
    Ok(())
}

fn choose_m4a_relative(
    destination_root: &Path,
    wav_relative: &Path,
    source_sha256: &str,
    taken: PathTaken<'_>,
) -> Result<PathBuf, CoreError> {
    let is_free = |candidate: &Path| {
        Ok::<_, CoreError>(!taken(candidate)? && !destination_root.join(candidate).exists())
    };
    let default = wav_relative.with_extension("m4a");
    if is_free(&default)? {
        return Ok(default);
    }
    let parent = default.parent().ok_or(CoreError::InvalidRequest)?;
    let stem = default
        .file_stem()
        .and_then(|value| value.to_str())
        .ok_or(CoreError::InvalidRequest)?;
    for prefix_length in (8..=source_sha256.len()).step_by(4) {
        let candidate = parent.join(format!("{stem}-{}.m4a", &source_sha256[..prefix_length]));
        if is_free(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(CoreError::DestinationUnavailable)
}

fn resolve_regular(root: &Path, relative: &Path) -> Result<PathBuf, CoreError> {
    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path).map_err(|_| CoreError::DestinationUnavailable)?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return Err(CoreError::DestinationUnavailable);
    }
    let canonical = fs::canonicalize(path).map_err(|_| CoreError::DestinationUnavailable)?;
    if !canonical.starts_with(root) {
        return Err(CoreError::DestinationUnavailable);
    }
    Ok(canonical)
}

fn cleanup_owned_part(path: &Path) {
    if path
        .file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.starts_with('.') && value.contains(".m4a.part-"))
    {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use backup_core::artifact::{AudioDescription, RetirementStatus};
    use backup_core::source::SourceId;

    use super::{
        AudioTools, ConversionStatus, CoreError, OutputFormat, VerifiedArtifact, VerifiedRecording,
        hash_file, prove_header_only_wav,
    };

    struct FixedAudio(AudioDescription);

    impl AudioTools for FixedAudio {
        fn inspect(&self, _path: &std::path::Path) -> Result<AudioDescription, CoreError> {
            Ok(self.0.clone())
        }

        fn convert_aac_lc_128k(
            &self,
            _input: &std::path::Path,
            _output: &std::path::Path,
            _cancellation: &backup_core::backup::CancellationToken,
        ) -> Result<(), CoreError> {
            Err(CoreError::InvalidRequest)
        }
    }

    fn header_only() -> AudioDescription {
        AudioDescription {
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
        }
    }

    fn wav_on_disk(root: &std::path::Path) -> VerifiedRecording {
        let relative = std::path::Path::new("dji/2026/10/20/empty.wav");
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"header").unwrap();
        let digest = hash_file(&path).unwrap();
        VerifiedRecording {
            id: "empty".to_owned(),
            source_id: SourceId::new(),
            source_relative_path: "TX_MIC001_20261015_154457/TX01_MIC035.wav".into(),
            source_size: digest.size,
            source_mtime_ns: 1,
            source_sha256: digest.sha256.clone(),
            artifact: VerifiedArtifact {
                relative_path: relative.to_path_buf(),
                format: OutputFormat::Wav,
                byte_count: digest.size,
                sha256: digest.sha256,
                audio: None,
            },
            conversion_status: ConversionStatus::NotRequired,
            conversion_error_code: None,
            retirement_status: RetirementStatus::Present,
            retired_session_relative_path: None,
            verified_at: "2026-10-20T16:13:42Z".to_owned(),
            backup_run_id: "run".to_owned(),
            archive_root: None,
        }
    }

    #[test]
    fn a_header_only_wav_is_proven_only_when_its_hash_matches() {
        let root = tempfile::tempdir().unwrap();
        let recording = wav_on_disk(root.path());
        assert!(
            prove_header_only_wav(root.path(), &recording, &FixedAudio(header_only())).unwrap()
        );

        let mut mismatched = recording.clone();
        let wrong = "b".repeat(64);
        mismatched.artifact.sha256.clone_from(&wrong);
        mismatched.source_sha256 = wrong;
        assert!(matches!(
            prove_header_only_wav(root.path(), &mismatched, &FixedAudio(header_only())),
            Err(CoreError::HashMismatch)
        ));

        let mut audible = header_only();
        audible.audio_bytes = 4;
        audible.packets = 1;
        audible.valid_frames = 1;
        audible.total_frames = 1;
        audible.duration_micros = 1;
        assert!(!prove_header_only_wav(root.path(), &recording, &FixedAudio(audible)).unwrap());
    }
}
