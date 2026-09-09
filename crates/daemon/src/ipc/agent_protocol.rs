use domain::{BatchId, ClientRequestId, OperationId, OperationState, ProjectId, WorkspaceId};
use serde::{Deserialize, Serialize};

/// Wire request envelope sent by Agent/MCP clients over Agent IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRpcRequest {
    pub id: String,
    pub token: crate::ipc::auth::SessionToken,
    pub method: String,
    pub project_id: ProjectId,
    pub workspace_id: Option<WorkspaceId>,
    pub batch_id: Option<BatchId>,
    pub client_request_id: ClientRequestId,
    pub request_digest: String,
    pub payload: serde_json::Value,
}

/// Wire response envelope returned by Daemon over Agent IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRpcResponse {
    pub id: String,
    pub success: bool,
    pub operation_id: Option<OperationId>,
    pub state: Option<OperationState>,
    pub result: Option<serde_json::Value>,
    pub error: Option<AgentRpcError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRpcError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

impl AgentRpcResponse {
    pub fn ok(
        id: impl Into<String>,
        operation_id: OperationId,
        state: OperationState,
        result: Option<serde_json::Value>,
    ) -> Self {
        Self {
            id: id.into(),
            success: true,
            operation_id: Some(operation_id),
            state: Some(state),
            result,
            error: None,
        }
    }

    pub fn err(
        id: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self {
            id: id.into(),
            success: false,
            operation_id: None,
            state: None,
            result: None,
            error: Some(AgentRpcError {
                code: code.into(),
                message: message.into(),
                retryable,
            }),
        }
    }
}
