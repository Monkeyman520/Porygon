use crate::client::{AgentClient, AgentClientError};
use domain::{BatchId, ClientRequestId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteFileArgs {
    pub path: String,
    pub expected_before_token: String,
    pub content: String,
}

pub fn handle_write_file(
    client: &AgentClient,
    batch_id: Option<BatchId>,
    client_request_id: ClientRequestId,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, AgentClientError> {
    let args: WriteFileArgs = serde_json::from_value(arguments)
        .map_err(|e| AgentClientError::Daemon {
            code: "INVALID_ARGUMENTS".to_string(),
            message: e.to_string(),
        })?;

    let resp = client.call(
        "write_file",
        batch_id,
        client_request_id,
        serde_json::json!({
            "path": args.path,
            "expected_before_token": args.expected_before_token,
            "content": args.content,
        }),
    )?;

    Ok(serde_json::json!({
        "operation_id": resp.operation_id.map(|id| id.to_string()),
        "status": resp.state,
        "result": resp.result,
    }))
}
