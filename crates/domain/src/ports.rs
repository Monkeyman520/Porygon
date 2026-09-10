use crate::id::ProjectId;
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

