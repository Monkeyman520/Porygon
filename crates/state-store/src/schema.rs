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
