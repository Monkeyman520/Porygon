use domain::{BatchId, ChangeType};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

#[derive(Debug, Error)]
pub enum JournalError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Journal entry not found: {0}")]
    NotFound(String),
}

/// Progress status for individual file publishing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FilePublishStep {
    Prepared,
    PreimageBackedUp,
    Replaced,
    RolledBack,
    CleanedUp,
}

impl FilePublishStep {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Prepared => "PREPARED",
            Self::PreimageBackedUp => "PREIMAGE_BACKED_UP",
            Self::Replaced => "REPLACED",
            Self::RolledBack => "ROLLED_BACK",
            Self::CleanedUp => "CLEANED_UP",
        }
    }
}

/// Durable per-file record in the publish journal (Spec §17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePublishRecord {
    pub journal_id: String,
    pub batch_id: BatchId,
    pub relative_path: PathBuf,
    pub change_type: ChangeType,
    pub before_blob: Option<String>,
    pub after_blob: Option<String>,
    pub backup_path: Option<PathBuf>,
    pub temporary_path: Option<PathBuf>,
    pub step: FilePublishStep,
}

/// Transactional per-file publish journal (Spec §17, §17.1, §17.2).
pub struct PublishJournal;

impl PublishJournal {
    pub fn init(conn: &Connection) -> Result<(), JournalError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS publish_journal (
                journal_id TEXT PRIMARY KEY,
                batch_id TEXT NOT NULL,
                relative_path TEXT NOT NULL,
                change_type TEXT NOT NULL,
                before_blob TEXT,
                after_blob TEXT,
                backup_path TEXT,
                temporary_path TEXT,
                step TEXT NOT NULL CHECK (step IN ('PREPARED', 'PREIMAGE_BACKED_UP', 'REPLACED', 'ROLLED_BACK', 'CLEANED_UP')),
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_publish_journal_batch ON publish_journal(batch_id);

            CREATE TABLE IF NOT EXISTS publish_barriers (
                batch_id TEXT PRIMARY KEY,
                barrier TEXT NOT NULL CHECK (barrier IN ('START_PUBLISH', 'COMMIT_DECIDED', 'PUBLISHED', 'ROLLBACK_DECIDED', 'ROLLED_BACK', 'RECOVERY_REQUIRED')),
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )?;
        Ok(())
    }

    pub fn record_barrier(
        conn: &Connection,
        batch_id: BatchId,
        barrier: &str,
    ) -> Result<(), JournalError> {
        let now = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        conn.execute(
            "INSERT INTO publish_barriers (batch_id, barrier, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(batch_id) DO UPDATE SET barrier = ?2, updated_at = ?4",
            params![batch_id.to_string(), barrier, now, now],
        )?;
        Ok(())
    }

    pub fn get_barrier(
        conn: &Connection,
        batch_id: BatchId,
    ) -> Result<Option<String>, JournalError> {
        let mut stmt = conn.prepare("SELECT barrier FROM publish_barriers WHERE batch_id = ?1")?;
        let mut rows = stmt.query(params![batch_id.to_string()])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn record_file_prepared(
        conn: &Connection,
        batch_id: BatchId,
        relative_path: &Path,
        change_type: ChangeType,
        before_blob: Option<&str>,
        after_blob: Option<&str>,
        backup_path: Option<&Path>,
        temporary_path: Option<&Path>,
    ) -> Result<String, JournalError> {
        let journal_id = format!("pj-{}", uuid::Uuid::now_v7());
        let now = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        conn.execute(
            "INSERT INTO publish_journal (
                journal_id, batch_id, relative_path, change_type, before_blob, after_blob,
                backup_path, temporary_path, step, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'PREPARED', ?9, ?10)",
            params![
                journal_id,
                batch_id.to_string(),
                relative_path.to_string_lossy().to_string(),
                format!("{:?}", change_type),
                before_blob,
                after_blob,
                backup_path.map(|p| p.to_string_lossy().to_string()),
                temporary_path.map(|p| p.to_string_lossy().to_string()),
                now,
                now,
            ],
        )?;
        Ok(journal_id)
    }

    pub fn update_step(
        conn: &Connection,
        journal_id: &str,
        step: FilePublishStep,
    ) -> Result<(), JournalError> {
        let now = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        conn.execute(
            "UPDATE publish_journal SET step = ?1, updated_at = ?2 WHERE journal_id = ?3",
            params![step.as_str(), now, journal_id],
        )?;
        Ok(())
    }

    pub fn list_files_for_batch(
        conn: &Connection,
        batch_id: BatchId,
    ) -> Result<Vec<FilePublishRecord>, JournalError> {
        let mut stmt = conn.prepare(
            "SELECT journal_id, batch_id, relative_path, change_type, before_blob, after_blob, backup_path, temporary_path, step
             FROM publish_journal WHERE batch_id = ?1 ORDER BY created_at ASC",
        )?;

        let rows = stmt.query_map(params![batch_id.to_string()], |r| {
            let step_str: String = r.get(8)?;
            let step = match step_str.as_str() {
                "PREIMAGE_BACKED_UP" => FilePublishStep::PreimageBackedUp,
                "REPLACED" => FilePublishStep::Replaced,
                "ROLLED_BACK" => FilePublishStep::RolledBack,
                "CLEANED_UP" => FilePublishStep::CleanedUp,
                _ => FilePublishStep::Prepared,
            };

            let ct_str: String = r.get(3)?;
            let change_type = match ct_str.as_str() {
                "Create" => ChangeType::Create,
                "Replace" => ChangeType::Replace,
                "ApplyPatch" => ChangeType::ApplyPatch,
                "Delete" => ChangeType::Delete,
                "Rename" => ChangeType::Rename,
                "ChangeMode" => ChangeType::ChangeMode,
                "ChangeSymlink" => ChangeType::ChangeSymlink,
                _ => ChangeType::Replace,
            };

            Ok(FilePublishRecord {
                journal_id: r.get(0)?,
                batch_id,
                relative_path: PathBuf::from(r.get::<_, String>(2)?),
                change_type,
                before_blob: r.get(4)?,
                after_blob: r.get(5)?,
                backup_path: r.get::<_, Option<String>>(6)?.map(PathBuf::from),
                temporary_path: r.get::<_, Option<String>>(7)?.map(PathBuf::from),
                step,
            })
        })?;

        let mut list = Vec::new();
        for r in rows {
            list.push(r?);
        }
        Ok(list)
    }
}
