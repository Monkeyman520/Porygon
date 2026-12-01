use crate::approval::{ApprovalError, HumanApprovalRecord};
use crate::journal::{FilePublishStep, JournalError};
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

/// Internal representation of a prepared file replacement item in the publishing pipeline.
#[derive(Debug, Clone)]
struct StagedPublishItem {
    journal_id: String,
    change_type: ChangeType,
    target_path: PathBuf,
    backup_path: PathBuf,
    temp_path: PathBuf,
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

    /// Stage 1: Verifies approval record against canonical review artifact digest.
    fn validate_approval(
        artifact: &CanonicalReviewArtifact,
        approval: &HumanApprovalRecord,
    ) -> Result<(), PublishError> {
        let current_digest = artifact.compute_artifact_digest();
        approval.validate(&current_digest, artifact.has_truncated_or_omitted_content)?;
        Ok(())
    }

    /// Stage 2: Compares live workspace file hashes against baseline; marks batch Conflicted if drifted.
    fn detect_pre_publish_conflicts(
        &self,
        batch_id: BatchId,
        baseline_hashes: &[(PathBuf, String)],
    ) -> Result<(), PublishError> {
        for (rel_path, expected_hash) in baseline_hashes {
            // Prefer handle-relative open so authorization is based on the opened object.
            let live_hash = match platform_fs::open_confined_file(&self.workspace_root, rel_path) {
                Ok(mut f) => {
                    use std::io::Read;
                    let mut buf = Vec::new();
                    f.read_to_end(&mut buf)
                        .map_err(|e| PublishError::RecoveryRequired(e.to_string()))?;
                    let mut hasher = sha2::Sha256::new();
                    use sha2::Digest;
                    hasher.update(&buf);
                    hex::encode(hasher.finalize())
                }
                Err(platform_fs::ConfinementError::NotFound(_)) => "nonexistent".to_string(),
                Err(e) => {
                    return Err(PublishError::RecoveryRequired(format!(
                        "Confinement error: {e}"
                    )));
                }
            };

            if &live_hash != expected_hash {
                let _ = self
                    .state_store
                    .update_batch_state(batch_id, BatchState::Conflicted);
                return Err(PublishError::ConflictDetected {
                    path: rel_path.clone(),
                    expected: expected_hash.clone(),
                });
            }
        }
        Ok(())
    }

    /// Stage 3: Stages replacement files on disk and records initial journal entries via `StateStoreWriter`.
    fn stage_replacement_files(
        &self,
        batch_id: BatchId,
        artifact: &CanonicalReviewArtifact,
    ) -> Result<Vec<StagedPublishItem>, PublishError> {
        fs::create_dir_all(&self.backup_scratch_dir)?;
        let mut staged_items = Vec::with_capacity(artifact.items.len());

        for item in &artifact.items {
            let target_path =
                platform_fs::resolve_confined_path(&self.workspace_root, &item.original_path)
                    .map_err(|e| {
                        PublishError::RecoveryRequired(format!("Confinement error on target: {e}"))
                    })?;
            let parent = target_path.parent().unwrap_or(&self.workspace_root);
            if !parent.exists() {
                fs::create_dir_all(parent)?;
            }
            let backup_path = parent.join(format!(".{}.bak", uuid::Uuid::now_v7()));
            let temp_path = parent.join(format!(".{}.tmp", uuid::Uuid::now_v7()));

            // Re-verify confinement after ensuring parent directory exists.
            platform_fs::resolve_confined_path(&self.workspace_root, item.original_path.as_path())
                .map_err(|e| {
                    PublishError::RecoveryRequired(format!("Confinement error on target: {e}"))
                })?;

            let observed = crate::platform::observe_target_identity(&target_path)
                .map_err(|e| PublishError::RecoveryRequired(e.to_string()))?;

            // If after_blob exists, decrypt and write to temp replacement file
            let mut after_sha256: Option<String> = None;
            if let Some(ref digest_str) = item.after_hash {
                let digest = domain::BlobDigest::new(digest_str);
                let proj_uuid = uuid::Uuid::parse_str(&artifact.project_id).map_err(|e| {
                    PublishError::RecoveryRequired(format!("Invalid project_id UUID: {e}"))
                })?;
                let bytes = self
                    .blob_store
                    .get_blob(
                        domain::ProjectId::from_uuid(proj_uuid),
                        &self.encryption_key,
                        &digest,
                    )
                    .map_err(|e| PublishError::RecoveryRequired(e.to_string()))?;

                use sha2::Digest;
                let mut h = sha2::Sha256::new();
                h.update(&bytes);
                after_sha256 = Some(hex::encode(h.finalize()));

                fs::write(&temp_path, &bytes)?;
            }

            let evidence = state_store::TargetIdentityEvidenceRow {
                target_volume_id: observed.volume_id.clone(),
                target_file_id: observed.file_id.clone(),
                observed_before_hash: observed.content_hash.clone(),
                intended_after_hash: after_sha256,
                target_existed: Some(observed.existed),
            };

            let j_id = self
                .state_store
                .record_publish_file_prepared(
                    batch_id,
                    item.original_path.to_string_lossy().to_string(),
                    format!("{:?}", item.change_type),
                    item.before_hash.clone(),
                    item.after_hash.clone(),
                    Some(backup_path.to_string_lossy().to_string()),
                    Some(temp_path.to_string_lossy().to_string()),
                    evidence,
                )
                .map_err(JournalError::from)?;

            staged_items.push(StagedPublishItem {
                journal_id: j_id,
                change_type: item.change_type,
                target_path,
                backup_path,
                temp_path,
            });
        }
        Ok(staged_items)
    }

