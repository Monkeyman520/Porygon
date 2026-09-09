use crate::id::{
    AttemptId, BatchId, BlobDigest, ChangeBlobId, OperationId, ProjectId, WorkspaceId,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use time::OffsetDateTime;
/// Type of file modification in a ChangeBlob (Spec §11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChangeType {
    Create,
    Replace,
    ApplyPatch,
    Delete,
    Rename,
    ChangeMode,
    ChangeSymlink,
}

/// Metadata recorded alongside file blobs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMetadata {
    pub mode: u32,
    pub is_symlink: bool,
    pub symlink_target: Option<String>,
    pub size_bytes: u64,
}

/// Immutable record of a file mutation according to Spec §11.3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeBlob {
    pub change_id: ChangeBlobId,
    pub project_id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub batch_id: BatchId,
    pub operation_id: OperationId,
    pub attempt_id: Option<AttemptId>,
    pub parent_revision: u64,
    pub sequence: u64,
    pub change_type: ChangeType,
    pub original_path: PathBuf,
    pub resolved_path: PathBuf,
    pub project_relative_path: PathBuf,
    pub before_blob: Option<BlobDigest>,
    pub after_blob: Option<BlobDigest>,
    pub patch_blob: Option<BlobDigest>,
    pub before_metadata: Option<FileMetadata>,
    pub after_metadata: Option<FileMetadata>,
    pub format_decision_source: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}
