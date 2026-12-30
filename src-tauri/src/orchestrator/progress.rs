//! Turning the work a run has done into the snapshots the popover shows.

use std::time::{Duration, Instant};

use backup_core::source::SourceId;
use backup_core::state::{BackupPhase, CurrentStage, Progress};

use crate::app_state::{AppState, update_source};
use crate::dto::{AppSnapshotDto, ProgressDto};

use super::pipeline::SourceRunOutcome;
use super::planning::PreparedSource;
use super::run::is_device_removed;

/// Often enough to look alive, rare enough that drawing it costs nothing next to the backup.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(250);

/// Progress over every recorder in a run, which are worked through one after another.
///
/// The observer sees each snapshot under the runtime lock, so snapshots reach the UI in revision
/// order. The lock is taken only to publish, never while a file is read or written.
pub(super) struct RunProgress<'a> {
    state: &'a AppState,
    observer: &'a mut dyn FnMut(&AppSnapshotDto),
    /// Totals for the whole run, with the work of the recorders already finished.
    settled: Progress,
    settled_files: u64,
    source_id: Option<SourceId>,
    source: Progress,
    phase: BackupPhase,
    stage: Option<CurrentStage>,
    item_ordinal: Option<u64>,
    published_at: Option<Instant>,
}

impl<'a> RunProgress<'a> {
    pub(super) fn new(
        state: &'a AppState,
        observer: &'a mut dyn FnMut(&AppSnapshotDto),
        sources: &[PreparedSource],
    ) -> Self {
        let mut settled = Progress::default();
        for Progress {
            total_work_units,
            bytes_requiring_copy,
            total_files,
            ..
        } in sources.iter().map(|source| &source.planned)
        {
            settled.total_work_units = settled.total_work_units.saturating_add(*total_work_units);
            settled.bytes_requiring_copy = settled
                .bytes_requiring_copy
                .saturating_add(*bytes_requiring_copy);
            settled.total_files = settled.total_files.saturating_add(*total_files);
        }
        Self {
            state,
            observer,
            settled,
            settled_files: 0,
            source_id: None,
            source: Progress::default(),
            phase: BackupPhase::Scanning,
            stage: None,
            item_ordinal: None,
            published_at: None,
        }
    }

    pub(super) fn begin_source(&mut self, source: &PreparedSource) {
        self.source_id = Some(source.source_id.clone());
        self.source = source.planned.clone();
    }

    /// Names the file in progress by its place among the recorder's files. Conversion counts
    /// through its own files again, which can include recordings no longer on the recorder.
    pub(super) fn begin_item(&mut self, index: usize) {
        let ordinal = u64::try_from(index)
            .unwrap_or(u64::MAX)
            .saturating_add(self.settled_files)
            .saturating_add(1);
        self.item_ordinal = Some(ordinal.min(self.settled.total_files.max(1)));
    }

    pub(super) fn observe(&mut self, source: &Progress, stage: CurrentStage) {
        self.source = source.clone();
        self.phase = phase_of(stage);
        let stage_changed = self.stage.replace(stage) != Some(stage);
        if stage_changed
            || self
                .published_at
                .is_none_or(|published| published.elapsed() >= PUBLISH_INTERVAL)
        {
            let progress = unfinished(&self.source);
            self.publish(Some((self.phase, progress)));
        }
    }

    /// Settles a recorder. Work a failure skipped counts as done for the run, so the percentage
    /// never waits for it or steps back; the recorder's own error arrives when the run ends.
    pub(super) fn finish_source(&mut self, outcome: &SourceRunOutcome) {
        let source = std::mem::take(&mut self.source);
        let progress = if outcome.error.is_none() {
            let mut progress = ProgressDto::from(&source);
            progress.percent = 100;
            progress
        } else {
            ProgressDto::from(&Progress::default())
        };
        self.settled.completed_work_units = self
            .settled
            .completed_work_units
            .saturating_add(source.total_work_units);
        self.settled.copied_bytes = self
            .settled
            .copied_bytes
            .saturating_add(source.copied_bytes);
        self.settled.verified_files = self
            .settled
            .verified_files
            .saturating_add(source.verified_files);
        self.settled_files = self.settled_files.saturating_add(source.total_files);
        self.publish(Some((settled_phase(outcome), progress)));
    }

