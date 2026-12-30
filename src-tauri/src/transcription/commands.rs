//! The transcription commands React may call.
//!
//! The same boundary as the backup commands: every setting has a typed command, and no command
//! takes a path. Folders and model files arrive only through a dialog Rust opens itself.

use backup_core::{
    audit_log::{AuditLevel, AuditValue},
    dictionary::normalize_dictionary,
    error::{CoreError, PublicError},
    transcription::{
        COHERE_MODEL, ModelChoice, TINY_ASR_MODEL, TranscriptionSettings, TranslationSettings,
        whisper_model,
    },
};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt as _;
use tauri_plugin_opener::OpenerExt as _;

use super::{
    TranscriptionService,
    dto::{
        TranscriptionDictionaryDto, TranscriptionFolder, TranscriptionOptionsDto,
        TranscriptionSnapshotDto, TranslationSettingsDto,
    },
    engine::EngineError,
    models::validate_custom_model,
    public_error,
    server::KeyError,
};
use crate::clock;

pub const REGISTERED_COMMANDS: [&str; 20] = [
    "get_transcription_snapshot",
    "set_transcription_enabled",
    "save_transcription_options",
    "save_transcription_dictionary",
    "save_translation_settings",
    "select_server_model",
    "select_local_model",
    "save_server_key",
    "delete_server_key",
    "sign_in_to_server",
    "cancel_server_sign_in",
    "select_whisper_model",
    "choose_custom_whisper_model",
    "choose_transcription_folder",
    "reset_transcription_folder",
    "open_transcription_folder",
    "download_model",
    "cancel_model_download",
    "transcribe_now",
    "cancel_transcription",
];

type CommandResult = Result<TranscriptionSnapshotDto, PublicError>;

#[tauri::command]
pub async fn get_transcription_snapshot(service: State<'_, TranscriptionService>) -> CommandResult {
    Ok(service.snapshot())
}

/// Turns transcription on or off. Switching it on records when, so only recordings verified
/// from then on are queued unless the user also asks for the existing ones.
#[tauri::command]
pub async fn set_transcription_enabled(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    enabled: bool,
) -> CommandResult {
    let now = clock::now_string();
    save(
        &app,
        service.inner(),
        "set_transcription_enabled",
        move |settings| {
            if enabled && !settings.enabled {
                settings.enabled_since = Some(now);
            }
            settings.enabled = enabled;
            Ok(())
        },
    )
    .await?;
    if !enabled {
        service.cancel_job();
    }
    service.audit(
        AuditLevel::Info,
        "transcription.setting_saved",
        &[
            ("setting", AuditValue::Text("transcription")),
            ("enabled", AuditValue::Boolean(enabled)),
        ],
    );
    Ok(service.snapshot())
}

/// Saves the output formats and decoder options together, as the window edits them.
#[tauri::command]
pub async fn save_transcription_options(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    options: TranscriptionOptionsDto,
) -> CommandResult {
    save(
        &app,
        service.inner(),
        "save_transcription_options",
        move |settings| {
            options.whisper.validate()?;
            settings.include_existing_recordings = options.include_existing_recordings;
            settings.formats = options.formats;
            settings.whisper = options.whisper;
            Ok(())
        },
    )
    .await
}

/// Replaces the dictionary. Entries are normalized the way WakeNote does — trimmed, aliases
/// deduplicated, ids made unique — and the stored settings refuse anything over the limits.
#[tauri::command]
pub async fn save_transcription_dictionary(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    dictionary: TranscriptionDictionaryDto,
) -> CommandResult {
    save(
        &app,
        service.inner(),
        "save_transcription_dictionary",
        move |settings| {
            settings.dictionary_enabled = dictionary.enabled;
            settings.dictionary = normalize_dictionary(dictionary.entries);
            Ok(())
        },
    )
    .await
}

