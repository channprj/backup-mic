use std::path::{Path, PathBuf};

use backup_core::{
    audit_log::{AuditDurability, AuditEvent, AuditLevel, AuditValue},
    error::{CoreError, PublicError},
    events::{ActivityEntry, ActivitySeverity},
    preferences::{BackupPreferences, PreferenceFlag, PreferenceLimit},
    rule::BackupRuleDraft,
    source::SourceId,
};
use serde::Deserialize;
use tauri::{AppHandle, State};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_dialog::DialogExt as _;
use tauri_plugin_opener::OpenerExt as _;

use crate::{
    app_state::{AppState, publish_locked},
    clock,
    dto::{AppSnapshotDto, RuleTestResultDto, TrashProposalSummaryDto},
    orchestrator,
    platform::macos::priority::{Priority, run_at},
    transcription::backup_folder_changed,
    window,
};

pub(crate) use backup_core::initial_setup::DESTINATION_SETTING;

pub const REGISTERED_COMMANDS: [&str; 24] = [
    "get_app_snapshot",
    "backup_now",
    "cancel_backup",
    "choose_destination",
    "confirm_folder_change",
    "cancel_folder_change",
    "save_backup_rule",
    "archive_backup_rule",
    "restore_dji_rule",
    "test_backup_rule",
    "prepare_trash",
    "confirm_trash",
    "set_autostart",
    "open_destination",
    "open_privacy_settings",
    "quit_app",
    "show_settings",
    "set_automatic_backup",
    "set_m4a_conversion",
    "set_automatic_trash",
    "set_free_space_reserve",
    "set_rescan_interval",
    "complete_initial_setup",
    "open_logs",
];

#[tauri::command]
pub fn get_app_snapshot(state: State<'_, AppState>) -> Result<AppSnapshotDto, PublicError> {
    Reported::new(state.inner(), "get_app_snapshot").snapshot()
}

#[tauri::command]
pub async fn backup_now(app: AppHandle, state: State<'_, AppState>) -> Result<(), PublicError> {
    Reported::new(state.inner(), "backup_now").at(
        "operation_start",
        orchestrator::request_backup(app, state.inner().clone()),
    )
}

#[tauri::command]
pub fn cancel_backup(app: AppHandle, state: State<'_, AppState>) -> Result<(), PublicError> {
    if !state.cancel_active_operation() {
        state.settle_cancelled_operation(&app);
    }
    Ok(())
}

#[tauri::command]
pub async fn choose_destination(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AppSnapshotDto, PublicError> {
    choose_destination_for_state(&app, state.inner()).await
}

pub(crate) async fn choose_destination_for_state(
    app: &AppHandle,
    state: &AppState,
) -> Result<AppSnapshotDto, PublicError> {
    let report = Reported::new(state, "choose_destination");
    let reservation = report.at("operation_reservation", state.reserve_operation())?;
    let guard = reservation.acquire().await;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Backup Mic 폴더 선택")
        .set_directory(state.destination())
        .pick_folder(move |selection| {
            let _ = sender.send(selection);
        });
    let selection = receiver
        .await
        .map_err(|_| report.adapter("destination_dialog", "destination_dialog_failed", true))?;
    let Some(selection) = selection else {
        return report.snapshot();
    };
    let _save_guard = state.preference_save.lock().await;
    let selected = selection
        .into_path()
        .map_err(|_| report.adapter("destination_validation", "destination_invalid", false))?;
    let destination = validate_destination(&selected, state)
        .map_err(|error| report.public("destination_validation", error))?;
    let changed = on_folder_thread(state, report, move |state| {
        state.pick_destination(destination)
    })
    .await?;
    drop(guard);
    settle_folder_choice(app, report, changed)
}

/// What the user decided about a folder that does not have every backed-up recording.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FolderChangeAnswer {
    CheckAgain,
    NewOnly,
}

