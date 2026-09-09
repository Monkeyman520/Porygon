use domain::BatchId;
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};
use thiserror::Error;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

#[derive(Debug, Error)]
pub enum JournalError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Worktree not found in journal: {0}")]
    NotFound(String),
}

/// Status of a managed worktree in the ownership journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeStatus {
    Active,
    Removed,
}

impl WorktreeStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Removed => "REMOVED",
        }
    }
}

/// Durable record of a runtime-owned worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeJournalRecord {
    pub worktree_id: String,
    pub batch_id: BatchId,
    pub worktree_path: PathBuf,
    pub branch_name: Option<String>,
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub status: WorktreeStatus,
    pub created_at: String,
    pub updated_at: String,
}

/// Durable ownership journal tracking worktree creation, locks, object writes, and ref updates (Spec §13.1).
/// Guarantees that daemon restarts and recovery only unlock and clean up runtime-owned worktrees,
/// never using `git worktree prune` to guess ownership.
pub struct WorktreeJournal;

impl WorktreeJournal {
    /// Ensures journal table exists in the database connection.
    pub fn init(conn: &Connection) -> Result<(), JournalError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS worktree_journal (
                worktree_id TEXT PRIMARY KEY,
                batch_id TEXT NOT NULL,
                worktree_path TEXT NOT NULL UNIQUE,
                branch_name TEXT,
                locked INTEGER NOT NULL DEFAULT 1,
                lock_reason TEXT,
                status TEXT NOT NULL CHECK (status IN ('ACTIVE', 'REMOVED')),
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_worktree_journal_batch ON worktree_journal(batch_id);
            CREATE INDEX IF NOT EXISTS idx_worktree_journal_status ON worktree_journal(status);",
        )?;
        Ok(())
    }

    /// Records worktree creation and locking.
    pub fn record_worktree_created(
        conn: &Connection,
        worktree_id: &str,
        batch_id: BatchId,
        worktree_path: &Path,
        branch_name: Option<&str>,
        lock_reason: Option<&str>,
    ) -> Result<(), JournalError> {
        let now = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        conn.execute(
            "INSERT INTO worktree_journal (
                worktree_id, batch_id, worktree_path, branch_name, locked, lock_reason, status, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, 1, ?5, 'ACTIVE', ?6, ?7)",
            params![
                worktree_id,
                batch_id.to_string(),
                worktree_path.to_string_lossy().to_string(),
                branch_name,
                lock_reason,
                now,
                now,
            ],
        )?;
        Ok(())
    }

    /// Records that a worktree was cleanly removed.
    pub fn record_worktree_removed(
        conn: &Connection,
        worktree_path: &Path,
    ) -> Result<(), JournalError> {
        let now = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        conn.execute(
            "UPDATE worktree_journal SET status = 'REMOVED', locked = 0, updated_at = ?1 WHERE worktree_path = ?2",
            params![now, worktree_path.to_string_lossy().to_string()],
        )?;
        Ok(())
    }

    /// Lists all runtime-owned worktrees that are currently ACTIVE (for startup recovery).
    pub fn list_active_worktrees(
        conn: &Connection,
    ) -> Result<Vec<WorktreeJournalRecord>, JournalError> {
        let mut stmt = conn.prepare(
            "SELECT worktree_id, batch_id, worktree_path, branch_name, locked, lock_reason, status, created_at, updated_at
             FROM worktree_journal WHERE status = 'ACTIVE'",
        )?;

        let rows = stmt.query_map([], |r| {
            let batch_str: String = r.get(1)?;
            let batch_uuid = uuid::Uuid::parse_str(&batch_str).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            let status_str: String = r.get(6)?;
            let status = if status_str == "ACTIVE" {
                WorktreeStatus::Active
            } else {
                WorktreeStatus::Removed
            };

            Ok(WorktreeJournalRecord {
                worktree_id: r.get(0)?,
                batch_id: BatchId::from_uuid(batch_uuid),
                worktree_path: PathBuf::from(r.get::<_, String>(2)?),
                branch_name: r.get(3)?,
                locked: r.get::<_, i64>(4)? != 0,
                lock_reason: r.get(5)?,
                status,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
            })
        })?;

        let mut list = Vec::new();
        for r in rows {
            list.push(r?);
        }
        Ok(list)
    }
}
