use crate::client::{AgentClient, AgentClientError};
use domain::{BatchId, ClientRequestId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchArgs {
    pub action: String,
    pub batch_id: Option<String>,
}

pub fn handle_batch(
    client: &AgentClient,
    current_batch_id: Option<BatchId>,
    client_request_id: ClientRequestId,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, AgentClientError> {
    let args: BatchArgs =
        serde_json::from_value(arguments).map_err(|e| AgentClientError::Daemon {
            code: "INVALID_ARGUMENTS".to_string(),
            message: e.to_string(),
        })?;

    let target_batch_id = match args.batch_id {
        Some(b) => match uuid::Uuid::parse_str(&b) {
            Ok(u) => Some(BatchId::from_uuid(u)),
            Err(e) => {
                return Err(AgentClientError::Daemon {
                    code: "INVALID_ARGUMENTS".to_string(),
                    message: format!("Invalid batch_id: {e}"),
                });
            }
        },
        None => current_batch_id,
    };

    let (method, payload) = match args.action.as_str() {
        "create" => ("batch_create", serde_json::json!({})),
        "status" => ("get_batch_status", serde_json::json!({})),
        "prepare" => ("batch_prepare", serde_json::json!({})),
        "seal" => ("batch_seal", serde_json::json!({})),
        "abort" => ("batch_abort", serde_json::json!({})),
        other => {
            return Err(AgentClientError::Daemon {
                code: "INVALID_ARGUMENTS".to_string(),
                message: format!("Unknown batch action: {other}"),
            });
        }
    };

    let resp = client.call_and_wait(method, target_batch_id, client_request_id, payload)?;

    Ok(serde_json::json!({
        "operation_id": resp.operation_id.map(|id| id.to_string()),
        "status": resp.state,
        "result": resp.result,
    }))
}
