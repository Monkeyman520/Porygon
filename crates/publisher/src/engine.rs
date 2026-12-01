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

    /// Stage 3: Stages replacement files on disk and records initial journal entries.
    fn stage_replacement_files(
        &self,
        db_conn: &Connection,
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
            let backup_path = parent.join(format!(".{}.bak", uuid::Uuid::now_v7()));
            let temp_path = parent.join(format!(".{}.tmp", uuid::Uuid::now_v7()));

            // Ensure parent is reachable through confinement before writing temps.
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
                let proj_uuid = uuid::Uuid::parse_str(&artifact.project_id).unwrap();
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

            let evidence = crate::journal::TargetIdentityEvidence {
                target_volume_id: observed.volume_id.clone(),
                target_file_id: observed.file_id.clone(),
                // Live preimage hash (sha256), not a blob-store digest.
                observed_before_hash: observed.content_hash.clone(),
                // Postimage sha256 of the bytes staged to the replacement file.
                intended_after_hash: after_sha256,
                target_existed: Some(observed.existed),
            };

            let j_id = PublishJournal::record_file_prepared(
                db_conn,
                batch_id,
                &item.original_path,
                item.change_type,
                item.before_hash.as_deref(),
                item.after_hash.as_deref(),
                Some(&backup_path),
                Some(&temp_path),
                &evidence,
            )?;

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
        db_conn: &Connection,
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
                    PublishJournal::update_step(
                        db_conn,
                        &item.journal_id,
                        FilePublishStep::Replaced,
                    )?;
                }
                ChangeType::Delete => {
                    if item.target_path.exists() {
                        fs::copy(&item.target_path, &item.backup_path)?;
                        if let Ok(bf) = fs::File::open(&item.backup_path) {
                            let _ = bf.sync_all();
                        }
                        fs::remove_file(&item.target_path)?;
                    }
                    PublishJournal::update_step(
                        db_conn,
                        &item.journal_id,
                        FilePublishStep::Replaced,
                    )?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Stage 5: Cleans up temporary replacement and backup scratch files.
    fn cleanup_staging_files(
        &self,
        db_conn: &Connection,
        staged_items: &[StagedPublishItem],
    ) -> Result<(), PublishError> {
        for item in staged_items {
            let _ = fs::remove_file(&item.backup_path);
            let _ = fs::remove_file(&item.temp_path);
            let _ =
                PublishJournal::update_step(db_conn, &item.journal_id, FilePublishStep::CleanedUp);
        }
        Ok(())
    }

    /// Executes the full publish protocol through named, testable pipeline stages:
    /// 1. Verifies approval against canonical review artifact.
    /// 2. Pre-publish conflict check against live workspace.
    /// 3. Records START_PUBLISH barrier and transitions batch state to Publishing.
    /// 4. Stages decrypted replacement files and backup scratch paths.
    /// 5. Replaces files on disk and backs up original preimages.
    /// 6. Writes durable COMMIT_DECIDED barrier (irrevocable commit point).
    /// 7. Transitions batch to Published and cleans up scratch temporaries.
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
        Self::validate_approval(artifact, approval)?;

        // 2. Pre-publish conflict detection: compare live workspace with baseline
        self.detect_pre_publish_conflicts(batch_id, baseline_hashes)?;

        // 3. Record START_PUBLISH barrier
        PublishJournal::record_barrier(db_conn, batch_id, "START_PUBLISH")?;
        let _ = self
            .state_store
            .update_batch_state(batch_id, BatchState::Publishing);

        // 4. Prepare temporary replacement files on disk and record journal entries
        let staged_items = self.stage_replacement_files(db_conn, batch_id, artifact)?;

        // 5. Apply reversible per-path replacements
        self.apply_file_replacements(db_conn, &staged_items)?;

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
        self.cleanup_staging_files(db_conn, &staged_items)?;

        Ok(())
    }
}
