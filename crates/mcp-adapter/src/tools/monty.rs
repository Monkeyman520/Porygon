use crate::client::{AgentClient, AgentClientError};
use domain::{BatchId, ClientRequestId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MontyArgs {
    pub code: String,
    #[serde(default)]
    pub inputs: Option<serde_json::Value>,
}

pub fn handle_monty(
    client: &AgentClient,
    batch_id: Option<BatchId>,
    client_request_id: ClientRequestId,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, AgentClientError> {
    let args: MontyArgs = serde_json::from_value(arguments)
        .map_err(|e| AgentClientError::Daemon {
            code: "INVALID_ARGUMENTS".to_string(),
            message: e.to_string(),
        })?;

    let resp = client.call(
        "monty_transform",
        batch_id,
        client_request_id,
        serde_json::json!({
            "code": args.code,
            "inputs": args.inputs,
        }),
    )?;

    Ok(serde_json::json!({
        "operation_id": resp.operation_id.map(|id| id.to_string()),
        "status": resp.state,
        "result": resp.result,
    }))
}
