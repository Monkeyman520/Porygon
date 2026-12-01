use crate::client::{AgentClient, AgentClientError};
use domain::{BatchId, ClientRequestId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadFileArgs {
    pub path: String,
    pub batch_id: Option<String>,
    pub byte_range: Option<(u64, u64)>,
    pub line_range: Option<(usize, usize)>,
}

pub fn handle_read_file(
    client: &AgentClient,
    batch_id: Option<BatchId>,
    client_request_id: ClientRequestId,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, AgentClientError> {
    let args: ReadFileArgs =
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

    let resp = client.call_and_wait(
        "read_file",
        target_batch,
        client_request_id,
        serde_json::json!({
            "path": args.path,
            "byte_range": args.byte_range,
            "line_range": args.line_range,
        }),
    )?;

    Ok(serde_json::json!({
        "operation_id": resp.operation_id.map(|id| id.to_string()),
        "status": resp.state,
        "content": resp.result,
    }))
}
