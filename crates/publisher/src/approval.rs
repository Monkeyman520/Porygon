use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::OffsetDateTime;

#[derive(Debug, Error)]
pub enum ApprovalError {
    #[error("Approval has expired: created at {created_at}, expired at {expires_at}")]
    Expired {
        created_at: String,
        expires_at: String,
    },
    #[error("Approval artifact digest mismatch: expected {expected}, actual {actual}")]
    ArtifactMismatch {
        expected: String,
        actual: String,
    },
    #[error("Approval rejected: material content is truncated or unrendered without explicit acknowledgement")]
    TruncatedUndisplayedContent,
    #[error("Approval revoked at {0}")]
    Revoked(String),
}

/// Human approval record bound to exact canonical review artifact and manifest (Spec §18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumanApprovalRecord {
    pub approval_id: String,
    pub batch_id: String,
    pub user_principal: String,
    pub canonical_artifact_digest: String,
    pub manifest_digest: String,
    pub explicit_truncation_acknowledged: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    pub revoked_at: Option<String>,
}

impl HumanApprovalRecord {
    pub fn new(
        approval_id: impl Into<String>,
        batch_id: impl Into<String>,
        user_principal: impl Into<String>,
        canonical_artifact_digest: impl Into<String>,
        manifest_digest: impl Into<String>,
        expires_in_seconds: u64,
        explicit_truncation_acknowledged: bool,
    ) -> Self {
        let now = OffsetDateTime::now_utc();
        let expires_at = now + time::Duration::seconds(expires_in_seconds as i64);
        Self {
            approval_id: approval_id.into(),
            batch_id: batch_id.into(),
            user_principal: user_principal.into(),
            canonical_artifact_digest: canonical_artifact_digest.into(),
            manifest_digest: manifest_digest.into(),
            explicit_truncation_acknowledged,
            created_at: now,
            expires_at,
            revoked_at: None,
        }
    }

    /// Validates approval against current artifact digest, truncation acknowledgement, and expiration.
    pub fn validate(
        &self,
        current_artifact_digest: &str,
        has_truncated_content: bool,
    ) -> Result<(), ApprovalError> {
        let now = OffsetDateTime::now_utc();
        if now > self.expires_at {
            return Err(ApprovalError::Expired {
                created_at: self.created_at.to_string(),
                expires_at: self.expires_at.to_string(),
            });
        }

        if let Some(ref rev) = self.revoked_at {
            return Err(ApprovalError::Revoked(rev.clone()));
        }

        if self.canonical_artifact_digest != current_artifact_digest {
            return Err(ApprovalError::ArtifactMismatch {
                expected: self.canonical_artifact_digest.clone(),
                actual: current_artifact_digest.to_string(),
            });
        }

        // Spec §18: "Ordinary approval MUST be refused when material content is undisplayed.
        // Exceptional binary, oversized, or otherwise undisplayable artifacts require a separate explicit acknowledgement"
        if has_truncated_content && !self.explicit_truncation_acknowledged {
            return Err(ApprovalError::TruncatedUndisplayedContent);
        }

        Ok(())
    }
}
