use crate::envelope::{EncryptedEnvelope, EnvelopeError};
use crate::quota::QuotaManager;
use domain::{BatchId, BlobDigest, ProjectId};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BlobStoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Envelope error: {0}")]
    Envelope(#[from] EnvelopeError),
    #[error("Quota error: {0}")]
    Quota(#[from] crate::quota::QuotaError),
    #[error("Blob not found: {0}")]
    NotFound(BlobDigest),
    #[error("Cross-project deduplication violation: {0}")]
    CrossProjectDeduplication(String),
}

/// Physical encrypted content store on local filesystem.
pub struct BlobStore {
    root_dir: PathBuf,
    quota_manager: Arc<QuotaManager>,
}

impl BlobStore {
    pub fn new(
        root_dir: impl AsRef<Path>,
        quota_manager: Arc<QuotaManager>,
    ) -> Result<Self, BlobStoreError> {
        let root = root_dir.as_ref().to_path_buf();
        fs::create_dir_all(root.join("tmp"))?;
        fs::create_dir_all(root.join("blobs"))?;
        quota_manager.ensure_recovery_reserve_file(&root)?;
        Ok(Self {
            root_dir: root,
            quota_manager,
        })
    }

    pub fn project_blob_dir(&self, project_id: &ProjectId) -> PathBuf {
        self.root_dir.join("blobs").join(project_id.to_string())
    }

    /// Two-phase cross-store write with quota reservation and transactional rollback (KTD4, Spec §16.3, §19):
    /// 1. Check deduplication first to avoid dangling uncommitted reservations.
    /// 2. If new blob, transactionally reserve quota under owning batch.
    /// 3. Write encrypted bytes to temporary file, flush & fsync.
    /// 4. Atomic rename to finalized digest path and fsync parent directory.
    /// 5. On any I/O error, release the reservation immediately to prevent quota leak.
    /// 6. On success, commit reservation to used bytes.
    pub fn put_blob_with_reservation(
        &self,
        project_id: ProjectId,
        owning_batch: BatchId,
        key: &[u8],
        plaintext: &[u8],
    ) -> Result<(BlobDigest, bool), BlobStoreError> {
        let (envelope, digest) =
            EncryptedEnvelope::encrypt(key, project_id, plaintext, "file_blob")?;
        let envelope_bytes = envelope.to_bytes()?;
        let blob_size = envelope_bytes.len() as u64;

        let proj_dir = self.project_blob_dir(&project_id);
        fs::create_dir_all(&proj_dir)?;

        let final_path = proj_dir.join(format!("{}.blob", digest.as_str()));

        // Step 1: Check project-local deduplication BEFORE reserving quota
        if final_path.exists() {
            let existing_bytes = fs::read(&final_path)?;
            let existing_envelope = EncryptedEnvelope::from_bytes(&existing_bytes)?;
            if existing_envelope.associated_data.project_id != project_id {
                return Err(BlobStoreError::CrossProjectDeduplication(
                    digest.to_string(),
                ));
            }
            // Dedup hit: no new disk bytes consumed, no quota reserved
            return Ok((digest, false));
        }

        // Step 2: Reserve quota under owning batch (rejects if crossing 95% hard limit)
        let warning = self.quota_manager.reserve(owning_batch, blob_size)?;

        // Closure to handle write operations with automatic quota rollback on failure
        let write_res = (|| -> Result<(), BlobStoreError> {
            let tmp_file_path = self
                .root_dir
                .join("tmp")
                .join(format!("{}.tmp", uuid::Uuid::now_v7()));

            {
                let mut file = File::create(&tmp_file_path)?;
                file.write_all(&envelope_bytes)?;
                file.flush()?;
                file.sync_all()?;
            }

            fs::rename(&tmp_file_path, &final_path)?;

            if let Ok(dir) = File::open(&proj_dir) {
                let _ = dir.sync_all();
            }

            Ok(())
        })();

        match write_res {
            Ok(()) => {
                // Step 6: Success -> commit reservation to actual usage
                self.quota_manager.commit_reservation(blob_size);
                Ok((digest, warning))
            }
            Err(e) => {
                // Step 5: Failure -> roll back quota reservation immediately
                self.quota_manager.release_reservation(blob_size);
                Err(e)
            }
        }
    }

    /// Convenience helper for standalone writes using an ephemeral batch ID.
    pub fn put_blob(
        &self,
        project_id: ProjectId,
        key: &[u8],
        plaintext: &[u8],
    ) -> Result<BlobDigest, BlobStoreError> {
        let batch_id = BatchId::new_v7();
        let (digest, _) = self.put_blob_with_reservation(project_id, batch_id, key, plaintext)?;
        Ok(digest)
    }

    /// Reads and decrypts an encrypted blob.
    pub fn get_blob(
        &self,
        project_id: ProjectId,
        key: &[u8],
        digest: &BlobDigest,
    ) -> Result<Vec<u8>, BlobStoreError> {
        let blob_path = self
            .project_blob_dir(&project_id)
            .join(format!("{}.blob", digest.as_str()));

        if !blob_path.exists() {
            return Err(BlobStoreError::NotFound(digest.clone()));
        }

        let envelope_bytes = fs::read(&blob_path)?;
        let envelope = EncryptedEnvelope::from_bytes(&envelope_bytes)?;

        if envelope.associated_data.project_id != project_id {
            return Err(BlobStoreError::CrossProjectDeduplication(
                digest.to_string(),
            ));
        }

        let plaintext = envelope.decrypt(key)?;
        Ok(plaintext)
    }
}
