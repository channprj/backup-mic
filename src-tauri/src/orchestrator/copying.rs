//! Executing one recorder's copies, conversion cohort, and retirement evidence.

use std::collections::BTreeMap;
use std::time::Instant;

use backup_core::artifact::OutputFormat;
use backup_core::backup::{
    BackupItemContext, CopyFaultPoint, CopyFaults, execute_additional_file_copy,
    prepare_backup_item_observed, reverify_additional_file,
};
use backup_core::batch::{BatchItemKey, BatchPhase, M4A_PROFILE_ID};
use backup_core::clock::Clock;
use backup_core::deletion::{
    AdditionalDeletionCandidate, CompleteRuleDeletionSnapshot, DeletionCandidate,
    RuleSessionDeletionCandidate, TrashAdapter,
};
use backup_core::destination::{ArchivedCopy, DestinationDisposition, find_archived_copy};
use backup_core::error::CoreError;
use backup_core::rule_scanner::SelectedFileKind;
use backup_core::source::{MountedSourceAuthority, SourceId};
use backup_core::state::{BackupPhase, CurrentStage};
use uuid::Uuid;

use crate::app_state::AppState;
use crate::artifact_pipeline::{
    finalize_prepared_m4a, order_conversion_cohort, prepare_m4a, prove_header_only_wav,
    retire_superseded_wavs_for_source, verify_published_artifact_observed,
};
use crate::clock;
use crate::platform::macos::audio::AudioTools;

use super::pipeline::{
    CompletedRuleDeletionEvidence, DEVICE_REMOVAL_GRACE_STEP, DEVICE_REMOVAL_GRACE_STEPS,
    ScopedCopyFaults, SourceCopyFaults, SourceRunOutcome, revalidate_run_context,
    settle_source_failure, source_authority_is_available, source_failure_is_process_wide,
};
use super::planning::{PreparedSource, find_convertible_wav};
use super::progress::RunProgress;
use super::run_log::SourceRunLog;
use super::shared::resolve_live_source;

