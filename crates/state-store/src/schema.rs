use domain::{BatchId, ClientRequestId, OperationId, OperationState, ProjectId, WorkspaceId};
use serde::{Deserialize, Serialize};

/// Strongly-typed admission request payload for durable operation ingestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissionRequest {
    pub operation_id: OperationId,
    pub project_id: ProjectId,
    pub workspace_id: Option<WorkspaceId>,
    pub batch_id: Option<BatchId>,
    pub client_request_id: ClientRequestId,
    pub principal: String,
    pub capability_audience: String,
    pub request_digest: String,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub payload_json: Option<String>,
    #[serde(default = "default_initial_operation_state")]
    pub initial_state: OperationState,
}

fn default_initial_operation_state() -> OperationState {
    OperationState::Received
}

impl AdmissionRequest {
    pub fn new(
        operation_id: OperationId,
        project_id: ProjectId,
        client_request_id: ClientRequestId,
        principal: impl Into<String>,
        capability_audience: impl Into<String>,
        request_digest: impl Into<String>,
    ) -> Self {
        Self {
            operation_id,
            project_id,
            workspace_id: None,
            batch_id: None,
            client_request_id,
            principal: principal.into(),
            capability_audience: capability_audience.into(),
            request_digest: request_digest.into(),
            method: None,
            payload_json: None,
            initial_state: OperationState::Received,
        }
    }

    pub fn with_workspace(mut self, workspace_id: WorkspaceId) -> Self {
        self.workspace_id = Some(workspace_id);
        self
    }

    pub fn with_batch(mut self, batch_id: BatchId) -> Self {
        self.batch_id = Some(batch_id);
        self
    }

    pub fn with_method(mut self, method: impl Into<String>) -> Self {
        self.method = Some(method.into());
        self
    }

    pub fn with_payload_json(mut self, payload_json: impl Into<String>) -> Self {
        self.payload_json = Some(payload_json.into());
        self
    }

    pub fn with_initial_state(mut self, initial_state: OperationState) -> Self {
        self.initial_state = initial_state;
        self
    }
}

/// Strongly-typed registration request payload for atomic project & workspace persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRegistrationRequest {
    pub project_id: ProjectId,
    pub project_name: String,
    pub workspace_id: WorkspaceId,
    pub canonical_root: String,
    pub volume_id: String,
    pub security_grade: String,
    pub git_commit: Option<String>,
}

impl ProjectRegistrationRequest {
    pub fn new(
        project_id: ProjectId,
        project_name: impl Into<String>,
        workspace_id: WorkspaceId,
        canonical_root: impl Into<String>,
        volume_id: impl Into<String>,
        security_grade: impl Into<String>,
        git_commit: Option<String>,
    ) -> Self {
        Self {
            project_id,
            project_name: project_name.into(),
            workspace_id,
            canonical_root: canonical_root.into(),
            volume_id: volume_id.into(),
            security_grade: security_grade.into(),
            git_commit,
        }
    }
}

/// Snapshot of an operation record stored in SQLite (Spec §8, §21.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationRecord {
    pub operation_id: OperationId,
    pub project_id: ProjectId,
    pub workspace_id: Option<WorkspaceId>,
    pub batch_id: Option<BatchId>,
    pub client_request_id: ClientRequestId,
    pub principal: String,
    pub capability_audience: String,
    pub request_digest: String,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub payload_json: Option<String>,
    pub state: domain::OperationState,
    pub claim_generation: u64,
    pub worker_lease_until: Option<String>,
    pub result_json: Option<String>,
    pub error_json: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Snapshot of a registered project stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub project_id: ProjectId,
    pub name: String,
    pub created_at: String,
}

/// Snapshot of a registered workspace stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub workspace_id: WorkspaceId,
    pub project_id: ProjectId,
    pub canonical_root: String,
    pub volume_id: String,
    pub security_grade: String,
    pub git_commit_hash: Option<String>,
    pub created_at: String,
}

/// Durable human approval record stored in SQLite (Spec §18, ADR 0002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub approval_id: String,
    pub project_id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub batch_id: BatchId,
    pub manifest_digest: String,
    pub review_artifact_digest: String,
    pub approved_by: String,
    pub user_presence_method: String,
    pub acknowledged_truncation: bool,
    pub expires_at: String,
    pub revoked_at: Option<String>,
    pub created_at: String,
}

/// Summary of referenced blob storage tracked in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StorageSummary {
    pub blob_count: u64,
    pub total_bytes: u64,
}

/// Per-attempt output stream chunk stored in SQLite (Spec §22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputStreamRecord {
    pub chunk_id: String,
    pub operation_id: OperationId,
    pub attempt_id: String,
    pub stream_kind: String,
    pub sequence: u64,
    pub byte_count: u64,
    pub chunk_digest: String,
    pub payload_bytes: Vec<u8>,
    pub status: String,
    pub created_at: String,
}

/// Durable audit event record stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEventRecord {
    pub event_id: String,
    pub sequence: u64,
    pub operation_id: Option<OperationId>,
    pub batch_id: Option<BatchId>,
    pub event_type: String,
    pub payload_json: String,
    pub prev_hash: String,
    pub hash: String,
    pub created_at: String,
}

/// Target identity evidence row for `publish_journal` (Spec §17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TargetIdentityEvidenceRow {
    pub target_volume_id: Option<String>,
    pub target_file_id: Option<String>,
    pub observed_before_hash: Option<String>,
    pub intended_after_hash: Option<String>,
    pub target_existed: Option<bool>,
}

/// Durable per-file record in `publish_journal` (Spec §17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishFileRow {
    pub journal_id: String,
    pub batch_id: BatchId,
    pub relative_path: String,
    pub change_type: String,
    pub before_blob: Option<String>,
    pub after_blob: Option<String>,
    pub backup_path: Option<String>,
    pub temporary_path: Option<String>,
    pub step: String,
    pub evidence: TargetIdentityEvidenceRow,
}

/// Snapshot of a batch record stored in SQLite (Spec §10.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchRecord {
    pub batch_id: BatchId,
    pub workspace_id: WorkspaceId,
    pub project_id: ProjectId,
    pub state: domain::BatchState,
    pub base_commit_hash: Option<String>,
    pub head_revision: u64,
    pub created_at: String,
    pub updated_at: String,
}

/// Baseline file entry stored in SQLite (Spec §10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineEntryRecord {
    pub relative_path: String,
    pub blob_digest: String,
    pub size_bytes: u64,
    pub is_untracked: bool,
    pub requires_approval: bool,
}

/// Replayed change blob record stored in SQLite (Spec §11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeBlobRecord {
    pub sequence: u64,
    pub change_type: String,
    pub original_path: String,
    pub resolved_path: String,
    pub project_relative_path: String,
    pub before_blob: Option<String>,
    pub after_blob: Option<String>,
    pub patch_blob: Option<String>,
    pub before_metadata_json: Option<String>,
    pub after_metadata_json: Option<String>,
    pub format_decision_source: Option<String>,
    pub parent_revision: u64,
    pub attempt_id: Option<String>,
}

/// Complete typed snapshot of a batch's VFS state for reconstructible views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchVfsSnapshot {
    pub batch_id: BatchId,
    pub project_id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub base_commit_hash: Option<String>,
    pub head_revision: u64,
    pub baseline_entries: Vec<BaselineEntryRecord>,
    pub change_blobs: Vec<ChangeBlobRecord>,
}
