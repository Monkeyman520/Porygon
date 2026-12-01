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
    #[error(
        "Address collision: digest {0} already exists but authenticated plaintext does not match"
    )]
    AuthenticatedEqualityMismatch(String),
    #[error("Finalized blob failed post-rename verification: {0}")]
    FinalizeVerification(String),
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

    /// Two-phase cross-store write with quota reservation under the owning batch (KTD4, §16.2–16.3, §19).
    ///
    /// Deduplication requires authenticated equality: an existing address is reused only after
    /// decrypting the stored envelope and comparing plaintext bytes. A collision that does not
    /// authenticate to the same plaintext fails closed and never overwrites.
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

        // Step 1: Project-local dedup with authenticated equality (Spec §16.2)
        if final_path.exists() {
            let existing_bytes = fs::read(&final_path)?;
            let existing_envelope = EncryptedEnvelope::from_bytes(&existing_bytes)?;
            if existing_envelope.associated_data.project_id != project_id {
                return Err(BlobStoreError::CrossProjectDeduplication(
                    digest.to_string(),
                ));
            }
            let existing_plain = existing_envelope
                .decrypt(key)
                .map_err(|_| BlobStoreError::AuthenticatedEqualityMismatch(digest.to_string()))?;
            if existing_plain != plaintext {
                return Err(BlobStoreError::AuthenticatedEqualityMismatch(
                    digest.to_string(),
                ));
            }
            // Dedup hit: authenticated equal content; no new disk bytes, no quota reserved
            return Ok((digest, false));
        }

        // Step 2: Reserve quota under the owning batch (hard limit rejects atomically)
        let warning = self.quota_manager.reserve(owning_batch, blob_size)?;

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

            // Post-rename verification (Spec §16.3): re-read finalized envelope before success.
            let verify_bytes = fs::read(&final_path)?;
            let verified = EncryptedEnvelope::from_bytes(&verify_bytes)?;
            if verified.associated_data.blob_digest != digest
                || verified.associated_data.project_id != project_id
            {
                return Err(BlobStoreError::FinalizeVerification(format!(
                    "digest/project mismatch after finalize for {digest}"
                )));
            }
            let _ = verified.decrypt(key).map_err(|_| {
                BlobStoreError::FinalizeVerification(format!(
                    "authenticated decrypt failed after finalize for {digest}"
                ))
            })?;

            Ok(())
        })();

        match write_res {
            Ok(()) => {
                self.quota_manager
                    .commit_reservation(owning_batch, blob_size);
                Ok((digest, warning))
            }
            Err(e) => {
                self.quota_manager
                    .release_reservation(owning_batch, blob_size);
                Err(e)
            }
        }
    }

    /// Writes a blob charged to an explicit owning batch (Spec §19: never an ephemeral batch).
    pub fn put_blob(
        &self,
        project_id: ProjectId,
        owning_batch: BatchId,
        key: &[u8],
        plaintext: &[u8],
    ) -> Result<BlobDigest, BlobStoreError> {
        let (digest, _) =
            self.put_blob_with_reservation(project_id, owning_batch, key, plaintext)?;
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
