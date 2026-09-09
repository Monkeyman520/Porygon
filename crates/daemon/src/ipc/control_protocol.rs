use domain::{BatchId, ClientRequestId, OperationId, OperationState, ProjectId};
use serde::{Deserialize, Serialize};

/// Wire request envelope sent over the Trusted Control IPC endpoint (Spec §7.1, §21.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlRpcRequest {
    pub id: String,
    pub token: crate::ipc::auth::SessionToken,
    pub method: String,
    pub project_id: ProjectId,
    pub batch_id: Option<BatchId>,
    pub client_request_id: ClientRequestId,
    pub payload: serde_json::Value,
}

/// Wire response envelope returned over the Trusted Control IPC endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlRpcResponse {
    pub id: String,
    pub success: bool,
    pub operation_id: Option<OperationId>,
    pub state: Option<OperationState>,
    pub result: Option<serde_json::Value>,
    pub error: Option<ControlRpcError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRpcError {
    pub code: String,
    pub message: String,
}

impl ControlRpcResponse {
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

    pub fn err(id: impl Into<String>, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            success: false,
            operation_id: None,
            state: None,
            result: None,
            error: Some(ControlRpcError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
}