#[tauri::command]
pub async fn confirm_folder_change(
    app: AppHandle,
    state: State<'_, AppState>,
    answer: FolderChangeAnswer,
) -> Result<AppSnapshotDto, PublicError> {
    let _save_guard = state.preference_save.lock().await;
    let report = Reported::new(state.inner(), "confirm_folder_change");
    let changed = on_folder_thread(state.inner(), report, move |state| {
        state.confirm_folder_change(answer == FolderChangeAnswer::CheckAgain)
    })
    .await?;
    settle_folder_choice(&app, report, changed)
}

#[tauri::command]
pub fn cancel_folder_change(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AppSnapshotDto, PublicError> {
    state.cancel_folder_change();
    publish_locked(&app, &mut state.runtime.lock());
    Reported::new(state.inner(), "cancel_folder_change").snapshot()
}

/// Looking for every backed-up file in a folder can take seconds on a slow disk.
async fn on_folder_thread(
    state: &AppState,
    report: Reported<'_>,
    work: impl FnOnce(&AppState) -> Result<bool, CoreError> + Send + 'static,
) -> Result<bool, PublicError> {
    let worker_state = state.clone();
    let result = tauri::async_runtime::spawn_blocking(move || work(&worker_state))
        .await
        .map_err(|_| report.adapter("background_join", "operation_failed", true))?;
    report.at("destination_persistence", result)
}

/// Publishes a changed folder, or the question about it, and starts the backup that may go there.
fn settle_folder_choice(
    app: &AppHandle,
    report: Reported<'_>,
    changed: bool,
) -> Result<AppSnapshotDto, PublicError> {
    let state = report.state;
    publish_locked(app, &mut state.runtime.lock());
    if !changed {
        return report.snapshot();
    }
    backup_folder_changed(app);
    if let Err(error) = state.record_activity(
        app,
        activity("destination_changed", None, None, ActivitySeverity::Info),
    ) {
        state.report_failure(report.operation, "activity_persistence", &error, None, None);
    }
    if state.automatic_backup_enabled() && state.backup_is_ready() {
        match orchestrator::start_backup(
            app.clone(),
            state.clone(),
            orchestrator::BackupTrigger::SettingsChanged,
        ) {
            Ok(())
            | Err(backup_core::error::CoreError::Busy)
            | Err(backup_core::error::CoreError::InvalidRequest) => {}
            Err(error) => return Err(report.core("backup_start", error)),
        }
    }
    report.snapshot()
}

#[tauri::command]
pub fn save_backup_rule(
    state: State<'_, AppState>,
    draft: BackupRuleDraft,
) -> Result<AppSnapshotDto, PublicError> {
    let report = Reported::new(state.inner(), "save_backup_rule");
    report.at(
        "rule_persistence",
        state.save_backup_rule_for_state(draft, &clock::now_string()),
    )?;
    report.snapshot()
}

#[tauri::command]
pub fn archive_backup_rule(
    state: State<'_, AppState>,
    rule_id: String,
) -> Result<AppSnapshotDto, PublicError> {
    let report = Reported::new(state.inner(), "archive_backup_rule");
    report.at(
        "rule_persistence",
        state.archive_backup_rule_for_state(&rule_id, &clock::now_string()),
    )?;
    report.snapshot()
}

#[tauri::command]
pub fn restore_dji_rule(state: State<'_, AppState>) -> Result<AppSnapshotDto, PublicError> {
    let report = Reported::new(state.inner(), "restore_dji_rule");
    report.at(
        "rule_persistence",
        state.restore_dji_rule_for_state(&clock::now_string()),
    )?;
    report.snapshot()
}

#[tauri::command]
pub fn test_backup_rule(
    state: State<'_, AppState>,
    draft: BackupRuleDraft,
) -> Result<RuleTestResultDto, PublicError> {
    Reported::new(state.inner(), "test_backup_rule")
        .at("rule_test", state.test_backup_rule_for_state(draft))
}

#[tauri::command]
pub async fn prepare_trash(
    app: AppHandle,
    state: State<'_, AppState>,
    source_id: String,
) -> Result<TrashProposalSummaryDto, PublicError> {
    let source_id = Reported::new(state.inner(), "prepare_trash")
        .at("request_validation", SourceId::parse(&source_id))?;
    let state = state.inner().clone();
    let join_state = state.clone();
    tauri::async_runtime::spawn_blocking(move || {
        match run_at(Priority::Utility, || {
            orchestrator::prepare_trash_for_source(&app, &state, &source_id)
        }) {
            Ok(summary) => Ok(summary),
            Err(error) => {
                let error = state.explain_with_destination(error);
                state.report_failure("prepare_trash", "source_revalidation", &error, None, None);
                state.set_source_deletion_error(&app, &error, &source_id);
                Err(state.public_error_for_source(error.public(None), &source_id))
            }
        }
    })
    .await
    .map_err(|_| {
        Reported::new(&join_state, "prepare_trash").adapter(
            "background_join",
            "operation_failed",
            true,
        )
    })?
}

#[tauri::command]
pub async fn confirm_trash(
    app: AppHandle,
    state: State<'_, AppState>,
    proposal_id: String,
) -> Result<AppSnapshotDto, PublicError> {
    if proposal_id.len() != 36 || !proposal_id.is_ascii() {
        return Err(Reported::new(state.inner(), "confirm_trash")
            .core("request_validation", CoreError::InvalidRequest));
    }
    let state = state.inner().clone();
    let join_state = state.clone();
    let source_id = state.awaiting_deletion_source();
    let error_source_id = source_id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        match run_at(Priority::Utility, || {
            orchestrator::confirm_trash(&app, &state, &proposal_id)
        }) {
            Ok(()) => state.snapshot_with_activity(),
            Err(error) => {
                let error = state.explain_with_destination(error);
                state.report_failure("confirm_trash", "trash", &error, None, None);
                if let Some(source_id) = &source_id {
                    state.set_source_deletion_error(&app, &error, source_id);
                }
                Err(error)
            }
        }
    })
    .await
    .map_err(|_| {
        Reported::new(&join_state, "confirm_trash").adapter(
            "background_join",
            "operation_failed",
            true,
        )
    })?
    .map_err(|error| {
        error_source_id.as_ref().map_or_else(
            || error.public(None),
            |source_id| join_state.public_error_for_source(error.public(None), source_id),
        )
    })
}

