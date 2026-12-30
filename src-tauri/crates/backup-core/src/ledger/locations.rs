//! Which backup folder each file is in, and moving to another folder.

use rusqlite::{Transaction, params};
use std::path::{Path, PathBuf};

use crate::error::CoreError;
use crate::initial_setup::{DESTINATION_IDENTITY_SETTING, DESTINATION_SETTING};
use crate::initial_setup::{INITIAL_SETUP_SETTING, InitialSetupMarker};

use super::Ledger;
use super::sql::path_text;

/// A backed-up file as a folder change looks for it: by place and size, not by content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedFile {
    pub id: String,
    pub relative_path: PathBuf,
    pub byte_count: u64,
    pub is_recording: bool,
    pub in_current_folder: bool,
}

/// What the settings store about a backup folder.
#[derive(Debug, Clone, Copy)]
pub struct DestinationRecord<'a> {
    pub path_json: &'a str,
    /// What finds the folder again after a move. None forgets what an earlier folder had.
    pub identity_json: Option<&'a str>,
    pub require_settings_review: bool,
    pub updated_at: &'a str,
}

impl Ledger {
    /// Whether a recording or companion other than `except_id` has this relative path, in the
    /// current backup folder or an earlier one.
    pub fn relative_path_is_taken(
        &self,
        relative_path: &Path,
        except_id: Option<&str>,
    ) -> Result<bool, CoreError> {
        self.connection
            .query_row(
                r#"SELECT EXISTS(SELECT 1 FROM recordings
                                 WHERE destination_relative_path = ?1 AND id IS NOT ?2)
                       OR EXISTS(SELECT 1 FROM additional_files
                                 WHERE artifact_relative_path = ?1 AND id IS NOT ?2)"#,
                params![path_text(relative_path)?, except_id],
                |row| row.get(0),
            )
            .map_err(CoreError::Ledger)
    }

    /// How many recordings the current backup folder holds, and their size.
    pub fn current_folder_totals(&self) -> Result<(u64, u64), CoreError> {
        let (count, bytes) = self
            .connection
            .query_row(
                r#"SELECT COUNT(*), IFNULL(SUM(destination_size), 0) FROM recordings
                   WHERE archive_root IS NULL"#,
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .map_err(CoreError::Ledger)?;
        u64::try_from(count)
            .and_then(|count| Ok((count, u64::try_from(bytes)?)))
            .map_err(|_| CoreError::LedgerCorrupt)
    }

    pub fn archived_files(&self) -> Result<Vec<ArchivedFile>, CoreError> {
        let mut statement = self
            .connection
            .prepare(
                r#"SELECT id, destination_relative_path, destination_size, 1, archive_root IS NULL
                   FROM recordings
                   UNION ALL
                   SELECT id, artifact_relative_path, artifact_size, 0, archive_root IS NULL
                   FROM additional_files"#,
            )
            .map_err(CoreError::Ledger)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(2)?,
                    ArchivedFile {
                        id: row.get(0)?,
                        relative_path: PathBuf::from(row.get::<_, String>(1)?),
                        byte_count: 0,
                        is_recording: row.get(3)?,
                        in_current_folder: row.get(4)?,
                    },
                ))
            })
            .map_err(CoreError::Ledger)?;
        rows.map(|row| {
            let (byte_count, file) = row.map_err(CoreError::Ledger)?;
            Ok(ArchivedFile {
                byte_count: u64::try_from(byte_count).map_err(|_| CoreError::LedgerCorrupt)?,
                ..file
            })
        })
        .collect()
    }

    /// Stores where the backup folder is. The files stay in it, so no row changes.
    pub fn persist_destination(&mut self, record: DestinationRecord<'_>) -> Result<(), CoreError> {
        let transaction = self.connection.transaction().map_err(CoreError::Ledger)?;
        store_destination(&transaction, record)?;
        transaction.commit().map_err(CoreError::Ledger)
    }

    /// Makes `new_root` the backup folder. The files in `found_ids` are in it; every other file of
    /// the current folder stays recorded in `old_root`. One transaction, because a row read against
    /// the wrong folder looks like a lost backup.
    pub fn change_destination(
        &mut self,
        record: DestinationRecord<'_>,
        old_root: &Path,
        new_root: &Path,
        found_ids: &[String],
    ) -> Result<(), CoreError> {
        let old_root = path_text(old_root)?;
        let new_root = path_text(new_root)?;
        let transaction = self.connection.transaction().map_err(CoreError::Ledger)?;
        for table in ["recordings", "additional_files"] {
            transaction
                .execute(
                    &format!("UPDATE {table} SET archive_root = ?1 WHERE archive_root IS NULL"),
                    [old_root],
                )
                .map_err(CoreError::Ledger)?;
            transaction
                .execute(
                    &format!("UPDATE {table} SET archive_root = NULL WHERE archive_root = ?1"),
                    [new_root],
                )
                .map_err(CoreError::Ledger)?;
            let mut found = transaction
                .prepare(&format!(
                    "UPDATE {table} SET archive_root = NULL WHERE id = ?1"
                ))
                .map_err(CoreError::Ledger)?;
            for id in found_ids {
                found.execute([id]).map_err(CoreError::Ledger)?;
            }
        }
        store_destination(&transaction, record)?;
        transaction.commit().map_err(CoreError::Ledger)
    }
}

fn store_destination(
    transaction: &Transaction<'_>,
    record: DestinationRecord<'_>,
) -> Result<(), CoreError> {
    let review = record
        .require_settings_review
        .then_some(InitialSetupMarker::SettingsReviewPending.encode());
    let settings = [
        (DESTINATION_SETTING, record.path_json),
        (
            DESTINATION_IDENTITY_SETTING,
            record.identity_json.unwrap_or("null"),
        ),
    ];
    for (key, value) in settings
        .into_iter()
        .chain(review.map(|value| (INITIAL_SETUP_SETTING, value)))
    {
        transaction
            .execute(
                r#"INSERT INTO settings(key, value_json, updated_at) VALUES (?1, ?2, ?3)
                   ON CONFLICT(key) DO UPDATE SET
                     value_json = excluded.value_json,
                     updated_at = excluded.updated_at"#,
                params![key, value, record.updated_at],
            )
            .map_err(CoreError::Ledger)?;
    }
    Ok(())
}
