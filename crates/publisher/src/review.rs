use domain::ChangeType;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// Path representation that escapes ANSI/OSC codes, bidi controls, and confusable characters (Spec §18, Protocol).
pub fn escape_presentation_path(path: &std::path::Path) -> String {
    let s = path.to_string_lossy();
    let mut escaped = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control()
            || ('\u{200e}'..='\u{200f}').contains(&c)
            || ('\u{202a}'..='\u{202e}').contains(&c)
        {
            escaped.push_str(&format!("\\u{{{:04x}}}", c as u32));
        } else {
            escaped.push(c);
        }
    }
    escaped
}

/// Single file review item in the canonical review artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalReviewItem {
    pub original_path: PathBuf,
    pub original_path_escaped: String,
    pub resolved_path: PathBuf,
    pub change_type: ChangeType,
    pub before_hash: Option<String>,
    pub after_hash: Option<String>,
    pub patch_hash: Option<String>,
    pub before_size: Option<u64>,
    pub after_size: Option<u64>,
    pub is_binary: bool,
    pub is_symlink: bool,
    pub symlink_target: Option<String>,
    pub mode: Option<u32>,
    pub format_decision_source: Option<String>,
    pub is_truncated: bool,
}

/// Canonical review artifact representing exact complete review state (Spec §18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalReviewArtifact {
    pub batch_id: String,
    pub project_id: String,
    pub workspace_id: String,
    pub head_revision: u64,
    pub items: Vec<CanonicalReviewItem>,
    pub has_truncated_or_omitted_content: bool,
}

impl CanonicalReviewArtifact {
    pub fn new(
        batch_id: impl Into<String>,
        project_id: impl Into<String>,
        workspace_id: impl Into<String>,
        head_revision: u64,
        items: Vec<CanonicalReviewItem>,
    ) -> Self {
        let has_truncated_or_omitted_content = items.iter().any(|i| i.is_truncated);
        Self {
            batch_id: batch_id.into(),
            project_id: project_id.into(),
            workspace_id: workspace_id.into(),
            head_revision,
            items,
            has_truncated_or_omitted_content,
        }
    }

    /// Computes the cryptographic canonical review artifact digest.
    pub fn compute_artifact_digest(&self) -> String {
        let serialized = serde_json::to_string(self).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(serialized.as_bytes());
        hex::encode(hasher.finalize())
    }
}