#[tauri::command]
pub fn set_autostart(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<AppSnapshotDto, PublicError> {
    let report = Reported::new(state.inner(), "set_autostart");
    if enabled && !crate::login_item::may_enable_from_this_copy() {
        return Err(report.adapter("not_installed_copy", "autostart_failed", false));
    }
    let result = if enabled {
        app.autolaunch().enable()
    } else {
        app.autolaunch().disable()
    };
    result.map_err(|_| report.adapter("autostart_adapter", "autostart_failed", true))?;
    let actual = app
        .autolaunch()
        .is_enabled()
        .map_err(|_| report.adapter("autostart_verification", "autostart_failed", true))?;
    state.set_autostart(&app, actual);
    report.snapshot()
}

#[tauri::command]
pub fn open_privacy_settings(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), PublicError> {
    app.opener()
        .open_url(
            "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders",
            None::<&str>,
        )
        .map_err(|_| {
            Reported::new(state.inner(), "open_privacy_settings").adapter(
                "opener_adapter",
                "open_privacy_settings_failed",
                true,
            )
        })
}

#[tauri::command]
pub async fn open_destination(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), PublicError> {
    Reported::new(state.inner(), "open_destination")
        .at("folder_check", state.check_destination())?;
    let destination = state.destination();
    app.opener()
        .open_path(destination.to_string_lossy().into_owned(), None::<&str>)
        .map_err(|_| {
            Reported::new(state.inner(), "open_destination").adapter(
                "opener_adapter",
                "open_destination_failed",
                true,
            )
        })
}

#[tauri::command]
pub fn show_settings(app: AppHandle, state: State<'_, AppState>) -> Result<(), PublicError> {
    let report = Reported::new(state.inner(), "show_settings");
    let unavailable = |_| report.adapter("window_adapter", "settings_window_unavailable", true);
    window::show(&app, window::SETTINGS).map_err(unavailable)?;
    window::hide(&app, window::POPOVER).map_err(unavailable)
}

#[tauri::command]
pub async fn set_automatic_backup(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<AppSnapshotDto, PublicError> {
    set_preference_for_state(
        state.inner(),
        "set_automatic_backup",
        PreferenceFlag::AutomaticBackup,
        enabled,
        clock::now_string(),
    )
    .await
}

#[tauri::command]
pub async fn set_m4a_conversion(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<AppSnapshotDto, PublicError> {
    set_m4a_conversion_for_state(state.inner(), enabled, clock::now_string()).await
}

#[tauri::command]
pub async fn set_automatic_trash(
    state: State<'_, AppState>,
    enabled: bool,
    acknowledged: bool,
) -> Result<AppSnapshotDto, PublicError> {
    set_automatic_trash_for_state(state.inner(), enabled, acknowledged, clock::now_string()).await
}

/// Sets how much free space the destination must keep after a run.
///
/// The value is named `gibibytes`, not a caller-supplied settings key, so React still cannot
/// reach an arbitrary setting. `PreferenceLimit` refuses anything outside its range before the
/// write, so an out-of-range request changes nothing.
#[tauri::command]
pub async fn set_free_space_reserve(
    state: State<'_, AppState>,
    gibibytes: u32,
) -> Result<AppSnapshotDto, PublicError> {
    set_free_space_reserve_for_state(state.inner(), gibibytes, clock::now_string()).await
}

pub async fn set_free_space_reserve_for_state(
    state: &AppState,
    gibibytes: u32,
    occurred_at: String,
) -> Result<AppSnapshotDto, PublicError> {
    set_limit_for_state(
        state,
        "set_free_space_reserve",
        PreferenceLimit::FreeSpaceReserveGib,
        gibibytes,
        occurred_at,
    )
    .await
}

/// Sets how often a still-connected recorder is re-fingerprinted.
///
/// The running device monitor re-reads this every tick, so a change applies without a restart.
#[tauri::command]
pub async fn set_rescan_interval(
    state: State<'_, AppState>,
    seconds: u32,
) -> Result<AppSnapshotDto, PublicError> {
    set_rescan_interval_for_state(state.inner(), seconds, clock::now_string()).await
}

pub async fn set_rescan_interval_for_state(
    state: &AppState,
    seconds: u32,
    occurred_at: String,
) -> Result<AppSnapshotDto, PublicError> {
    set_limit_for_state(
        state,
        "set_rescan_interval",
        PreferenceLimit::RescanIntervalSeconds,
        seconds,
        occurred_at,
    )
    .await
}

#[tauri::command]
pub async fn complete_initial_setup(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AppSnapshotDto, PublicError> {
    let _save_guard = state.preference_save.lock().await;
    let report = Reported::new(state.inner(), "complete_initial_setup");
    report.at(
        "setup_persistence",
        state.complete_initial_setup_for_state(&app, &clock::now_string()),
    )?;
    if state.automatic_backup_enabled() && state.backup_is_ready() {
        match orchestrator::start_backup(
            app,
            state.inner().clone(),
            orchestrator::BackupTrigger::SettingsChanged,
        ) {
            Ok(())
            | Err(backup_core::error::CoreError::Busy)
            | Err(backup_core::error::CoreError::InvalidRequest) => {}
            Err(error) => return Err(report.core("backup_start", error)),
        }
    }
    report.snapshot()
}

#[tauri::command]
pub async fn open_logs(app: AppHandle, state: State<'_, AppState>) -> Result<(), PublicError> {
    let report = Reported::new(state.inner(), "open_logs");
    let logs = report.at("log_resolution", state.log_directory(clock::local_now()))?;
    app.opener()
        .open_path(logs.to_string_lossy().into_owned(), None::<&str>)
        .map_err(|_| report.adapter("opener_adapter", "open_logs_failed", true))
}

/// The new value a settings write is recording.
///
/// `setting.saved` is a stable audit-log code, so a flag keeps logging `enabled` and a limit logs
/// `value` rather than both being flattened into one shape.
enum SavedSetting {
    Flag { name: &'static str, enabled: bool },
    Limit { name: &'static str, value: u32 },
}

/// Persists one setting, republishes the preferences the ledger actually holds, and records the
/// change in the audit log.
///
/// The write runs in a blocking task so a slow SQLite commit cannot stall the async runtime, and
/// `preference_save` serialises concurrent saves. An audit-log failure is reported but does not
/// undo a value that is already durable — the ledger is the authority, the log is the account.
async fn save_setting_for_state<Write>(
    state: &AppState,
    operation: &'static str,
    saved: SavedSetting,
    write: Write,
) -> Result<AppSnapshotDto, PublicError>
where
    Write: FnOnce(&AppState) -> Result<BackupPreferences, CoreError> + Send + 'static,
{
    let _save_guard = state.preference_save.lock().await;
    let report = Reported::new(state, operation);
    let worker_state = state.clone();
    let joined = tauri::async_runtime::spawn_blocking(move || write(&worker_state))
        .await
        .map_err(|_| report.adapter("setting_background_join", "setting_save_failed", true))?;
    let preferences = report.at("setting_persistence", joined)?;
    let snapshot = state.apply_persisted_preferences(preferences);
    let applies = if state.operation_is_active() {
        "next_run"
    } else {
        "next_operation"
    };
    let fields = match saved {
        SavedSetting::Flag { name, enabled } => [
            ("setting", AuditValue::Text(name)),
            ("enabled", AuditValue::Boolean(enabled)),
            ("applies", AuditValue::Text(applies)),
        ],
        SavedSetting::Limit { name, value } => [
            ("setting", AuditValue::Text(name)),
            ("value", AuditValue::Unsigned(u64::from(value))),
            ("applies", AuditValue::Text(applies)),
        ],
    };
    if let Err(error) = state.append_audit(
        &AuditEvent {
            occurred_at: clock::local_now(),
            level: AuditLevel::Info,
            code: "setting.saved",
            transmitter: None,
            fields: &fields,
        },
        AuditDurability::SyncData,
    ) {
        state.report_failure(operation, "setting_audit_log", &error, None, None);
    }
    Ok(snapshot)
}

pub(crate) async fn set_preference_for_state(
    state: &AppState,
    operation: &'static str,
    flag: PreferenceFlag,
    enabled: bool,
    occurred_at: String,
) -> Result<AppSnapshotDto, PublicError> {
    save_setting_for_state(
        state,
        operation,
        SavedSetting::Flag {
            name: flag.storage_key(),
            enabled,
        },
        move |state| state.persist_flag(flag, enabled, &occurred_at),
    )
    .await
}

pub(crate) async fn set_limit_for_state(
    state: &AppState,
    operation: &'static str,
    limit: PreferenceLimit,
    value: u32,
    occurred_at: String,
) -> Result<AppSnapshotDto, PublicError> {
    save_setting_for_state(
        state,
        operation,
        SavedSetting::Limit {
            name: limit.storage_key(),
            value,
        },
        move |state| state.persist_limit(limit, value, &occurred_at),
    )
    .await
}

pub async fn set_m4a_conversion_for_state(
    state: &AppState,
    enabled: bool,
    occurred_at: String,
) -> Result<AppSnapshotDto, PublicError> {
    set_preference_for_state(
        state,
        "set_m4a_conversion",
        PreferenceFlag::M4aConversion,
        enabled,
        occurred_at,
    )
    .await
}

async fn set_automatic_trash_for_state(
    state: &AppState,
    enabled: bool,
    acknowledged: bool,
    occurred_at: String,
) -> Result<AppSnapshotDto, PublicError> {
    if enabled && !acknowledged {
        return Err(Reported::new(state, "set_automatic_trash")
            .core("request_validation", CoreError::InvalidRequest));
    }
    set_preference_for_state(
        state,
        "set_automatic_trash",
        PreferenceFlag::AutomaticTrash,
        enabled,
        occurred_at,
    )
    .await
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    crate::quit::ask_to_quit(&app, "popover");
}

pub fn persisted_destination(value: Option<String>, default: PathBuf) -> (PathBuf, bool) {
    let persisted = value
        .and_then(|value| serde_json::from_str::<String>(&value).ok())
        .map(PathBuf::from)
        .filter(|path| destination_path_is_allowed(path));
    persisted.map_or((default, false), |path| (path, true))
}

fn validate_destination(selected: &Path, state: &AppState) -> Result<PathBuf, PublicError> {
    if !destination_path_is_allowed(selected) {
        return Err(adapter_error("destination_invalid", false));
    }
    if let Ok(metadata) = std::fs::symlink_metadata(selected) {
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(adapter_error("destination_invalid", false));
        }
    } else {
        std::fs::create_dir_all(selected)
            .map_err(|_| adapter_error("destination_unavailable", true))?;
    }
    let canonical = std::fs::canonicalize(selected)
        .map_err(|_| adapter_error("destination_unavailable", true))?;
    if !destination_path_is_allowed(&canonical) {
        return Err(adapter_error("destination_invalid", false));
    }
    if !state.destination_is_separate_from_mounted_sources(&canonical) {
        return Err(adapter_error("destination_invalid", false));
    }
    Ok(canonical)
}

pub(crate) fn destination_path_is_allowed(path: &Path) -> bool {
    if !path.is_absolute()
        || path.parent().is_none()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
    {
        return false;
    }
    path.strip_prefix("/Volumes")
        .map_or(true, |relative| relative.components().count() >= 2)
}

fn adapter_error(message_code: &str, retryable: bool) -> PublicError {
    PublicError {
        code: backup_core::error::PublicErrorCode::Internal,
        message_code: message_code.to_owned(),
        retryable,
        transmitter: None,
        source_id: None,
        source_label: None,
    }
}

/// One command's failure-reporting identity.
///
/// Every command owes an error the same two things: a line in the failure log naming the
/// operation and the stage that failed, and the redacted public form for React. Carrying both
/// strings through each `map_err` by hand made the reporting longer than the work being
/// reported, and made it easy for a stage name to drift from its command.
#[derive(Clone, Copy)]
struct Reported<'a> {
    state: &'a AppState,
    operation: &'static str,
}

impl<'a> Reported<'a> {
    const fn new(state: &'a AppState, operation: &'static str) -> Self {
        Self { state, operation }
    }

    /// Reports a core failure at `stage` and returns the redacted error React receives.
    fn core(self, stage: &'static str, error: CoreError) -> PublicError {
        self.state
            .report_failure(self.operation, stage, &error, None, None);
        error.public(None)
    }

    /// Reports an already-redacted failure at `stage`.
    fn public(self, stage: &'static str, error: PublicError) -> PublicError {
        self.state
            .report_public_failure(self.operation, stage, &error, None);
        error
    }

    /// Reports an adapter failure at `stage`. A Tauri plugin or OS call has no `CoreError` to
    /// redact, so the safe message code is named here instead.
    fn adapter(self, stage: &'static str, message_code: &str, retryable: bool) -> PublicError {
        self.public(stage, adapter_error(message_code, retryable))
    }

    /// Attributes a core failure at `stage` to `result`.
    fn at<T>(self, stage: &'static str, result: Result<T, CoreError>) -> Result<T, PublicError> {
        result.map_err(|error| self.core(stage, error))
    }

    /// The canonical snapshot React renders. Mutating commands end here rather than returning
    /// what they just wrote, because Rust state is authoritative and the UI must never show an
    /// optimistic result.
    fn snapshot(self) -> Result<AppSnapshotDto, PublicError> {
        self.at("ledger_read", self.state.snapshot_with_activity())
    }
}

fn activity(
    code: &str,
    source_id: Option<backup_core::source::SourceId>,
    count_value: Option<u64>,
    severity: ActivitySeverity,
) -> ActivityEntry {
    ActivityEntry {
        occurred_at: clock::now_string(),
        code: code.to_owned(),
        source_id,
        source_label: None,
        count_value,
        byte_value: None,
        severity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_exactly_the_approved_commands() {
        assert_eq!(REGISTERED_COMMANDS.len(), 24);
        assert!(REGISTERED_COMMANDS.contains(&"cancel_backup"));
        assert!(REGISTERED_COMMANDS.contains(&"complete_initial_setup"));
        let serialized = serde_json::to_string(&REGISTERED_COMMANDS).unwrap();
        for forbidden in [
            "read_file",
            "write_file",
            "delete_paths",
            "run_shell",
            "open_url",
        ] {
            assert!(!serialized.contains(forbidden));
        }
    }

    /// Tauri runs a command that is not async on the main thread, where a network share that does
    /// not answer would freeze every window.
    #[test]
    fn commands_that_look_at_the_backup_folder_are_async() {
        fn assert_async<'a, F: Future>(_: fn(AppHandle, State<'a, AppState>) -> F) {}
        assert_async(open_destination);
        assert_async(open_logs);
    }

    #[tokio::test]
    async fn automatic_trash_requires_acknowledgement_before_persistence() {
        let state_directory = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let ledger_path = state_directory.path().join("ledger.sqlite3");
        let ledger = backup_core::ledger::Ledger::open(&ledger_path).unwrap();
        let state = AppState::new(ledger, destination.path().to_path_buf(), true, false).unwrap();

        let result =
            set_automatic_trash_for_state(&state, true, false, "2026-08-09T00:00:00Z".to_owned())
                .await;

        assert_eq!(
            result.unwrap_err().code,
            backup_core::error::PublicErrorCode::InvalidRequest
        );
        assert!(!state.snapshot().settings.automatic_trash);
        drop(state);
        let reopened = backup_core::ledger::Ledger::open(ledger_path).unwrap();
        assert!(!reopened.read_preferences().unwrap().automatic_trash);
    }

    #[test]
    fn invalid_persisted_destination_falls_back_without_panicking() {
        let fallback = PathBuf::from("/tmp/fallback");
        assert_eq!(
            persisted_destination(Some("not-json".to_owned()), fallback.clone()),
            (fallback, false)
        );
    }

    #[test]
    fn valid_persisted_destination_skips_first_run_confirmation() {
        let fallback = PathBuf::from("/tmp/fallback");
        let selected = PathBuf::from("/Users/example/Backups/Backup Mic");
        let persisted = serde_json::to_string(&selected.to_string_lossy()).unwrap();

        assert_eq!(
            persisted_destination(Some(persisted), fallback),
            (selected, true)
        );
    }

    #[test]
    fn external_volume_subdirectory_is_allowed_but_volume_roots_are_not() {
        let fallback = PathBuf::from("/Users/example/Documents/Backup Mic");
        let persisted = serde_json::to_string("/Volumes/External/Backups").unwrap();
        assert_eq!(
            persisted_destination(Some(persisted), fallback),
            (PathBuf::from("/Volumes/External/Backups"), true)
        );
        assert!(!destination_path_is_allowed(Path::new("/Volumes")));
        assert!(!destination_path_is_allowed(Path::new("/Volumes/External")));
        assert!(destination_path_is_allowed(Path::new(
            "/Volumes/990EVO+/labs/audio-records/dji"
        )));
    }
}