    /// Leaves no file in progress. `next` is the stage that follows the pipeline, if any.
    pub(super) fn finish(&mut self, next: Option<CurrentStage>) {
        self.phase = BackupPhase::Verifying;
        self.stage = next;
        self.item_ordinal = None;
        self.publish(None);
    }

    fn publish(&mut self, source: Option<(BackupPhase, ProgressDto)>) {
        let mut overall = self.settled.clone();
        overall.completed_work_units = overall
            .completed_work_units
            .saturating_add(self.source.completed_work_units);
        overall.copied_bytes = overall
            .copied_bytes
            .saturating_add(self.source.copied_bytes);
        overall.verified_files = overall
            .verified_files
            .saturating_add(self.source.verified_files);

        let mut runtime = self.state.runtime.lock();
        let snapshot = &mut runtime.snapshot;
        snapshot.phase = self.phase;
        snapshot.message_code = "backup_in_progress".to_owned();
        snapshot.overall_progress = unfinished(&overall);
        snapshot.current_stage = self.stage;
        // An error raised elsewhere while the run carries on is not a failure of this stage.
        snapshot.failure_stage = None;
        snapshot.error = None;
        snapshot.current_item_ordinal = self.item_ordinal;
        if let Some((source_id, (phase, progress))) = self.source_id.as_ref().zip(source) {
            update_source(snapshot, source_id, |source| {
                source.phase = phase;
                source.progress = progress;
            });
        }
        snapshot.revision = snapshot.revision.saturating_add(1);
        (self.observer)(snapshot);
        drop(runtime);
        self.published_at = Some(Instant::now());
    }
}

/// Marks the recorders that failed before the first file, so they do not look like they are still
/// being searched while the others are backed up. The next published snapshot carries it.
pub(super) fn settle_unstarted(state: &AppState, outcomes: &[SourceRunOutcome]) {
    let mut runtime = state.runtime.lock();
    for outcome in outcomes {
        update_source(&mut runtime.snapshot, &outcome.source_id, |source| {
            source.phase = settled_phase(outcome);
        });
    }
}

/// An unplugged recorder did not fail; the row already says that it is not connected.
fn settled_phase(outcome: &SourceRunOutcome) -> BackupPhase {
    if outcome.error.as_ref().is_some_and(is_device_removed) {
        BackupPhase::Idle
    } else {
        outcome.phase
    }
}

/// 100% is the claim that everything is verified, which only a finished run may make.
fn unfinished(progress: &Progress) -> ProgressDto {
    let mut progress = ProgressDto::from(progress);
    progress.percent = progress.percent.min(99);
    progress
}

fn phase_of(stage: CurrentStage) -> BackupPhase {
    if stage == CurrentStage::Copy {
        BackupPhase::Copying
    } else {
        BackupPhase::Verifying
    }
}

#[cfg(test)]
mod tests {
    use backup_core::error::CoreError;
    use backup_core::ledger::Ledger;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn an_error_raised_elsewhere_does_not_mark_the_running_stage_as_failed() {
        let directory = tempdir().unwrap();
        let ledger = Ledger::open(directory.path().join("ledger.sqlite3")).unwrap();
        let state = AppState::new(ledger, directory.path().to_path_buf(), true, false).unwrap();
        {
            let mut runtime = state.runtime.lock();
            runtime.snapshot.failure_stage = Some(CurrentStage::Copy);
            runtime.snapshot.error = Some(CoreError::DeviceRemoved.public(None));
        }
        let mut observer = |_: &AppSnapshotDto| {};

        RunProgress::new(&state, &mut observer, &[])
            .observe(&Progress::default(), CurrentStage::Copy);

        let snapshot = state.snapshot();
        assert_eq!(snapshot.current_stage, Some(CurrentStage::Copy));
        assert_eq!(snapshot.failure_stage, None);
        assert_eq!(snapshot.error, None);
    }
}