/// Saves the Ollama translation settings. Address and model are trimmed; the stored settings
/// refuse a URL with credentials or a model name Ollama could not have.
#[tauri::command]
pub async fn save_translation_settings(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    translation: TranslationSettingsDto,
) -> CommandResult {
    save(
        &app,
        service.inner(),
        "save_translation_settings",
        move |settings| {
            let next = TranslationSettings {
                enabled: translation.enabled,
                target_language: translation.target_language,
                ollama_url: translation
                    .ollama_url
                    .trim()
                    .trim_end_matches('/')
                    .to_owned(),
                ollama_model: translation.ollama_model.trim().to_owned(),
            };
            next.validate()?;
            settings.translation = next;
            Ok(())
        },
    )
    .await
}

#[tauri::command]
pub async fn select_server_model(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
) -> CommandResult {
    save(&app, service.inner(), "select_server_model", |settings| {
        settings.model = ModelChoice::Server;
        Ok(())
    })
    .await
}

/// Selects one of the two models of this app's own on this Mac. The larger one can be selected
/// before it was downloaded, like the Whisper models.
#[tauri::command]
pub async fn select_local_model(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    model_id: String,
) -> CommandResult {
    let operation = "select_local_model";
    let model = match model_id.as_str() {
        TINY_ASR_MODEL if service.bundled_model_installed() => ModelChoice::TinyAsr,
        TINY_ASR_MODEL => {
            return Err(adapter(
                service.inner(),
                operation,
                "model_files",
                EngineError::BundledModelUnavailable.message_code(),
            ));
        }
        COHERE_MODEL => ModelChoice::Cohere,
        _ => {
            return Err(refused(
                service.inner(),
                operation,
                "request_validation",
                CoreError::InvalidRequest,
            ));
        }
    };
    save(&app, service.inner(), operation, move |settings| {
        settings.model = model;
        Ok(())
    })
    .await
}

/// Keeps the server's API key in the Keychain. The window sends it once and never gets it back.
#[tauri::command]
pub async fn save_server_key(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    key: String,
) -> CommandResult {
    change_key(&app, service.inner(), "save_server_key", move |service| {
        service.save_server_key(&key)
    })
    .await
}

#[tauri::command]
pub async fn delete_server_key(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
) -> CommandResult {
    change_key(&app, service.inner(), "delete_server_key", |service| {
        service.delete_server_key()
    })
    .await
}

/// Gets the key by signing in with Google in the browser. Later snapshots carry the result.
#[tauri::command]
pub async fn sign_in_to_server(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
) -> CommandResult {
    service.start_sign_in(&app).map_err(|_| {
        adapter(
            service.inner(),
            "sign_in_to_server",
            "sign_in_start",
            "server_sign_in_failed",
        )
    })?;
    Ok(service.snapshot())
}

#[tauri::command]
pub async fn cancel_server_sign_in(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
) -> CommandResult {
    service.cancel_sign_in();
    Ok(service.publish(&app))
}

#[tauri::command]
pub async fn select_whisper_model(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    model_id: String,
) -> CommandResult {
    let model = whisper_model(&model_id).ok_or_else(|| {
        refused(
            service.inner(),
            "select_whisper_model",
            "request_validation",
            CoreError::InvalidRequest,
        )
    })?;
    save(
        &app,
        service.inner(),
        "select_whisper_model",
        move |settings| {
            settings.model = ModelChoice::Catalog {
                id: model.id.to_owned(),
            };
            Ok(())
        },
    )
    .await
}

