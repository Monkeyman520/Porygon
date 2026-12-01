use crate::client::{AgentClient, AgentClientError};
use domain::{BatchId, ClientRequestId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteFileArgs {
    pub path: String,
    pub batch_id: Option<String>,
    pub expected_before_token: String,
    pub content: String,
    pub action: Option<String>,
    pub search_content: Option<String>,
}

pub fn handle_write_file(
    client: &AgentClient,
    batch_id: Option<BatchId>,
    client_request_id: ClientRequestId,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, AgentClientError> {
    let args: WriteFileArgs =
        serde_json::from_value(arguments).map_err(|e| AgentClientError::Daemon {
            code: "INVALID_ARGUMENTS".to_string(),
            message: e.to_string(),
        })?;

    let target_batch = match args.batch_id {
        Some(ref b) => Some(BatchId::from_uuid(uuid::Uuid::parse_str(b).map_err(
            |e| AgentClientError::Daemon {
                code: "INVALID_ARGUMENTS".to_string(),
                message: format!("Invalid batch_id: {e}"),
            },
        )?)),
        None => batch_id,
    };

    let mut payload = serde_json::json!({
        "path": args.path,
        "expected_before_token": args.expected_before_token,
        "content": args.content,
    });
    if let Some(action) = args.action {
        payload["action"] = serde_json::Value::String(action);
    }
    if let Some(search) = args.search_content {
        payload["search_content"] = serde_json::Value::String(search);
    }

    let resp = client.call_and_wait("write_file", target_batch, client_request_id, payload)?;

    Ok(serde_json::json!({
        "operation_id": resp.operation_id.map(|id| id.to_string()),
        "status": resp.state,
        "result": resp.result,
    }))
}
