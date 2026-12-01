//! External audit anchor protected outside the SQLite database (Spec §23, KTD19).
//!
//! The anchor file stores the last verified audit sequence + hash and the database
//! epoch. Startup must reject mutations when the live chain is behind or diverges
//! from the external anchor (silent rollback detection).

use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AnchorError {
    #[error("I/O error on audit anchor: {0}")]
    Io(#[from] std::io::Error),
    #[error("Audit chain rollback or divergence detected: {0}")]
    RollbackDetected(String),
    #[error("Malformed audit anchor: {0}")]
    Malformed(String),
}

/// Snapshot of the audit chain tip stored outside the database.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AuditAnchor {
    pub sequence: u64,
    pub hash: String,
    pub database_epoch: u64,
    pub updated_at: String,
}

/// File-backed audit anchor living next to (but outside) the SQLite database.
pub struct ExternalAuditAnchor {
    path: PathBuf,
}

impl ExternalAuditAnchor {
    pub fn new(anchor_path: impl AsRef<Path>) -> Self {
        Self {
            path: anchor_path.as_ref().to_path_buf(),
        }
    }

    /// Default anchor path: sibling of the state DB named `audit.anchor`.
    pub fn for_db_path(db_path: &Path) -> Self {
        let dir = db_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        Self::new(dir.join("audit.anchor"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Option<AuditAnchor>, AnchorError> {
        if !self.path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(&self.path)?;
        let anchor: AuditAnchor =
            serde_json::from_str(&raw).map_err(|e| AnchorError::Malformed(e.to_string()))?;
        Ok(Some(anchor))
    }

    pub fn store(&self, anchor: &AuditAnchor) -> Result<(), AnchorError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(anchor)
            .map_err(|e| AnchorError::Malformed(e.to_string()))?;
        // Write to temp then rename for atomic replace on the same volume.
        let tmp = self.path.with_extension("anchor.tmp");
        std::fs::write(&tmp, json.as_bytes())?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// Verifies the live chain tip against the external anchor.
    /// - No prior anchor: first boot, accepted (will be written after verification).
    /// - Live sequence < anchored sequence: rollback detected.
    /// - Live sequence == anchored sequence but hash differs: substitution detected.
    /// - Live sequence > anchored sequence: progress; caller should advance the anchor.
    pub fn verify_live_tip(
        &self,
        live_sequence: u64,
        live_hash: &str,
        live_epoch: u64,
    ) -> Result<AnchorVerifyOutcome, AnchorError> {
        self.verify_live_tip_inner(live_sequence, live_hash, live_epoch, false)
    }

    /// Strict verification used by the runnable daemon lifecycle (Spec 0002 R1, E2E-3):
    /// a missing `audit.anchor` is only permitted on an empty database (`live_sequence == 0`
    /// and `live_epoch <= 1`); removing `audit.anchor` from a non-empty database fails closed.
    pub fn verify_live_tip_strict(
        &self,
        live_sequence: u64,
        live_hash: &str,
        live_epoch: u64,
    ) -> Result<AnchorVerifyOutcome, AnchorError> {
        self.verify_live_tip_inner(live_sequence, live_hash, live_epoch, true)
    }

    fn verify_live_tip_inner(
        &self,
        live_sequence: u64,
        live_hash: &str,
        live_epoch: u64,
        strict_missing: bool,
    ) -> Result<AnchorVerifyOutcome, AnchorError> {
        match self.load()? {
            None => {
                if strict_missing && (live_sequence > 0 || live_epoch > 1) {
                    return Err(AnchorError::RollbackDetected(format!(
                        "missing external audit.anchor for non-empty database (live sequence={live_sequence}, epoch={live_epoch})"
                    )));
                }
                Ok(AnchorVerifyOutcome::FirstBoot)
            }
            Some(a) => {
                if live_epoch < a.database_epoch {
                    return Err(AnchorError::RollbackDetected(format!(
                        "database epoch regressed: live {live_epoch} < anchored {}",
                        a.database_epoch
                    )));
                }
                if live_sequence < a.sequence {
                    return Err(AnchorError::RollbackDetected(format!(
                        "audit sequence regressed: live {live_sequence} < anchored {}",
                        a.sequence
                    )));
                }
                if live_sequence == a.sequence && live_hash != a.hash {
                    return Err(AnchorError::RollbackDetected(format!(
                        "audit tip hash diverged at sequence {live_sequence}"
                    )));
                }
                if live_sequence > a.sequence {
                    Ok(AnchorVerifyOutcome::Advanced)
                } else {
                    Ok(AnchorVerifyOutcome::Matched)
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorVerifyOutcome {
    FirstBoot,
    Matched,
    Advanced,
}
