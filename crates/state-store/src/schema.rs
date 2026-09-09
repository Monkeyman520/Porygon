use domain::{BatchId, ClientRequestId, OperationId, ProjectId, WorkspaceId};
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
    pub state: domain::OperationState,
    pub claim_generation: u64,
    pub worker_lease_until: Option<String>,
    pub result_json: Option<String>,
    pub error_json: Option<String>,
    pub created_at: String,
    pub updated_at: String,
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
