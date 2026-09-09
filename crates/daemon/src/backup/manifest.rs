use crate::backup::key_wrap::WrappedKeyBundle;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("Checksum verification failed: expected {expected}, actual {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("Signature verification failed")]
    InvalidSignature,
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// A cryptographic record of a file included in the backup snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFileEntry {
    pub relative_path: String,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

/// Signed backup manifest capturing point-in-time state (Spec §19, §24, R25, R28).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub schema_version: String,
    pub backup_id: String,
    pub database_epoch: u64,
    pub epoch_nonce: String,
    pub audit_checkpoint_sequence: u64,
    pub audit_checkpoint_hash: String,
    pub sqlite_snapshot_sha256: String,
    pub files: Vec<BackupFileEntry>,
    pub wrapped_keys: WrappedKeyBundle,
    pub created_at: String,
    pub manifest_signature_hex: String,
}

impl BackupManifest {
    pub const CURRENT_SCHEMA_VERSION: &'static str = "1.0";

    /// Computes the cryptographic digest of the manifest contents (excluding signature).
    pub fn compute_digest(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.schema_version.as_bytes());
        hasher.update(self.backup_id.as_bytes());
        hasher.update(&self.database_epoch.to_be_bytes());
        hasher.update(self.epoch_nonce.as_bytes());
        hasher.update(&self.audit_checkpoint_sequence.to_be_bytes());
        hasher.update(self.audit_checkpoint_hash.as_bytes());
        hasher.update(self.sqlite_snapshot_sha256.as_bytes());

        for f in &self.files {
            hasher.update(f.relative_path.as_bytes());
            hasher.update(f.sha256_hex.as_bytes());
            hasher.update(&f.size_bytes.to_be_bytes());
        }

        hasher.update(self.wrapped_keys.algorithm.as_bytes());
        hasher.update(&self.wrapped_keys.kdf_iterations.to_be_bytes());
        hasher.update(self.wrapped_keys.kdf_salt_hex.as_bytes());
        hasher.update(self.wrapped_keys.nonce_hex.as_bytes());
        hasher.update(self.wrapped_keys.wrapped_keys_hex.as_bytes());
        hasher.update(self.created_at.as_bytes());

        hex::encode(hasher.finalize())
    }

    /// Verifies the signature of the manifest using HMAC-SHA256 with recovery secret.
    pub fn verify_signature(&self, secret_key: &[u8]) -> Result<(), ManifestError> {
        let digest = self.compute_digest();
        let mut mac = hmac::Hmac::<Sha256>::new_from_slice(secret_key)
            .map_err(|_| ManifestError::InvalidSignature)?;
        use hmac::Mac;
        mac.update(digest.as_bytes());
        let expected_signature = hex::encode(mac.finalize().into_bytes());

        if self.manifest_signature_hex != expected_signature {
            return Err(ManifestError::InvalidSignature);
        }

        Ok(())
    }
}
