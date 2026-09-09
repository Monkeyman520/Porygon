use crate::command::{ConstrainedGitRunner, GitError};
use crate::journal::{JournalError, WorktreeJournal};
use domain::BatchId;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("Git error: {0}")]
    Git(#[from] GitError),
    #[error("Journal error: {0}")]
    Journal(#[from] JournalError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Worktree directory already exists: {0}")]
    AlreadyExists(PathBuf),
    #[error("Worktree directory not found: {0}")]
    NotFound(PathBuf),
}

/// Managed Git worktree handle.
#[derive(Debug, Clone)]
pub struct ManagedWorktree {
    pub worktree_id: String,
    pub batch_id: BatchId,
    pub worktree_path: PathBuf,
    pub branch_name: Option<String>,
}

/// Worktree manager providing safe detached locked worktrees with durable ownership journaling (Spec §10.3, §13.1, §13.2).
pub struct WorktreeManager {
    repo_dir: PathBuf,
    git_runner: ConstrainedGitRunner,
}

impl WorktreeManager {
    pub fn new(repo_dir: impl AsRef<Path>) -> Self {
        Self {
            repo_dir: repo_dir.as_ref().to_path_buf(),
            git_runner: ConstrainedGitRunner::default(),
        }
    }

    pub fn repo_dir(&self) -> &Path {
        &self.repo_dir
    }

    /// Creates a detached, locked worktree without checkout (`git worktree add --no-checkout --detach --lock`).
    /// Journal records the creation in SQLite before returning.
    pub fn create_detached_locked_worktree(
        &self,
        db_conn: &Connection,
        batch_id: BatchId,
        dest_dir: &Path,
        commit_ish: &str,
        lock_reason: Option<&str>,
    ) -> Result<ManagedWorktree, WorktreeError> {
        let worktree_id = format!("wt-{}", uuid::Uuid::now_v7());
        let dest_str = dest_dir.to_string_lossy().to_string();

        let reason_arg = format!(
            "--reason={}",
            lock_reason.unwrap_or("Unified runtime batch")
        );

        // git worktree add --no-checkout --detach --lock --reason=... <path> <commit-ish>
        let args = [
            "worktree",
            "add",
            "--no-checkout",
            "--detach",
            "--lock",
            &reason_arg,
            &dest_str,
            commit_ish,
        ];

        self.git_runner.run_git(&self.repo_dir, &args)?;

        // Record in ownership journal
        WorktreeJournal::record_worktree_created(
            db_conn,
            &worktree_id,
            batch_id,
            dest_dir,
            None,
            lock_reason,
        )?;

        Ok(ManagedWorktree {
            worktree_id,
            batch_id,
            worktree_path: dest_dir.to_path_buf(),
            branch_name: None,
        })
    }

    /// Unlocks and removes a runtime-owned worktree, recording removal in the journal.
    pub fn remove_worktree(
        &self,
        db_conn: &Connection,
        dest_dir: &Path,
    ) -> Result<(), WorktreeError> {
        let dest_str = dest_dir.to_string_lossy().to_string();

        // 1. Unlock worktree
        let _ = self
            .git_runner
            .run_git(&self.repo_dir, &["worktree", "unlock", &dest_str]);

        // 2. Remove worktree
        let _ = self.git_runner.run_git(
            &self.repo_dir,
            &["worktree", "remove", "--force", &dest_str],
        );

        // 3. Clean physical directory if still present
        if dest_dir.exists() {
            let _ = std::fs::remove_dir_all(dest_dir);
        }

        // 4. Update ownership journal
        WorktreeJournal::record_worktree_removed(db_conn, dest_dir)?;

        Ok(())
    }

    /// Recovers and cleans up only runtime-owned worktrees that were left ACTIVE (e.g. following a daemon crash).
    /// Never uses `git worktree prune` to avoid disturbing user-managed or external worktrees.
    pub fn recover_active_worktrees(&self, db_conn: &Connection) -> Result<usize, WorktreeError> {
        let active = WorktreeJournal::list_active_worktrees(db_conn)?;
        let count = active.len();

        for record in active {
            let _ = self.remove_worktree(db_conn, &record.worktree_path);
        }

        Ok(count)
    }
}
