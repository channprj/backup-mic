//! Turning a mounted recorder into the exact set of copies a run will attempt.

use std::collections::BTreeSet;

use backup_core::additional_file::VerifiedAdditionalFile;
use backup_core::artifact::{OutputFormat, VerifiedArtifact};
use backup_core::backup::{ensure_capacity, progress_for_plans};
use backup_core::batch::{BatchItemKey, CopyBarrier};
use backup_core::destination::{
    AdditionalFilePlan, ArchivedCopy, DestinationDisposition, DestinationPlan, RuleDestinationPlan,
    find_archived_copy, plan_rule_file_from_metadata,
};
use backup_core::error::CoreError;
use backup_core::ledger::VerifiedRecording;
use backup_core::recording::{
    AdditionalFileObservation, ParsedRecordingName, RecordingObservation,
};
use backup_core::rule::BackupRule;
use backup_core::rule_scanner::{RuleFileObservation, RuleScanResult, SelectedFileKind};
use backup_core::source::{MountedSourceAuthority, SourceId};
use backup_core::state::Progress;

use crate::app_state::AppState;
use crate::platform::macos::folder::check_write_access;
use crate::rule_runtime::MatchedSource;

pub(super) struct PreparedRuleRecording {
    pub(super) plan: DestinationPlan,
    /// The backup it already has, in whichever folder. None when that is gone.
    pub(super) existing: Option<VerifiedRecording>,
    /// The ledger has a row whose file is gone, so a new copy takes its place.
    pub(super) replaces_row: bool,
}

pub(super) struct PreparedCompanion {
    pub(super) plan: AdditionalFilePlan,
    pub(super) existing: Option<VerifiedAdditionalFile>,
    pub(super) replaces_row: bool,
}

pub(super) struct PreparedSource {
    pub(super) source_id: SourceId,
    pub(super) authority: MountedSourceAuthority,
    pub(super) rule: BackupRule,
    pub(super) source_root: std::path::PathBuf,
    pub(super) scan: RuleScanResult,
    pub(super) recording_plans: Vec<PreparedRuleRecording>,
    pub(super) companion_plans: Vec<PreparedCompanion>,
    /// Files backed up in an earlier folder that cannot be read now. They are not copied again,
    /// and not verified either, so nothing on this recorder may go to the Trash.
    pub(super) away_files: usize,
    pub(super) copy_barrier: CopyBarrier,
    pub(super) required_copy_bytes: u64,
    pub(super) required_capacity_bytes: u64,
    /// All the work ahead, with none of it done.
    pub(super) planned: Progress,
}

