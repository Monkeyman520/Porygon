use crate::journal::{FilePublishStep, JournalError, PublishJournal};
use crate::platform::atomic_replace_file;
use domain::{BatchId, BatchState};
use rusqlite::Connection;
use state_store::StateStoreWriter;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RecoveryError {
    #[error("Journal error: {0}")]
    Journal(#[from] JournalError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Platform error: {0}")]
    Platform(#[from] crate::platform::PlatformError),
    #[error("State store error: {0}")]
    StateStore(#[from] state_store::StateStoreError),
}

/// Post-crash publish recovery reconciler (Spec §17.2, AE4).
/// - Before `COMMIT_DECIDED`: Rolls back all touched files to their backup preimages.
/// - After `COMMIT_DECIDED`: Rolls forward metadata and cleanup; never rolls back.
pub struct PublishRecoveryCoordinator {
    workspace_root: PathBuf,
    state_store: Arc<StateStoreWriter>,
}

impl PublishRecoveryCoordinator {
    pub fn new(workspace_root: impl AsRef<Path>, state_store: Arc<StateStoreWriter>) -> Self {
        Self {
            workspace_root: workspace_root.as_ref().to_path_buf(),
            state_store,
        }
    }

    pub fn reconcile_batch(
        &self,
        db_conn: &Connection,
        batch_id: BatchId,
    ) -> Result<String, RecoveryError> {
        let barrier = PublishJournal::get_barrier(db_conn, batch_id)?;
        let files = PublishJournal::list_files_for_batch(db_conn, batch_id)?;

        match barrier.as_deref() {
            Some("COMMIT_DECIDED") | Some("PUBLISHED") => {
                // Post-commit roll forward: ensure Published state and clean up backups
                for record in files {
                    if let Some(ref bp) = record.backup_path {
                        let _ = fs::remove_file(bp);
                    }
                    if let Some(ref tp) = record.temporary_path {
                        let _ = fs::remove_file(tp);
                    }
                    let _ = PublishJournal::update_step(
                        db_conn,
                        &record.journal_id,
                        FilePublishStep::CleanedUp,
                    );
                }

                PublishJournal::record_barrier(db_conn, batch_id, "PUBLISHED")?;
                self.state_store
                    .update_batch_state(batch_id, BatchState::Published)?;
                Ok("ROLLED_FORWARD".to_string())
            }

            Some("START_PUBLISH") | Some("ROLLBACK_DECIDED") | None => {
                // Pre-commit rollback: restore preimages from backups
                PublishJournal::record_barrier(db_conn, batch_id, "ROLLBACK_DECIDED")?;

                for record in files {
                    let target_path = self.workspace_root.join(&record.relative_path);

                    if record.step == FilePublishStep::Replaced {
                        if let Some(ref backup) = record.backup_path {
                            if backup.exists() {
                                // Restore original preimage from backup
                                let _ = atomic_replace_file(&target_path, backup, None);
                            } else {
                                // Created file without prior backup: remove created file
                                let _ = fs::remove_file(&target_path);
                            }
                        }
                    }

                    if let Some(ref tp) = record.temporary_path {
                        let _ = fs::remove_file(tp);
                    }
                    let _ = PublishJournal::update_step(
                        db_conn,
                        &record.journal_id,
                        FilePublishStep::RolledBack,
                    );
                }

                PublishJournal::record_barrier(db_conn, batch_id, "ROLLED_BACK")?;
                self.state_store
                    .update_batch_state(batch_id, BatchState::Open)?;
                Ok("ROLLED_BACK".to_string())
            }

            Some(other) => Ok(format!("ALREADY_{other}")),
        }
    }
}
