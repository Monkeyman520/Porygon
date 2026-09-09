use crate::views::diff_viewer::{DiffViewer, RenderedFileDiff};
use publisher::{ApprovalError, CanonicalReviewArtifact, HumanApprovalRecord};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingApprovalView {
    pub batch_id: String,
    pub project_id: String,
    pub workspace_id: String,
    pub canonical_artifact_digest: String,
    pub manifest_digest: String,
    pub has_truncated_or_binary_content: bool,
    pub items: Vec<RenderedFileDiff>,
    pub expires_in_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalSubmissionRequest {
    pub batch_id: String,
    pub project_id: String,
    pub canonical_artifact_digest: String,
    pub manifest_digest: String,
    pub explicit_truncation_acknowledged: bool,
    pub user_presence_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalSubmissionResult {
    pub approval_id: String,
    pub operation_id: Option<String>,
    pub status: String,
}

pub struct ApprovalVisualizer;

impl ApprovalVisualizer {
    /// Prepares the pending approval view model from a canonical review artifact.
    pub fn prepare_view(
        artifact: &CanonicalReviewArtifact,
        manifest_digest: impl Into<String>,
        expires_in_seconds: u64,
    ) -> PendingApprovalView {
        let has_truncated_or_binary = artifact
            .items
            .iter()
            .any(|item| item.is_truncated || item.is_binary);

        let rendered_items = artifact
            .items
            .iter()
            .map(|item| DiffViewer::render_item(item, None))
            .collect();

        PendingApprovalView {
            batch_id: artifact.batch_id.clone(),
            project_id: artifact.project_id.clone(),
            workspace_id: artifact.workspace_id.clone(),
            canonical_artifact_digest: artifact.compute_artifact_digest(),
            manifest_digest: manifest_digest.into(),
            has_truncated_or_binary_content: has_truncated_or_binary,
            items: rendered_items,
            expires_in_seconds,
        }
    }

    /// Evaluates and enforces consent validation before granting publication approval (Spec §18).
    /// If artifact contains truncated or binary content, `explicit_truncation_acknowledged` MUST be true.
    pub fn process_approval(
        user_principal: &str,
        view: &PendingApprovalView,
        req: &ApprovalSubmissionRequest,
    ) -> Result<HumanApprovalRecord, ApprovalError> {
        if !req.user_presence_confirmed {
            return Err(ApprovalError::TruncatedUndisplayedContent);
        }

        if view.canonical_artifact_digest != req.canonical_artifact_digest {
            return Err(ApprovalError::ArtifactMismatch {
                expected: view.canonical_artifact_digest.clone(),
                actual: req.canonical_artifact_digest.clone(),
            });
        }

        // Acceptance criterion 2 / Spec §18:
        // Exceptional Consent Enforcement: Attempting to approve a batch with truncated or binary diffs
        // without checking the exceptional acknowledgement checkbox fails validation.
        if view.has_truncated_or_binary_content && !req.explicit_truncation_acknowledged {
            return Err(ApprovalError::TruncatedUndisplayedContent);
        }

        let approval_id = format!("appr-{}", uuid::Uuid::now_v7());
        let approval = HumanApprovalRecord::new(
            approval_id,
            &req.batch_id,
            user_principal,
            &req.canonical_artifact_digest,
            &req.manifest_digest,
            view.expires_in_seconds,
            req.explicit_truncation_acknowledged,
        );

        Ok(approval)
    }
}