    /// Stage 4: Applies reversible per-path file replacements on disk.
    fn apply_file_replacements(
        &self,
        staged_items: &[StagedPublishItem],
    ) -> Result<(), PublishError> {
        for item in staged_items {
            match item.change_type {
                ChangeType::Create | ChangeType::Replace | ChangeType::ApplyPatch => {
                    atomic_replace_file(
                        &item.target_path,
                        &item.temp_path,
                        Some(&item.backup_path),
                    )?;
                    self.state_store
                        .update_publish_file_step(
                            &item.journal_id,
                            FilePublishStep::Replaced.as_str(),
                        )
                        .map_err(JournalError::from)?;
                }
                ChangeType::Delete => {
                    if item.target_path.exists() {
                        fs::copy(&item.target_path, &item.backup_path)?;
                        if let Ok(bf) = fs::File::open(&item.backup_path) {
                            let _ = bf.sync_all();
                        }
                        fs::remove_file(&item.target_path)?;
                    }
                    self.state_store
                        .update_publish_file_step(
                            &item.journal_id,
                            FilePublishStep::Replaced.as_str(),
                        )
                        .map_err(JournalError::from)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Stage 5: Cleans up temporary replacement and backup scratch files.
    fn cleanup_staging_files(
        &self,
        staged_items: &[StagedPublishItem],
    ) -> Result<(), PublishError> {
        for item in staged_items {
            let _ = fs::remove_file(&item.backup_path);
            let _ = fs::remove_file(&item.temp_path);
            let _ = self
                .state_store
                .update_publish_file_step(&item.journal_id, FilePublishStep::CleanedUp.as_str());
        }
        Ok(())
    }

    /// Executes the full publish protocol routing all SQLite journal/barrier writes through
    /// the single `StateStoreWriter` actor (Spec §17, Spec 0002 R2).
    pub fn publish_batch_durable(
        &self,
        artifact: &CanonicalReviewArtifact,
        approval: &HumanApprovalRecord,
        baseline_hashes: &[(PathBuf, String)], // (relative_path, expected_before_hash)
    ) -> Result<(), PublishError> {
        let batch_uuid = uuid::Uuid::parse_str(&artifact.batch_id)
            .map_err(|e| PublishError::RecoveryRequired(format!("Invalid batch_id UUID: {e}")))?;
        let batch_id = BatchId::from_uuid(batch_uuid);

        // 1. Verify approval against exact canonical review artifact
        Self::validate_approval(artifact, approval)?;

        // 2. Pre-publish conflict detection: compare live workspace with baseline
        self.detect_pre_publish_conflicts(batch_id, baseline_hashes)?;

        // 3. Record START_PUBLISH barrier
        self.state_store
            .record_publish_barrier(batch_id, "START_PUBLISH")
            .map_err(JournalError::from)?;
        let _ = self
            .state_store
            .update_batch_state(batch_id, BatchState::Publishing);

        // 4. Prepare temporary replacement files on disk and record journal entries
        let staged_items = self.stage_replacement_files(batch_id, artifact)?;

        // 5. Apply reversible per-path replacements
        self.apply_file_replacements(&staged_items)?;

        // Fault injection before COMMIT_DECIDED
        if self.fault_point == PublishFaultPoint::CrashBeforeCommitDecided {
            std::process::exit(99);
        }

        // 6. EXACT COMMIT POINT BARRIER: COMMIT_DECIDED (Spec §17.2)
        self.state_store
            .record_publish_barrier(batch_id, "COMMIT_DECIDED")
            .map_err(JournalError::from)?;

        // Fault injection after COMMIT_DECIDED
        if self.fault_point == PublishFaultPoint::CrashAfterCommitDecided {
            std::process::exit(98);
        }

        // 7. Transition batch to Published
        self.state_store
            .record_publish_barrier(batch_id, "PUBLISHED")
            .map_err(JournalError::from)?;
        let _ = self
            .state_store
            .update_batch_state(batch_id, BatchState::Published);

        // 8. Clean up scratch files
        self.cleanup_staging_files(&staged_items)?;

        Ok(())
    }

    /// Backwards-compatible entry point delegating all writes through `StateStoreWriter`.
    pub fn publish_batch(
        &self,
        _db_conn: &Connection,
        artifact: &CanonicalReviewArtifact,
        approval: &HumanApprovalRecord,
        baseline_hashes: &[(PathBuf, String)],
    ) -> Result<(), PublishError> {
        self.publish_batch_durable(artifact, approval, baseline_hashes)
    }
}
