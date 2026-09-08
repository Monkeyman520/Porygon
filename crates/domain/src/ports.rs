use crate::id::{BatchId, BlobDigest, ChangeBlobId, OperationId, ProjectId};
use crate::state::OperationState;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PortError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("crypto/key error: {0}")]
    Crypto(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
}

/// Port trait for providing encryption keys per project (Spec §16.2).
pub trait KeyProvider: Send + Sync {
    /// Obtains the raw master key material for the specified project.
    fn get_project_key(&self, project_id: &ProjectId) -> Result<Vec<u8>, PortError>;
}

/// Port trait for storing and retrieving encrypted blobs and ChangeBlobs.
pub trait ContentStorePort: Send + Sync {
    /// Writes an encrypted blob and returns its digest.
    fn put_blob(&self, project_id: &ProjectId, data: &[u8]) -> Result<BlobDigest, PortError>;

    /// Reads and decrypts a blob.
    fn get_blob(&self, project_id: &ProjectId, digest: &BlobDigest) -> Result<Vec<u8>, PortError>;

    /// Records an immutable ChangeBlob.
    fn record_change_blob(
        &self,
        change: &crate::change::ChangeBlob,
    ) -> Result<ChangeBlobId, PortError>;
}

/// Port trait for the SQLite durable state store.
pub trait StateStorePort: Send + Sync {
    /// Updates the operation state conditionally on claim generation.
    fn update_operation_state(
        &self,
        operation_id: &OperationId,
        expected_generation: u64,
        new_state: OperationState,
    ) -> Result<(), PortError>;

    /// Appends a tamper-evident audit event.
    fn append_audit_event(
        &self,
        operation_id: Option<&OperationId>,
        batch_id: Option<&BatchId>,
        event_type: &str,
        payload_json: &str,
    ) -> Result<crate::id::AuditEventId, PortError>;
}
