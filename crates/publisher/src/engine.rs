use crate::approval::{ApprovalError, HumanApprovalRecord};
use crate::journal::{FilePublishStep, JournalError, PublishJournal};
use crate::platform::atomic_replace_file;
use crate::review::CanonicalReviewArtifact;
use content_store::BlobStore;
use domain::{BatchId, BatchState, ChangeType};
use rusqlite::Connection;
use state_store::StateStoreWriter;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PublishError {
    #[error("Approval error: {0}")]
    Approval(#[from] ApprovalError),
    #[error("Journal error: {0}")]
    Journal(#[from] JournalError),
    #[error("Platform replace error: {0}")]
    Platform(#[from] crate::platform::PlatformError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Pre-publish conflict: file {path} was modified externally (expected hash {expected})")]
    ConflictDetected { path: PathBuf, expected: String },
    #[error("Recovery required: {0}")]
    RecoveryRequired(String),
}

/// Fault injection point for publish recovery testing (AE4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishFaultPoint {
    None,
    CrashBeforeCommitDecided,
    CrashAfterCommitDecided,
}

/// The transactional publish execution engine (Spec §17, §17.1, §17.2).
pub struct PublishEngine {
    workspace_root: PathBuf,
    backup_scratch_dir: PathBuf,
    blob_store: Arc<BlobStore>,
    state_store: Arc<StateStoreWriter>,
    encryption_key: Vec<u8>,
    fault_point: PublishFaultPoint,
}

impl PublishEngine {
    pub fn new(
        workspace_root: impl AsRef<Path>,
        backup_scratch_dir: impl AsRef<Path>,
        blob_store: Arc<BlobStore>,
        state_store: Arc<StateStoreWriter>,
        encryption_key: Vec<u8>,
    ) -> Self {
        Self {
            workspace_root: workspace_root.as_ref().to_path_buf(),
            backup_scratch_dir: backup_scratch_dir.as_ref().to_path_buf(),
            blob_store,
            state_store,
            encryption_key,
            fault_point: PublishFaultPoint::None,
        }
    }

    pub fn with_fault_injection(mut self, fault: PublishFaultPoint) -> Self {
        self.fault_point = fault;
        self
    }

    /// Executes the full publish protocol:
    /// 1. Verifies approval against canonical review artifact.
    /// 2. Pre-publish conflict check against live workspace.
    /// 3. Writes journal and prepares temporary replacement files on disk.
    /// 4. Replaces files on disk and backs up original preimages.
    /// 5. Writes durable COMMIT_DECIDED barrier.
    /// 6. Transitions batch to Published and cleans up temporaries.
    pub fn publish_batch(
        &self,
        db_conn: &Connection,
        artifact: &CanonicalReviewArtifact,
        approval: &HumanApprovalRecord,
        baseline_hashes: &[(PathBuf, String)], // (relative_path, expected_before_hash)
    ) -> Result<(), PublishError> {
        let batch_uuid = uuid::Uuid::parse_str(&artifact.batch_id).unwrap();
        let batch_id = BatchId::from_uuid(batch_uuid);

        // 1. Verify approval against exact canonical review artifact
        let current_digest = artifact.compute_artifact_digest();
        approval.validate(&current_digest, artifact.has_truncated_or_omitted_content)?;

        // 2. Pre-publish conflict detection: compare live workspace with baseline
        for (rel_path, expected_hash) in baseline_hashes {
            let live_path = platform_fs::resolve_confined_path(&self.workspace_root, rel_path)
                .map_err(|e| PublishError::RecoveryRequired(format!("Confinement error: {e}")))?;
            let actual_hash = if live_path.exists() {
                let live_bytes = fs::read(&live_path)?;
                let mut hasher = sha2::Sha256::new();
                use sha2::Digest;
                hasher.update(&live_bytes);
                hex::encode(hasher.finalize())
            } else {
                "nonexistent".to_string()
            };

            if &actual_hash != expected_hash {
                // Mark batch CONFLICTED in state store
                let _ = self
                    .state_store
                    .update_batch_state(batch_id, BatchState::Conflicted);
                return Err(PublishError::ConflictDetected {
                    path: rel_path.clone(),
                    expected: expected_hash.clone(),
                });
            }
        }

        // 3. Initialize journal and record START_PUBLISH barrier
        PublishJournal::init(db_conn)?;
        PublishJournal::record_barrier(db_conn, batch_id, "START_PUBLISH")?;
        let _ = self
            .state_store
            .update_batch_state(batch_id, BatchState::Publishing);

        fs::create_dir_all(&self.backup_scratch_dir)?;
        let mut journal_entries = Vec::new();
        for item in &artifact.items {
            let target_path =
                platform_fs::resolve_confined_path(&self.workspace_root, &item.original_path)
                    .map_err(|e| {
                        PublishError::RecoveryRequired(format!("Confinement error on target: {e}"))
                    })?;
            let parent = target_path.parent().unwrap_or(&self.workspace_root);
            let backup_path = parent.join(format!(".{}.bak", uuid::Uuid::now_v7()));
            let temp_path = parent.join(format!(".{}.tmp", uuid::Uuid::now_v7()));

            // If after_blob exists, decrypt and write to temp replacement file
            if let Some(ref digest_str) = item.after_hash {
                let digest = domain::BlobDigest::new(digest_str);
                let proj_uuid = uuid::Uuid::parse_str(&artifact.project_id).unwrap();
                let bytes = self
                    .blob_store
                    .get_blob(
                        domain::ProjectId::from_uuid(proj_uuid),
                        &self.encryption_key,
                        &digest,
                    )
                    .map_err(|e| PublishError::RecoveryRequired(e.to_string()))?;

                fs::write(&temp_path, &bytes)?;
            }

            let j_id = PublishJournal::record_file_prepared(
                db_conn,
                batch_id,
                &item.original_path,
                item.change_type,
                item.before_hash.as_deref(),
                item.after_hash.as_deref(),
                Some(&backup_path),
                Some(&temp_path),
            )?;

            journal_entries.push((j_id, item.clone(), target_path, backup_path, temp_path));
        }

        // 5. Apply reversible per-path replacements
        for (j_id, item, target_path, backup_path, temp_path) in &journal_entries {
            match item.change_type {
                ChangeType::Create | ChangeType::Replace | ChangeType::ApplyPatch => {
                    atomic_replace_file(target_path, temp_path, Some(backup_path))?;
                    PublishJournal::update_step(db_conn, j_id, FilePublishStep::Replaced)?;
                }
                ChangeType::Delete => {
                    if target_path.exists() {
                        fs::copy(target_path, backup_path)?;
                        if let Ok(bf) = fs::File::open(backup_path) {
                            let _ = bf.sync_all();
                        }
                        fs::remove_file(target_path)?;
                    }
                    PublishJournal::update_step(db_conn, j_id, FilePublishStep::Replaced)?;
                }
                _ => {}
            }
        }

        // Fault injection before COMMIT_DECIDED
        if self.fault_point == PublishFaultPoint::CrashBeforeCommitDecided {
            std::process::exit(99);
        }

        // 6. EXACT COMMIT POINT BARRIER: COMMIT_DECIDED (Spec §17.2)
        PublishJournal::record_barrier(db_conn, batch_id, "COMMIT_DECIDED")?;

        // Fault injection after COMMIT_DECIDED
        if self.fault_point == PublishFaultPoint::CrashAfterCommitDecided {
            std::process::exit(98);
        }

        // 7. Transition batch to Published
        PublishJournal::record_barrier(db_conn, batch_id, "PUBLISHED")?;
        let _ = self
            .state_store
            .update_batch_state(batch_id, BatchState::Published);

        // 8. Clean up scratch files
        for (j_id, _item, _target, backup_path, temp_path) in journal_entries {
            let _ = fs::remove_file(backup_path);
            let _ = fs::remove_file(temp_path);
            let _ = PublishJournal::update_step(db_conn, &j_id, FilePublishStep::CleanedUp);
        }

        Ok(())
    }
}
