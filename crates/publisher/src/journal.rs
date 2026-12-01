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
    #[error("State store error: {0}")]
    StateStore(#[from] state_store::StateStoreError),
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

    pub fn from_db(s: &str) -> Self {
        match s {
            "PREIMAGE_BACKED_UP" => Self::PreimageBackedUp,
            "REPLACED" => Self::Replaced,
            "ROLLED_BACK" => Self::RolledBack,
            "CLEANED_UP" => Self::CleanedUp,
            _ => Self::Prepared,
        }
    }
}

/// Identity and hash evidence bound to a publish journal entry (Spec §17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TargetIdentityEvidence {
    pub target_volume_id: Option<String>,
    pub target_file_id: Option<String>,
    pub observed_before_hash: Option<String>,
    pub intended_after_hash: Option<String>,
    pub target_existed: Option<bool>,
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
    pub evidence: TargetIdentityEvidence,
}

/// Transactional per-file publish journal (Spec §17, §17.1, §17.2).
pub struct PublishJournal;

impl PublishJournal {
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

    #[allow(clippy::too_many_arguments)]
    pub fn record_file_prepared(
        conn: &Connection,
        batch_id: BatchId,
        relative_path: &Path,
        change_type: ChangeType,
        before_blob: Option<&str>,
        after_blob: Option<&str>,
        backup_path: Option<&Path>,
        temporary_path: Option<&Path>,
        evidence: &TargetIdentityEvidence,
    ) -> Result<String, JournalError> {
        let journal_id = format!("pj-{}", uuid::Uuid::now_v7());
        let now = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        conn.execute(
            "INSERT INTO publish_journal (
                journal_id, batch_id, relative_path, change_type, before_blob, after_blob,
                backup_path, temporary_path, step, created_at, updated_at,
                target_volume_id, target_file_id, observed_before_hash, intended_after_hash, target_existed
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'PREPARED', ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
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
                evidence.target_volume_id,
                evidence.target_file_id,
                evidence.observed_before_hash,
                evidence.intended_after_hash,
                evidence.target_existed.map(|b| b as i64),
            ],
        )?;
        Ok(journal_id)
    }

    /// Updates identity evidence after the target is opened/observed (pre-mutation).
    pub fn bind_target_evidence(
        conn: &Connection,
        journal_id: &str,
        evidence: &TargetIdentityEvidence,
    ) -> Result<(), JournalError> {
        let now = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        conn.execute(
            "UPDATE publish_journal SET
                target_volume_id = ?1,
                target_file_id = ?2,
                observed_before_hash = ?3,
                intended_after_hash = ?4,
                target_existed = ?5,
                updated_at = ?6
             WHERE journal_id = ?7",
            params![
                evidence.target_volume_id,
                evidence.target_file_id,
                evidence.observed_before_hash,
                evidence.intended_after_hash,
                evidence.target_existed.map(|b| b as i64),
                now,
                journal_id,
            ],
        )?;
        Ok(())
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
            "SELECT journal_id, batch_id, relative_path, change_type, before_blob, after_blob,
                    backup_path, temporary_path, step,
                    target_volume_id, target_file_id, observed_before_hash, intended_after_hash, target_existed
             FROM publish_journal WHERE batch_id = ?1 ORDER BY created_at ASC",
        )?;

        let rows = stmt.query_map(params![batch_id.to_string()], |r| {
            let step_str: String = r.get(8)?;
            let step = FilePublishStep::from_db(&step_str);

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

            let target_existed: Option<i64> = r.get(13)?;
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
                evidence: TargetIdentityEvidence {
                    target_volume_id: r.get(9)?,
                    target_file_id: r.get(10)?,
                    observed_before_hash: r.get(11)?,
                    intended_after_hash: r.get(12)?,
                    target_existed: target_existed.map(|v| v != 0),
                },
            })
        })?;

        let mut list = Vec::new();
        for r in rows {
            list.push(r?);
        }
        Ok(list)
    }
}
