use crate::journal::{FilePublishStep, JournalError, PublishJournal};
use crate::platform::{atomic_replace_file, observe_target_identity};
use domain::{BatchId, BatchState};
use rusqlite::Connection;
use state_store::StateStoreWriter;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

/// Returns true when the live target still matches journaled evidence (Spec §17).
/// Unknown/missing evidence fails open to conflict (manual recovery), not silent overwrite.
fn observed_state_matches_journal(
    target_path: &Path,
    record: &crate::journal::FilePublishRecord,
) -> bool {
    let observed = match observe_target_identity(target_path) {
        Ok(o) => o,
        Err(_) => return false,
    };

    let ev = &record.evidence;

    // Existence must match what was journaled when evidence is present.
    if let Some(existed) = ev.target_existed {
        if observed.existed != existed {
            return false;
        }
    }

    // If we journaled a post-replacement hash (intended after) and the file exists,
    // it should match — the replacement already applied.
    if let (Some(intended), Some(actual)) = (&ev.intended_after_hash, &observed.content_hash) {
        if actual != intended {
            // May still be preimage if replacement failed mid-way; allow if preimage matches.
            if let Some(pre) = &ev.observed_before_hash {
                return actual == pre;
            }
            return false;
        }
    } else if let (Some(pre), Some(actual)) = (&ev.observed_before_hash, &observed.content_hash) {
        // Replacement not yet visible: live content must still be the journaled preimage.
        if actual != pre {
            return false;
        }
    }

    // File ID mismatch (when both known) means the path now points at a different object.
    if let (Some(jid), Some(oid)) = (&ev.target_file_id, &observed.file_id) {
        if jid != oid {
            // Content may still match if file was recreated with same bytes; prefer content match.
            if let (Some(intended), Some(actual)) =
                (&ev.intended_after_hash, &observed.content_hash)
            {
                if actual == intended {
                    return true;
                }
            }
            return false;
        }
    }

    true
}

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

    /// Reconciles a batch's publish journal using `StateStoreWriter` / `StateStoreReader`
    /// without opening a secondary raw SQLite write connection.
    pub fn reconcile_batch_durable(&self, batch_id: BatchId) -> Result<String, RecoveryError> {
        let reader = self.state_store.reader();
        let barrier = reader.get_publish_barrier(batch_id)?;
        let rows = reader.list_publish_files_for_batch(batch_id)?;
        let files: Vec<crate::journal::FilePublishRecord> = rows
            .into_iter()
            .map(|r| {
                let change_type = match r.change_type.as_str() {
                    "Create" => domain::ChangeType::Create,
                    "Replace" => domain::ChangeType::Replace,
                    "ApplyPatch" => domain::ChangeType::ApplyPatch,
                    "Delete" => domain::ChangeType::Delete,
                    "Rename" => domain::ChangeType::Rename,
                    "ChangeMode" => domain::ChangeType::ChangeMode,
                    "ChangeSymlink" => domain::ChangeType::ChangeSymlink,
                    _ => domain::ChangeType::Replace,
                };
                crate::journal::FilePublishRecord {
                    journal_id: r.journal_id,
                    batch_id: r.batch_id,
                    relative_path: PathBuf::from(r.relative_path),
                    change_type,
                    before_blob: r.before_blob,
                    after_blob: r.after_blob,
                    backup_path: r.backup_path.map(PathBuf::from),
                    temporary_path: r.temporary_path.map(PathBuf::from),
                    step: FilePublishStep::from_db(&r.step),
                    evidence: crate::journal::TargetIdentityEvidence {
                        target_volume_id: r.evidence.target_volume_id,
                        target_file_id: r.evidence.target_file_id,
                        observed_before_hash: r.evidence.observed_before_hash,
                        intended_after_hash: r.evidence.intended_after_hash,
                        target_existed: r.evidence.target_existed,
                    },
                }
            })
            .collect();

        match barrier.as_deref() {
            Some("COMMIT_DECIDED") | Some("PUBLISHED") => {
                for record in files {
                    if let Some(ref bp) = record.backup_path {
                        let _ = fs::remove_file(bp);
                    }
                    if let Some(ref tp) = record.temporary_path {
                        let _ = fs::remove_file(tp);
                    }
                    let _ = self.state_store.update_publish_file_step(
                        &record.journal_id,
                        FilePublishStep::CleanedUp.as_str(),
                    );
                }

                self.state_store
                    .record_publish_barrier(batch_id, "PUBLISHED")?;
                self.state_store
                    .update_batch_state(batch_id, BatchState::Published)?;
                Ok("ROLLED_FORWARD".to_string())
            }

            Some("START_PUBLISH") | Some("ROLLBACK_DECIDED") | None => {
                self.state_store
                    .record_publish_barrier(batch_id, "ROLLBACK_DECIDED")?;

                for record in files {
                    let target_path = match platform_fs::resolve_confined_path(
                        &self.workspace_root,
                        &record.relative_path,
                    ) {
                        Ok(p) => p,
                        Err(e) => {
                            return Err(RecoveryError::Platform(
                                crate::platform::PlatformError::ReplacementFailed(format!(
                                    "confinement failed for '{}': {e}",
                                    record.relative_path.display()
                                )),
                            ));
                        }
                    };

                    if record.step == FilePublishStep::Replaced {
                        if !observed_state_matches_journal(&target_path, &record) {
                            self.state_store
                                .record_publish_barrier(batch_id, "RECOVERY_REQUIRED")?;
                            self.state_store
                                .update_batch_state(batch_id, BatchState::RecoveryRequired)?;
                            return Ok("MANUAL_RECOVERY_REQUIRED".to_string());
                        }

                        if let Some(ref backup) = record.backup_path {
                            if backup.exists() {
                                let _ = atomic_replace_file(&target_path, backup, None);
                            } else {
                                let _ = fs::remove_file(&target_path);
                            }
                        }
                    }

                    if let Some(ref tp) = record.temporary_path {
                        let _ = fs::remove_file(tp);
                    }
                    let _ = self.state_store.update_publish_file_step(
                        &record.journal_id,
                        FilePublishStep::RolledBack.as_str(),
                    );
                }

                self.state_store
                    .record_publish_barrier(batch_id, "ROLLED_BACK")?;
                self.state_store
                    .update_batch_state(batch_id, BatchState::Open)?;
                Ok("ROLLED_BACK".to_string())
            }

            Some(other) => Ok(format!("ALREADY_{other}")),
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
                PublishJournal::record_barrier(db_conn, batch_id, "ROLLBACK_DECIDED")?;

                for record in files {
                    let target_path = match platform_fs::resolve_confined_path(
                        &self.workspace_root,
                        &record.relative_path,
                    ) {
                        Ok(p) => p,
                        Err(e) => {
                            return Err(RecoveryError::Platform(
                                crate::platform::PlatformError::ReplacementFailed(format!(
                                    "confinement failed for '{}': {e}",
                                    record.relative_path.display()
                                )),
                            ));
                        }
                    };

                    if record.step == FilePublishStep::Replaced {
                        if !observed_state_matches_journal(&target_path, &record) {
                            PublishJournal::record_barrier(db_conn, batch_id, "RECOVERY_REQUIRED")?;
                            self.state_store
                                .update_batch_state(batch_id, BatchState::RecoveryRequired)?;
                            return Ok("MANUAL_RECOVERY_REQUIRED".to_string());
                        }

                        if let Some(ref backup) = record.backup_path {
                            if backup.exists() {
                                let _ = atomic_replace_file(&target_path, backup, None);
                            } else {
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
