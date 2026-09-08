use crate::blob::BlobStore;
use crate::envelope::EncryptedEnvelope;
use domain::{BlobDigest, ProjectId};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ReconcileError {
    #[error("I/O error during reconciliation: {0}")]
    Io(#[from] std::io::Error),
    #[error("Missing referenced blob detected (corruption): {0}")]
    MissingReferencedBlob(String),
    #[error("Corrupted blob file detected: {0}")]
    CorruptedBlob(String),
}

#[derive(Debug, Default)]
pub struct ReconciliationReport {
    pub cleaned_temporaries_count: u64,
    pub verified_blobs_count: u64,
    pub unreferenced_orphans_count: u64,
}

/// Startup cross-store reconciliation engine according to Spec §16.3 and Plan U3.
pub struct Reconciler;

impl Reconciler {
    /// Cleans up dangling `.tmp` files from interrupted writes.
    pub fn cleanup_dangling_temporaries(root_dir: &Path) -> Result<u64, ReconcileError> {
        let tmp_dir = root_dir.join("tmp");
        if !tmp_dir.exists() {
            return Ok(0);
        }

        let mut cleaned = 0;
        for entry in fs::read_dir(tmp_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() && path.extension().is_some_and(|ext| ext == "tmp") {
                fs::remove_file(path)?;
                cleaned += 1;
            }
        }
        Ok(cleaned)
    }

    /// Verifies that all blobs referenced by SQLite exist and are authenticated.
    /// Halts with `ReconcileError::MissingReferencedBlob` if a reference is missing.
    pub fn verify_referenced_blobs(
        store: &BlobStore,
        project_id: ProjectId,
        referenced_digests: &[BlobDigest],
    ) -> Result<ReconciliationReport, ReconcileError> {
        let mut report = ReconciliationReport::default();
        let proj_dir = store.project_blob_dir(&project_id);

        let mut existing_blobs = HashSet::new();
        if proj_dir.exists() {
            for entry in fs::read_dir(&proj_dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_file()
                    && path.extension().is_some_and(|ext| ext == "blob")
                    && let Some(file_stem) = path.file_stem().and_then(|s| s.to_str())
                {
                    existing_blobs.insert(file_stem.to_string());
                }
            }
        }

        for digest in referenced_digests {
            let digest_str = digest.as_str();
            if !existing_blobs.contains(digest_str) {
                return Err(ReconcileError::MissingReferencedBlob(
                    digest_str.to_string(),
                ));
            }

            // Verify envelope integrity
            let blob_path = proj_dir.join(format!("{digest_str}.blob"));
            let bytes = fs::read(&blob_path)?;
            EncryptedEnvelope::from_bytes(&bytes)
                .map_err(|_| ReconcileError::CorruptedBlob(blob_path.display().to_string()))?;

            report.verified_blobs_count += 1;
        }

        let ref_set: HashSet<&str> = referenced_digests.iter().map(|d| d.as_str()).collect();
        for existing in &existing_blobs {
            if !ref_set.contains(existing.as_str()) {
                report.unreferenced_orphans_count += 1;
            }
        }

        Ok(report)
    }
}