#[allow(clippy::too_many_arguments)]
pub(super) fn process_prepared_source(
    state: &AppState,
    mut source: PreparedSource,
    destination: &std::path::Path,
    destination_generation: u64,
    preferences: backup_core::batch::FrozenPreferences,
    audio_tools: &dyn AudioTools,
    source_faults: &dyn SourceCopyFaults,
    destination_trash: &dyn TrashAdapter,
    clock: &dyn Clock,
    cancellation: &backup_core::backup::CancellationToken,
    run_progress: &mut RunProgress<'_>,
) -> Result<SourceRunOutcome, CoreError> {
    if source.authority.source.id != source.source_id
        || source.authority.source.rule_id != source.rule.id
        || source.scan.files.len()
            != source.recording_plans.len() + source.companion_plans.len() + source.away_files
    {
        return Err(CoreError::IdentityMismatch);
    }
    if let Err(error) = revalidate_run_context(
        state,
        &source.authority,
        destination,
        destination_generation,
    ) {
        return if source_failure_is_process_wide(&error) {
            Err(error)
        } else {
            Ok(failed_without_run(source.source_id, error))
        };
    }
    let run_id = Uuid::new_v4().to_string();
    let started_at = clock::now_string();
    {
        let mut ledger = state.ledger.lock();
        ledger.begin_batch_run(
            &run_id,
            &source.source_id,
            &started_at,
            source.required_copy_bytes,
            preferences,
        )?;
        ledger.advance_batch_phase(&run_id, BatchPhase::Copying)?;
    }
    let copy_files = source
        .companion_plans
        .iter()
        .filter(|prepared| prepared.plan.disposition == DestinationDisposition::Copy)
        .count()
        + source
            .recording_plans
            .iter()
            .filter(|prepared| prepared.plan.disposition == DestinationDisposition::Copy)
            .count();
    let mut log = SourceRunLog::start(
        state,
        &run_id,
        &source.authority.source.display_name,
        source.scan.files.len(),
        copy_files,
        source.required_copy_bytes,
    );
    let scoped_faults = ScopedCopyFaults {
        source_id: &source.source_id,
        faults: source_faults,
    };
    let mut progress = source.planned.clone();

    for (index, prepared) in source.companion_plans.iter().enumerate() {
        let plan = &prepared.plan;
        run_progress.begin_item(index);
        let copies = plan.disposition == DestinationDisposition::Copy;
        log.at(
            if copies {
                "companion_copy"
            } else {
                "companion_reverify"
            },
            Some(&plan.source.relative_path),
        );
        let item_started = Instant::now();
        if let Err(error) = revalidate_run_context(
            state,
            &source.authority,
            destination,
            destination_generation,
        ) {
            return finish_source_failure(state, clock, &log, source, run_id, error);
        }
        if let Err(error) = scoped_faults
            .check(CopyFaultPoint::SourceOpen)
            .and_then(|()| {
                let verified_at = clock::now_string();
                let context = BackupItemContext {
                    source_root: &source.source_root,
                    destination_root: prepared
                        .existing
                        .as_ref()
                        .and_then(|existing| existing.archive_root.as_deref())
                        .unwrap_or(destination),
                    source_id: &source.source_id,
                    backup_run_id: &run_id,
                    verified_at: &verified_at,
                };
                match &prepared.existing {
                    Some(existing) => {
                        reverify_additional_file(&context, existing, cancellation, &mut |bytes| {
                            progress.record_verification(bytes);
                            run_progress.observe(&progress, CurrentStage::Sha256Verification);
                        })
                    }
                    None => execute_additional_file_copy(
                        &context,
                        &plan.source,
                        &plan.relative_destination,
                        cancellation,
                        &mut |bytes, stage| {
                            if copies && stage == CurrentStage::Copy {
                                progress.record_copy(bytes);
                            } else {
                                progress.record_verification(bytes);
                            }
                            run_progress.observe(&progress, stage);
                        },
                    ),
                }
                .and_then(|file| {
                    if plan
                        .source_sha256
                        .as_ref()
                        .is_some_and(|expected| file.source_sha256 != *expected)
                    {
                        return Err(CoreError::HashMismatch);
                    }
                    let mut ledger = state.ledger.lock();
                    if prepared.replaces_row {
                        ledger.replace_verified_additional_file_from_fresh_copy(&file)?;
                    } else {
                        ledger.commit_verified_additional_file(&file)?;
                    }
                    Ok(())
                })
            })
        {
            let item = BatchItemKey::Additional {
                source_id: source.source_id.clone(),
                relative_path: plan.source.relative_path.clone(),
            };
            if let Some(existing) = &prepared.existing
                && earlier_folder_left(
                    state,
                    &source.authority,
                    destination,
                    existing.archive_root.as_deref(),
                    &existing.artifact_relative_path,
                    &error,
                    clock,
                )
            {
                source.copy_barrier.record_away(&item)?;
                continue;
            }
            source.copy_barrier.record_failed(&item)?;
            return finish_source_failure(state, clock, &log, source, run_id, error);
        }
        if copies {
            log.file_copied(
                &plan.source.relative_path,
                plan.source.size,
                item_started.elapsed(),
            );
        }
        source
            .copy_barrier
            .record_verified(&BatchItemKey::Additional {
                source_id: source.source_id.clone(),
                relative_path: plan.source.relative_path.clone(),
            })?;
        progress.record_verified_file();
        run_progress.observe(&progress, CurrentStage::Sha256Verification);
    }

    for (index, prepared) in source.recording_plans.iter().enumerate() {
        run_progress.begin_item(source.companion_plans.len() + index);
        let copies = prepared.plan.disposition == DestinationDisposition::Copy;
        log.at(
            if copies { "copy" } else { "reverify" },
            Some(&prepared.plan.source.relative_path),
        );
        let item_started = Instant::now();
        if let Err(error) = revalidate_run_context(
            state,
            &source.authority,
            destination,
            destination_generation,
        ) {
            return finish_source_failure(state, clock, &log, source, run_id, error);
        }
        let archive_root = prepared
            .existing
            .as_ref()
            .and_then(|existing| existing.archive_root.as_deref());
        let copy_root = archive_root.unwrap_or(destination);
        let verified = if prepared.plan.disposition == DestinationDisposition::Reuse
            && prepared
                .existing
                .as_ref()
                .is_some_and(|existing| existing.artifact.format == OutputFormat::M4a)
        {
            (|| {
                let mut existing = prepared.existing.clone().ok_or(CoreError::LedgerCorrupt)?;
                resolve_live_source(&source.source_root, &prepared.plan.source.relative_path)
                    .and_then(|source_path| {
                        verify_published_artifact_observed(
                            copy_root,
                            &source_path,
                            &existing,
                            audio_tools,
                            cancellation,
                            &mut |bytes| {
                                progress.record_verification(bytes);
                                run_progress.observe(&progress, CurrentStage::Sha256Verification);
                            },
                        )
                    })?;
                // The second pass is over the M4A, which is smaller than the WAV it was planned as.
                progress.record_verification(
                    existing
                        .source_size
                        .saturating_sub(existing.artifact.byte_count),
                );
                existing.backup_run_id.clone_from(&run_id);
                existing.verified_at = clock::now_string();
                existing.id = state.ledger.lock().commit_verified_recording(&existing)?;
                Ok(existing)
            })()
        } else {
            prepare_backup_item_observed(
                &BackupItemContext {
                    source_root: &source.source_root,
                    destination_root: copy_root,
                    source_id: &source.source_id,
                    backup_run_id: &run_id,
                    verified_at: &clock::now_string(),
                },
                &prepared.plan,
                &mut progress,
                &scoped_faults,
                cancellation,
                &mut |progress, stage| run_progress.observe(progress, stage),
            )
            .and_then(|mut recording| {
                recording.archive_root = archive_root.map(std::path::Path::to_path_buf);
                recording.id = if prepared.replaces_row {
                    state
                        .ledger
                        .lock()
                        .replace_verified_recording_from_fresh_copy(&recording)?
                } else {
                    state.ledger.lock().commit_verified_recording(&recording)?
                };
                Ok(recording)
            })
        };
        if let Err(error) = verified {
            let item = BatchItemKey::Recording {
                source_id: source.source_id.clone(),
                relative_path: prepared.plan.source.relative_path.clone(),
            };
            if let Some(existing) = &prepared.existing
                && earlier_folder_left(
                    state,
                    &source.authority,
                    destination,
                    archive_root,
                    &existing.artifact.relative_path,
                    &error,
                    clock,
                )
            {
                source.copy_barrier.record_away(&item)?;
                continue;
            }
            source.copy_barrier.record_failed(&item)?;
            return finish_source_failure(state, clock, &log, source, run_id, error);
        }
        if copies {
            log.file_copied(
                &prepared.plan.source.relative_path,
                prepared.plan.source.size,
                item_started.elapsed(),
            );
        }
        source
            .copy_barrier
            .record_verified(&BatchItemKey::Recording {
                source_id: source.source_id.clone(),
                relative_path: prepared.plan.source.relative_path.clone(),
            })?;
        progress.record_verified_file();
        run_progress.observe(&progress, CurrentStage::Sha256Verification);
    }

    log.at("copy_barrier", None);
    if !source.copy_barrier.conversion_allowed() {
        return finish_source_failure(
            state,
            clock,
            &log,
            source,
            run_id,
            CoreError::InvalidRequest,
        );
    }
    state
        .ledger
        .lock()
        .advance_batch_phase(&run_id, BatchPhase::CopiesVerified)?;

    if let Err(error) = revalidate_run_context(
        state,
        &source.authority,
        destination,
        destination_generation,
    ) {
        return finish_source_failure(state, clock, &log, source, run_id, error);
    }

    let mut converted_files = 0_u64;
    let mut left_unconverted = false;
    if preferences.m4a_conversion {
        log.at("conversion", None);
        let cohort = state
            .ledger
            .lock()
            .historical_wav_recordings_for_source(&source.source_id)?;
        let cohort = if cohort.is_empty() {
            Vec::new()
        } else {
            match order_conversion_cohort(cohort) {
                Ok(cohort) => cohort,
                Err(error) => {
                    return finish_source_failure(state, clock, &log, source, run_id, error);
                }
            }
        };
        let mut convertible = Vec::new();
        for recording in cohort {
            if let Err(error) = cancellation.check() {
                return finish_source_failure(state, clock, &log, source, run_id, error);
            }
            log.at("conversion", Some(&recording.artifact.relative_path));
            let root = match find_convertible_wav(
                destination,
                &recording,
                state.free_space_reserve_bytes(),
            ) {
                Ok(ArchivedCopy::Present(root)) => root,
                Ok(ArchivedCopy::Missing | ArchivedCopy::Away) => {
                    // One of this run was read again a moment ago, and its folder left since.
                    left_unconverted |= recording.backup_run_id == run_id;
                    continue;
                }
                Err(error) => {
                    return finish_source_failure(state, clock, &log, source, run_id, error);
                }
            };
            match prove_header_only_wav(&root, &recording, audio_tools) {
                Ok(true) => {
                    // Bound first: the guard in an `if let` scrutinee lives through the body,
                    // and finish_source_failure locks the ledger again.
                    let marked = state.ledger.lock().mark_header_only_wav(&recording.id);
                    if let Err(error) = marked {
                        return finish_source_failure(state, clock, &log, source, run_id, error);
                    }
                }
                Ok(false) => convertible.push((root, recording)),
                Err(error) => {
                    return finish_source_failure(state, clock, &log, source, run_id, error);
                }
            }
        }
        if convertible.is_empty() {
            if !left_unconverted {
                state.ledger.lock().commit_empty_m4a_barrier(&run_id)?;
            }
        } else {
            let ids = convertible
                .iter()
                .map(|(_, recording)| recording.id.clone())
                .collect::<Vec<_>>();
            state
                .ledger
                .lock()
                .begin_conversion_cohort(&run_id, &ids, M4A_PROFILE_ID)?;
            for (index, (root, mut recording)) in convertible.into_iter().enumerate() {
                run_progress.begin_item(index);
                run_progress.observe(&progress, CurrentStage::Conversion);
                recording.backup_run_id.clone_from(&run_id);
                recording.verified_at = clock::now_string();
                log.at("conversion", Some(&recording.artifact.relative_path));
                let item_started = Instant::now();
                let prepared = match prepare_m4a(
                    &root,
                    &recording,
                    &|path| {
                        state
                            .ledger
                            .lock()
                            .relative_path_is_taken(path, Some(&recording.id))
                    },
                    audio_tools,
                    cancellation,
                    &mut |stage| run_progress.observe(&progress, stage),
                ) {
                    Ok(prepared) => prepared,
                    Err(error) => {
                        return finish_source_failure(state, clock, &log, source, run_id, error);
                    }
                };
                {
                    let mut ledger = state.ledger.lock();
                    ledger.replace_verified_artifact_with_superseded_wav(
                        &prepared.recording,
                        &prepared.superseded_wav_relative_path,
                        prepared.superseded_wav_size,
                        &prepared.superseded_wav_sha256,
                    )?;
                    ledger.mark_conversion_item_verified(&run_id, &prepared.recording.id)?;
                }
                finalize_prepared_m4a(&prepared)?;
                progress.record_verification(prepared.superseded_wav_size.saturating_mul(2));
                run_progress.observe(&progress, CurrentStage::ArtifactVerification);
                converted_files = converted_files.saturating_add(1);
                log.file_converted(
                    &prepared.recording.artifact.relative_path,
                    prepared.superseded_wav_size,
                    prepared.recording.artifact.byte_count,
                    item_started.elapsed(),
                );
            }
            state.ledger.lock().commit_m4a_barrier(&run_id)?;
        }
        log.at("wav_retirement", None);
        let retirement = retire_superseded_wavs_for_source(
            destination,
            &state.ledger,
            &source.source_id,
            audio_tools,
            destination_trash,
            cancellation,
        );
        if let Err(error) = retirement {
            return finish_source_failure(state, clock, &log, source, run_id, error);
        }
    }

    if let Err(error) = revalidate_run_context(
        state,
        &source.authority,
        destination,
        destination_generation,
    ) {
        return finish_source_failure(state, clock, &log, source, run_id, error);
    }

    log.at("deletion_evidence", None);
    let all_converted = preferences.m4a_conversion && !left_unconverted;
    let deletion_candidate_ready = all_converted
        && !source.scan.files.is_empty()
        && source.scan.unsafe_session_count == 0
        && source.copy_barrier.verified_count() == source.scan.files.len();
    let deletion_evidence = if deletion_candidate_ready {
        match build_rule_deletion_evidence(state, &source, destination, &run_id) {
            Ok(evidence) => evidence,
            Err(error) => return finish_source_failure(state, clock, &log, source, run_id, error),
        }
    } else {
        None
    };
    let deletion_ready = deletion_evidence.is_some();
    let finished_at = clock::now_string();
    state.ledger.lock().finish_backup_run(
        &run_id,
        &finished_at,
        if all_converted {
            "completed"
        } else {
            "wav_backup_complete_source_retained"
        },
        None,
    )?;
    let verified_files = u64::try_from(source.copy_barrier.verified_count())
        .map_err(|_| CoreError::InvalidRequest)?;
    let phase = if source.required_copy_bytes == 0 && converted_files == 0 {
        BackupPhase::NothingNew
    } else {
        BackupPhase::CompletedDeletionPending
    };
    log.completed(
        if phase == BackupPhase::NothingNew {
            "nothing_new"
        } else if all_converted {
            "completed"
        } else {
            "wav_retained"
        },
        verified_files,
    );
    Ok(SourceRunOutcome {
        source_id: source.source_id,
        batch_run_id: run_id,
        phase,
        verified_files,
        deletion_ready,
        error: None,
        deletion_evidence,
    })
}

