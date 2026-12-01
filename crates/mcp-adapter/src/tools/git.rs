use crate::client::{AgentClient, AgentClientError};
use domain::{BatchId, ClientRequestId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitArgs {
    pub action: String,
    pub batch_id: Option<String>,
}

pub fn handle_git(
    client: &AgentClient,
    batch_id: Option<BatchId>,
    client_request_id: ClientRequestId,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, AgentClientError> {
    let args: GitArgs =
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

    let method = match args.action.as_str() {
        "status" | "diff" | "head_commit" | "log" => "git_inspect",
        _ => "git",
    };

    let resp = client.call_and_wait(
        method,
        target_batch,
        client_request_id,
        serde_json::json!({
            "action": args.action,
        }),
    )?;

    Ok(serde_json::json!({
        "operation_id": resp.operation_id.map(|id| id.to_string()),
        "status": resp.state,
        "result": resp.result,
    }))
}