/// Lets the user point transcription at a ggml file of their own.
#[tauri::command]
pub async fn choose_custom_whisper_model(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
) -> CommandResult {
    let operation = "choose_custom_whisper_model";
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Whisper 모델 파일 선택")
        .set_directory(service.models_directory())
        .add_filter("Whisper ggml 모델", &["bin"])
        .pick_file(move |selection| {
            let _ = sender.send(selection);
        });
    let selection = receiver.await.map_err(|_| {
        adapter(
            service.inner(),
            operation,
            "model_dialog",
            "model_dialog_failed",
        )
    })?;
    let Some(selection) = selection else {
        return Ok(service.snapshot());
    };
    let path = selection
        .into_path()
        .ok()
        .filter(|path| validate_custom_model(path).is_ok())
        .and_then(|path| std::fs::canonicalize(path).ok())
        .ok_or_else(|| {
            adapter(
                service.inner(),
                operation,
                "model_validation",
                "whisper_model_invalid",
            )
        })?;
    save(&app, service.inner(), operation, move |settings| {
        settings.model = ModelChoice::Custom { path };
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn choose_transcription_folder(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    folder: TranscriptionFolder,
) -> CommandResult {
    let operation = "choose_transcription_folder";
    refuse_models_change_while_downloading(service.inner(), operation, folder)?;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let title = match folder {
        TranscriptionFolder::Output => "전사 결과 폴더 선택",
        TranscriptionFolder::Models => "전사 모델 폴더 선택",
    };
    let current = service.folder(folder);
    let mut dialog = app.dialog().file().set_title(title);
    if current.is_dir() {
        dialog = dialog.set_directory(current);
    }
    dialog.pick_folder(move |selection| {
        let _ = sender.send(selection);
    });
    let selection = receiver.await.map_err(|_| {
        adapter(
            service.inner(),
            operation,
            "folder_dialog",
            "folder_dialog_failed",
        )
    })?;
    let Some(selection) = selection else {
        return Ok(service.snapshot());
    };
    let path = selection
        .into_path()
        .ok()
        .and_then(|path| service.prepare_folder(&path).ok())
        .ok_or_else(|| {
            adapter(
                service.inner(),
                operation,
                "folder_validation",
                "transcription_folder_invalid",
            )
        })?;
    save(&app, service.inner(), operation, move |settings| {
        set_folder(settings, folder, Some(path));
        Ok(())
    })
    .await
}

/// Puts a folder back to its default.
#[tauri::command]
pub async fn reset_transcription_folder(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    folder: TranscriptionFolder,
) -> CommandResult {
    let operation = "reset_transcription_folder";
    refuse_models_change_while_downloading(service.inner(), operation, folder)?;
    save(&app, service.inner(), operation, move |settings| {
        set_folder(settings, folder, None);
        Ok(())
    })
    .await
}

/// Opens a folder in Finder, creating one that has not been used yet.
#[tauri::command]
pub async fn open_transcription_folder(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    folder: TranscriptionFolder,
) -> Result<(), PublicError> {
    let operation = "open_transcription_folder";
    let path = service.folder(folder);
    let created = match folder {
        TranscriptionFolder::Output => service.create_output_folder(&path),
        TranscriptionFolder::Models => std::fs::create_dir_all(&path),
    };
    created.map_err(|_| {
        let backup_folder_is_gone = folder == TranscriptionFolder::Output
            && service.settings().output_directory.is_none()
            && !service.app_state().destination().is_dir();
        adapter(
            service.inner(),
            operation,
            "folder_create",
            if backup_folder_is_gone {
                "destination_folder_missing"
            } else {
                "open_folder_failed"
            },
        )
    })?;
    app.opener()
        .open_path(path.to_string_lossy().into_owned(), None::<&str>)
        .map_err(|_| {
            adapter(
                service.inner(),
                operation,
                "opener_adapter",
                "open_folder_failed",
            )
        })
}

#[tauri::command]
pub async fn download_model(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
    model_id: String,
) -> CommandResult {
    service.start_download(&app, &model_id).map_err(|error| {
        let message_code = match error {
            CoreError::Busy => "model_download_busy",
            _ => "whisper_model_invalid",
        };
        let public = public_error(message_code, matches!(error, CoreError::Busy));
        service.app_state().report_public_failure(
            "download_model",
            "download_start",
            &public,
            None,
        );
        public
    })?;
    Ok(service.snapshot())
}

#[tauri::command]
pub async fn cancel_model_download(service: State<'_, TranscriptionService>) -> CommandResult {
    service.cancel_download();
    Ok(service.snapshot())
}

/// Retries recordings that failed this session and runs the queue now.
#[tauri::command]
pub async fn transcribe_now(
    app: AppHandle,
    service: State<'_, TranscriptionService>,
) -> CommandResult {
    service.request_run();
    Ok(service.publish(&app))
}

/// Stops the recording being transcribed; the queue picks up again on its next wake.
#[tauri::command]
pub async fn cancel_transcription(service: State<'_, TranscriptionService>) -> CommandResult {
    service.cancel_job();
    Ok(service.snapshot())
}

/// Persists one settings change in a blocking task and publishes the result.
async fn save(
    app: &AppHandle,
    service: &TranscriptionService,
    operation: &'static str,
    change: impl FnOnce(&mut TranscriptionSettings) -> Result<(), CoreError> + Send + 'static,
) -> CommandResult {
    let _save_guard = service.lock_save().await;
    let worker = service.clone();
    let occurred_at = clock::now_string();
    tauri::async_runtime::spawn_blocking(move || worker.update_settings(&occurred_at, change))
        .await
        .map_err(|_| {
            adapter(
                service,
                operation,
                "setting_background_join",
                "setting_save_failed",
            )
        })?
        .map_err(|error| refused(service, operation, "setting_persistence", error))?;
    Ok(service.publish(app))
}

/// Changes the API key in a blocking task and publishes the result.
async fn change_key(
    app: &AppHandle,
    service: &TranscriptionService,
    operation: &'static str,
    change: impl FnOnce(&TranscriptionService) -> Result<(), KeyError> + Send + 'static,
) -> CommandResult {
    let worker = service.clone();
    tauri::async_runtime::spawn_blocking(move || change(&worker))
        .await
        .unwrap_or(Err(KeyError::Storage))
        .map_err(|error| adapter(service, operation, "server_key", error.message_code()))?;
    Ok(service.publish(app))
}

fn set_folder(
    settings: &mut TranscriptionSettings,
    folder: TranscriptionFolder,
    path: Option<std::path::PathBuf>,
) {
    match folder {
        TranscriptionFolder::Output => settings.output_directory = path,
        TranscriptionFolder::Models => settings.models_directory = path,
    }
}

/// A model download writes into the models folder it started with, so that folder cannot move
/// underneath it.
fn refuse_models_change_while_downloading(
    service: &TranscriptionService,
    operation: &'static str,
    folder: TranscriptionFolder,
) -> Result<(), PublicError> {
    if folder == TranscriptionFolder::Models && service.download_active() {
        return Err(adapter(
            service,
            operation,
            "download_active",
            "model_download_busy",
        ));
    }
    Ok(())
}

fn refused(
    service: &TranscriptionService,
    operation: &'static str,
    stage: &'static str,
    error: CoreError,
) -> PublicError {
    service
        .app_state()
        .report_failure(operation, stage, &error, None, None);
    error.public(None)
}

fn adapter(
    service: &TranscriptionService,
    operation: &'static str,
    stage: &'static str,
    message_code: &str,
) -> PublicError {
    let public = public_error(message_code, true);
    service
        .app_state()
        .report_public_failure(operation, stage, &public, None);
    public
}

#[cfg(test)]
mod tests {
    use super::REGISTERED_COMMANDS;

    #[test]
    fn transcription_commands_take_no_paths_or_arbitrary_settings() {
        let source = include_str!("commands.rs");
        let command_source = source.split("#[cfg(test)]").next().unwrap();
        for forbidden in [
            "set_setting",
            "setting_key",
            "path: String",
            "path: PathBuf",
            "Command::",
            "std::process",
        ] {
            assert!(
                !command_source.contains(forbidden),
                "transcription commands must not contain {forbidden}"
            );
        }
        for command in REGISTERED_COMMANDS {
            assert!(
                command_source.contains(&format!("pub async fn {command}(")),
                "{command} is listed but not defined as an async command"
            );
        }
    }
}