/// Whether reading a copy again failed because the earlier backup folder it is in is away now. The
/// file then stays as it is, as one that was away before the run does. A pulled disk fails the read
/// a moment before its folder is gone, like a recorder.
fn earlier_folder_left(
    state: &AppState,
    authority: &MountedSourceAuthority,
    destination: &std::path::Path,
    archive_root: Option<&std::path::Path>,
    relative_path: &std::path::Path,
    error: &CoreError,
    clock: &dyn Clock,
) -> bool {
    if archive_root.is_none()
        || !matches!(
            error,
            CoreError::CopyFailed(_)
                | CoreError::DestinationUnavailable
                | CoreError::AudioToolFailed
                | CoreError::ArtifactInvalid
        )
    {
        return false;
    }
    for _ in 0..DEVICE_REMOVAL_GRACE_STEPS {
        match find_archived_copy(destination, archive_root, relative_path) {
            Ok(ArchivedCopy::Away) => return source_authority_is_available(state, authority),
            Ok(ArchivedCopy::Present(_)) => clock.sleep(DEVICE_REMOVAL_GRACE_STEP),
            Ok(ArchivedCopy::Missing) | Err(_) => return false,
        }
    }
    false
}

pub(super) fn finish_source_failure(
    state: &AppState,
    clock: &dyn Clock,
    log: &SourceRunLog<'_>,
    source: PreparedSource,
    run_id: String,
    error: CoreError,
) -> Result<SourceRunOutcome, CoreError> {
    let error = settle_source_failure(state, &source.authority, error, clock);
    log.failed(
        &error,
        u64::try_from(source.copy_barrier.verified_count()).unwrap_or(u64::MAX),
    );
    let public = error.public(None);
    state.ledger.lock().finish_backup_run(
        &run_id,
        &clock::now_string(),
        "partial_failure",
        Some(&public.message_code),
    )?;
    if source_failure_is_process_wide(&error) {
        return Err(error);
    }
    Ok(SourceRunOutcome {
        source_id: source.source_id,
        batch_run_id: run_id,
        phase: BackupPhase::PartialFailure,
        verified_files: u64::try_from(source.copy_barrier.verified_count())
            .map_err(|_| CoreError::InvalidRequest)?,
        deletion_ready: false,
        error: Some(public),
        deletion_evidence: None,
    })
}