pub(super) fn prepare_matched_source(
    state: &AppState,
    matched: MatchedSource,
    scan: RuleScanResult,
    destination: &std::path::Path,
    destination_generation: u64,
    preferences: backup_core::batch::FrozenPreferences,
    cancellation: &backup_core::backup::CancellationToken,
) -> Result<PreparedSource, CoreError> {
    let source_root = matched.authority.descriptor.mount_root.clone();
    cancellation.check()?;
    if !state.destination_snapshot_is_current(destination, destination_generation) {
        return Err(CoreError::DestinationUnavailable);
    }
    if !state.source_authority_is_current(&matched.authority) {
        return Err(CoreError::DeviceRemoved);
    }
    if !scan.files.is_empty() {
        state
            .ledger
            .lock()
            .lock_rule_archive_directory(&matched.rule.id, &matched.rule.archive_directory_name)?;
    }
    let mut recording_plans = Vec::new();
    let mut companion_plans = Vec::new();
    let mut away_files = 0_usize;
    let mut expected = BTreeSet::new();
    let reserve = state.free_space_reserve_bytes();

    for observation in scan.files.iter().cloned() {
        match observation.kind {
            SelectedFileKind::RecordingWav => {
                let existing = state
                    .ledger
                    .lock()
                    .verified_recording_candidate_for_source(
                        &matched.authority.source.id,
                        &observation.relative_path,
                        observation.size,
                        observation.modified_nanos,
                    )?;
                let copy = match &existing {
                    None => ArchivedCopy::Missing,
                    Some(existing)
                        if preferences.m4a_conversion
                            && existing.artifact.format == OutputFormat::Wav
                            && existing.conversion_error_code.is_none() =>
                    {
                        find_convertible_wav(destination, existing, reserve)?
                    }
                    Some(existing) => find_archived_copy(
                        destination,
                        existing.archive_root.as_deref(),
                        &existing.artifact.relative_path,
                    )?,
                };
                let planned = plan_backup(
                    state,
                    &matched,
                    destination,
                    observation,
                    &copy,
                    existing.as_ref().map(|existing| {
                        (
                            existing.id.as_str(),
                            &existing.artifact,
                            existing.source_sha256.as_str(),
                        )
                    }),
                )?;
                let Some(planned) = planned else {
                    away_files += 1;
                    continue;
                };
                expected.insert(BatchItemKey::Recording {
                    source_id: matched.authority.source.id.clone(),
                    relative_path: planned.source.relative_path.clone(),
                });
                recording_plans.push(PreparedRuleRecording {
                    plan: destination_plan_from_rule(planned),
                    replaces_row: existing.is_some() && copy == ArchivedCopy::Missing,
                    existing: existing.filter(|_| copy != ArchivedCopy::Missing),
                });
            }
            SelectedFileKind::Companion => {
                let existing = state
                    .ledger
                    .lock()
                    .verified_additional_file_candidate_for_source(
                        &matched.authority.source.id,
                        &observation.relative_path,
                        observation.size,
                        observation.modified_nanos,
                    )?;
                let copy = match &existing {
                    None => ArchivedCopy::Missing,
                    Some(existing) => find_archived_copy(
                        destination,
                        existing.archive_root.as_deref(),
                        &existing.artifact_relative_path,
                    )?,
                };
                let existing_artifact =
                    existing
                        .as_ref()
                        .map(|existing| backup_core::artifact::VerifiedArtifact {
                            relative_path: existing.artifact_relative_path.clone(),
                            format: OutputFormat::Wav,
                            byte_count: existing.artifact_size,
                            sha256: existing.artifact_sha256.clone(),
                            audio: None,
                        });
                let planned = plan_backup(
                    state,
                    &matched,
                    destination,
                    observation,
                    &copy,
                    existing.as_ref().zip(existing_artifact.as_ref()).map(
                        |(existing, artifact)| {
                            (
                                existing.id.as_str(),
                                artifact,
                                existing.source_sha256.as_str(),
                            )
                        },
                    ),
                )?;
                let Some(planned) = planned else {
                    away_files += 1;
                    continue;
                };
                expected.insert(BatchItemKey::Additional {
                    source_id: matched.authority.source.id.clone(),
                    relative_path: planned.source.relative_path.clone(),
                });
                companion_plans.push(PreparedCompanion {
                    plan: additional_plan_from_rule(planned),
                    replaces_row: existing.is_some() && copy == ArchivedCopy::Missing,
                    existing: existing.filter(|_| copy != ArchivedCopy::Missing),
                });
            }
        }
    }
    let required_copy_bytes = recording_plans
        .iter()
        .filter(|prepared| prepared.plan.disposition == DestinationDisposition::Copy)
        .map(|prepared| prepared.plan.source.size)
        .chain(
            companion_plans
                .iter()
                .filter(|prepared| prepared.plan.disposition == DestinationDisposition::Copy)
                .map(|prepared| prepared.plan.source.size),
        )
        .try_fold(0_u64, |total, bytes| {
            total.checked_add(bytes).ok_or(CoreError::InvalidRequest)
        })?;
    let mut conversion_bytes = 0_u64;
    let mut required_capacity_bytes = required_copy_bytes;
    if preferences.m4a_conversion {
        let historical = state
            .ledger
            .lock()
            .historical_wav_recordings_for_source(&matched.authority.source.id)?;
        let mut waiting = Vec::new();
        for recording in historical {
            if matches!(
                find_convertible_wav(destination, &recording, reserve)?,
                ArchivedCopy::Present(_)
            ) {
                waiting.push((
                    recording.artifact.byte_count,
                    recording.archive_root.is_none(),
                ));
            }
        }
        waiting.extend(
            recording_plans
                .iter()
                .filter(|prepared| prepared.existing.is_none())
                .map(|prepared| (prepared.plan.source.size, true)),
        );
        for (bytes, in_current_folder) in waiting {
            conversion_bytes = conversion_bytes
                .checked_add(bytes)
                .ok_or(CoreError::InvalidRequest)?;
            if in_current_folder {
                required_capacity_bytes = required_capacity_bytes
                    .checked_add(bytes)
                    .ok_or(CoreError::InvalidRequest)?;
            }
        }
    }
    let planned = planned_progress(
        &recording_plans,
        &companion_plans,
        required_copy_bytes,
        conversion_bytes,
    )?;
    Ok(PreparedSource {
        source_id: matched.authority.source.id.clone(),
        authority: matched.authority,
        rule: matched.rule,
        source_root,
        scan,
        recording_plans,
        companion_plans,
        away_files,
        copy_barrier: CopyBarrier::new(expected)?,
        required_copy_bytes,
        required_capacity_bytes,
        planned,
    })
}

/// Plans one file by where its earlier copy is. None when that copy is away, and the file stays as
/// it is. `row` is the ledger's id, artifact and source hash for it.
fn plan_backup(
    state: &AppState,
    matched: &MatchedSource,
    destination: &std::path::Path,
    observation: RuleFileObservation,
    copy: &ArchivedCopy,
    row: Option<(&str, &VerifiedArtifact, &str)>,
) -> Result<Option<RuleDestinationPlan>, CoreError> {
    let root = match copy {
        ArchivedCopy::Present(root) => root.as_path(),
        ArchivedCopy::Missing => destination,
        ArchivedCopy::Away => return Ok(None),
    };
    let mut planned = plan_rule_file_from_metadata(
        &matched.authority.descriptor.mount_root,
        root,
        &matched.rule,
        &matched.authority.source.id,
        observation,
        row.filter(|_| *copy != ArchivedCopy::Missing)
            .map(|(_, artifact, source_sha256)| (artifact, source_sha256)),
        &|path| {
            state
                .ledger
                .lock()
                .relative_path_is_taken(path, row.map(|(id, _, _)| id))
        },
    )?;
    // The row is found by this hash again, so the new copy must match it.
    if let Some((_, _, source_sha256)) = row {
        planned.source_sha256 = Some(source_sha256.to_owned());
    }
    Ok(Some(planned))
}

/// Where a WAV that waits for conversion is. One in an earlier folder that has no room for the M4A
/// beside it or cannot be written is left alone, as if that folder were away: a full or locked disk
/// is a reason to have changed folders, and must not fail every later backup.
pub(super) fn find_convertible_wav(
    destination: &std::path::Path,
    recording: &VerifiedRecording,
    reserve_bytes: u64,
) -> Result<ArchivedCopy, CoreError> {
    let copy = find_archived_copy(
        destination,
        recording.archive_root.as_deref(),
        &recording.artifact.relative_path,
    )?;
    Ok(match &copy {
        ArchivedCopy::Present(root)
            if recording.archive_root.is_some()
                && (ensure_capacity(root, recording.artifact.byte_count, reserve_bytes)
                    .is_err()
                    || root
                        .join(&recording.artifact.relative_path)
                        .parent()
                        .is_none_or(|directory| check_write_access(directory).is_err())) =>
        {
            ArchivedCopy::Away
        }
        _ => copy,
    })
}

/// Counts work in bytes passed over: a companion is hashed, copied and read back, and a WAV that
/// will be converted is hashed and then encoded.
fn planned_progress(
    recordings: &[PreparedRuleRecording],
    companions: &[PreparedCompanion],
    required_copy_bytes: u64,
    conversion_bytes: u64,
) -> Result<Progress, CoreError> {
    let mut planned = progress_for_plans(
        &recordings
            .iter()
            .map(|prepared| prepared.plan.clone())
            .collect::<Vec<_>>(),
    )?;
    planned.bytes_requiring_copy = required_copy_bytes;
    planned.total_files = u64::try_from(recordings.len() + companions.len())
        .map_err(|_| CoreError::InvalidRequest)?;
    planned.total_work_units = companions
        .iter()
        .map(|prepared| {
            // One that only is read again is not copied.
            let passes = if prepared.existing.is_some() {
                2_u64
            } else {
                3
            };
            (prepared.plan.source.size, passes)
        })
        .chain([(conversion_bytes, 2)])
        .try_fold(planned.total_work_units, |total, (bytes, passes)| {
            total.checked_add(bytes.checked_mul(passes)?)
        })
        .ok_or(CoreError::InvalidRequest)?;
    Ok(planned)
}

pub(super) fn destination_plan_from_rule(plan: RuleDestinationPlan) -> DestinationPlan {
    DestinationPlan {
        source: RecordingObservation {
            relative_path: plan.source.relative_path,
            file_name: plan.source.file_name,
            size: plan.source.size,
            modified_nanos: plan.source.modified_nanos,
            parsed_name: ParsedRecordingName {
                transmitter_hint: None,
                destination_date: plan.source.archive_date,
                used_fallback_date: true,
            },
        },
        source_sha256: plan.source_sha256,
        relative_destination: plan.relative_destination,
        disposition: plan.disposition,
    }
}

pub(super) fn additional_plan_from_rule(plan: RuleDestinationPlan) -> AdditionalFilePlan {
    let classification = if plan
        .source
        .relative_path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("m4a"))
    {
        backup_core::additional_file::AdditionalFileClass::M4a
    } else if plan.source.file_name.starts_with("._") {
        backup_core::additional_file::AdditionalFileClass::AppleDouble
    } else {
        backup_core::additional_file::AdditionalFileClass::Other
    };
    AdditionalFilePlan {
        source: AdditionalFileObservation {
            relative_path: plan.source.relative_path,
            file_name: plan.source.file_name,
            size: plan.source.size,
            modified_nanos: plan.source.modified_nanos,
            classification,
        },
        source_sha256: plan.source_sha256,
        relative_destination: plan.relative_destination,
        disposition: plan.disposition,
    }
}