pub(super) fn failed_without_run(source_id: SourceId, error: CoreError) -> SourceRunOutcome {
    SourceRunOutcome {
        source_id,
        batch_run_id: String::new(),
        phase: BackupPhase::PartialFailure,
        verified_files: 0,
        deletion_ready: false,
        error: Some(error.public(None)),
        deletion_evidence: None,
    }
}

pub(super) fn build_rule_deletion_evidence(
    state: &AppState,
    source: &PreparedSource,
    destination_root: &std::path::Path,
    backup_run_id: &str,
) -> Result<Option<CompletedRuleDeletionEvidence>, CoreError> {
    let (recordings, additional_files, current_rule) = {
        let ledger = state.ledger.lock();
        (
            ledger.verified_recordings_for_backup_run(&source.source_id, backup_run_id)?,
            ledger.verified_additional_files_for_backup_run(&source.source_id, backup_run_id)?,
            ledger
                .backup_rule(&source.rule.id)?
                .ok_or(CoreError::LedgerCorrupt)?,
        )
    };
    if current_rule.id != source.rule.id || current_rule.updated_at != source.rule.updated_at {
        return Ok(None);
    }
    let mut recordings = recordings
        .into_iter()
        .map(|recording| {
            (
                recording.source_relative_path.clone(),
                DeletionCandidate {
                    recording_id: recording.id,
                    source_relative_path: recording.source_relative_path,
                    source_size: recording.source_size,
                    source_mtime_ns: recording.source_mtime_ns,
                    source_sha256: recording.source_sha256,
                    destination_relative_path: recording.artifact.relative_path,
                    destination_size: recording.artifact.byte_count,
                    destination_sha256: recording.artifact.sha256,
                    archive_root: recording.archive_root,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut additional_files = additional_files
        .into_iter()
        .map(|file| {
            (
                file.source_relative_path.clone(),
                AdditionalDeletionCandidate {
                    additional_file_id: file.id,
                    source_relative_path: file.source_relative_path,
                    source_size: file.source_size,
                    source_mtime_ns: file.source_mtime_ns,
                    source_sha256: file.source_sha256,
                    destination_relative_path: file.artifact_relative_path,
                    destination_size: file.artifact_size,
                    destination_sha256: file.artifact_sha256,
                    archive_root: file.archive_root,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut files = Vec::new();
    let mut loose_additional = Vec::new();
    let mut sessions: BTreeMap<
        std::path::PathBuf,
        (Vec<DeletionCandidate>, Vec<AdditionalDeletionCandidate>),
    > = BTreeMap::new();
    for observation in &source.scan.files {
        match observation.kind {
            SelectedFileKind::RecordingWav => {
                let candidate = recordings
                    .remove(&observation.relative_path)
                    .ok_or(CoreError::LedgerCorrupt)?;
                if let Some(session) = &observation.session_relative_path {
                    sessions
                        .entry(session.clone())
                        .or_default()
                        .0
                        .push(candidate);
                } else {
                    files.push(candidate);
                }
            }
            SelectedFileKind::Companion => {
                let candidate = additional_files
                    .remove(&observation.relative_path)
                    .ok_or(CoreError::LedgerCorrupt)?;
                if let Some(session) = &observation.session_relative_path {
                    sessions
                        .entry(session.clone())
                        .or_default()
                        .1
                        .push(candidate);
                } else {
                    loose_additional.push(candidate);
                }
            }
        }
    }
    if !recordings.is_empty() || !additional_files.is_empty() {
        return Err(CoreError::LedgerCorrupt);
    }
    let sessions = sessions
        .into_iter()
        .map(
            |(relative_directory, (files, additional_files))| RuleSessionDeletionCandidate {
                relative_directory,
                files,
                additional_files,
            },
        )
        .collect();
    Ok(Some(CompletedRuleDeletionEvidence {
        authority: source.authority.clone(),
        rule: current_rule,
        snapshot: CompleteRuleDeletionSnapshot {
            files,
            additional_files: loose_additional,
            sessions,
            destination_root: destination_root.to_path_buf(),
            m4a_barrier_run_id: backup_run_id.to_owned(),
        },
    }))
}
