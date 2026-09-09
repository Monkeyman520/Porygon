use daemon::ipc::agent_protocol::{AgentRpcRequest, AgentRpcResponse};
use daemon::ipc::auth::{EndpointRole, SessionToken};
use daemon::ipc::framing::{DEFAULT_MAX_FRAME_BYTES, read_frame, write_frame};
use domain::{BatchId, ClientRequestId, ProjectId, WorkspaceId};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AgentClientError {
    #[error("I/O error during daemon communication: {0}")]
    Io(#[from] io::Error),
    #[error("Framing error: {0}")]
    Framing(#[from] daemon::ipc::framing::FramingError),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Daemon error [{code}]: {message}")]
    Daemon { code: String, message: String },
    #[error("Transport disconnected")]
    Disconnected,
}

/// Agent IPC client connecting to the daemon's local Agent endpoint over OS transport (Named Pipe / Unix Socket).
/// Holds zero durable state; disposable per session.
pub struct AgentClient {
    endpoint_path: String,
    session_token: SessionToken,
    project_id: ProjectId,
    workspace_id: Option<WorkspaceId>,
}

impl AgentClient {
    pub fn new(
        endpoint_path: impl Into<String>,
        operator_principal: impl Into<String>,
        project_id: ProjectId,
        workspace_id: Option<WorkspaceId>,
    ) -> Self {
        let token = SessionToken::new(
            format!("tok-agent-{}", uuid::Uuid::now_v7()),
            EndpointRole::Agent,
            operator_principal,
            3600, // 1 hour lifetime for MCP agent session
        );
        Self {
            endpoint_path: endpoint_path.into(),
            session_token: token,
            project_id,
            workspace_id,
        }
    }

    pub fn endpoint_path(&self) -> &str {
        &self.endpoint_path
    }

    pub fn project_id(&self) -> ProjectId {
        self.project_id
    }

    pub fn workspace_id(&self) -> Option<WorkspaceId> {
        self.workspace_id
    }

    pub fn session_token(&self) -> &SessionToken {
        &self.session_token
    }

    /// Connects to the local OS Agent IPC endpoint (Spec §20).
    #[cfg(windows)]
    pub fn connect(&self) -> Result<std::fs::File, AgentClientError> {
        daemon::ipc::endpoint_windows::connect_named_pipe(&self.endpoint_path)
            .map_err(AgentClientError::Io)
    }

    /// Connects to the local OS Agent IPC endpoint (Spec §20).
    #[cfg(unix)]
    pub fn connect(&self) -> Result<std::os::unix::net::UnixStream, AgentClientError> {
        std::os::unix::net::UnixStream::connect(&self.endpoint_path)
            .map_err(AgentClientError::Io)
    }

    /// Invokes a method on the daemon over an active duplex stream.
    pub fn call_stream<S: Read + Write>(
        &self,
        stream: &mut S,
        method: &str,
        batch_id: Option<BatchId>,
        client_request_id: ClientRequestId,
        payload: serde_json::Value,
    ) -> Result<AgentRpcResponse, AgentClientError> {
        let payload_bytes = serde_json::to_vec(&payload)?;
        let mut hasher = Sha256::new();
        hasher.update(&payload_bytes);
        let request_digest = hex::encode(hasher.finalize());

        let req = AgentRpcRequest {
            id: format!("mcp-req-{}", uuid::Uuid::now_v7()),
            token: self.session_token.clone(),
            method: method.to_string(),
            project_id: self.project_id,
            workspace_id: self.workspace_id,
            batch_id,
            client_request_id,
            request_digest,
            payload,
        };

        let req_bytes = serde_json::to_vec(&req)?;
        write_frame(stream, &req_bytes)?;

        let resp_bytes = read_frame(stream, DEFAULT_MAX_FRAME_BYTES)?;
        let resp: AgentRpcResponse = serde_json::from_slice(&resp_bytes)?;

        if !resp.success {
            if let Some(err) = resp.error {
                return Err(AgentClientError::Daemon {
                    code: err.code,
                    message: err.message,
                });
            } else {
                return Err(AgentClientError::Daemon {
                    code: "UNKNOWN".to_string(),
                    message: "Unknown daemon error".to_string(),
                });
            }
        }

        Ok(resp)
    }

    /// Connects to the daemon endpoint, sends a request, and receives the response.
    pub fn call(
        &self,
        method: &str,
        batch_id: Option<BatchId>,
        client_request_id: ClientRequestId,
        payload: serde_json::Value,
    ) -> Result<AgentRpcResponse, AgentClientError> {
        let mut conn = self.connect()?;
        self.call_stream(&mut conn, method, batch_id, client_request_id, payload)
    }
}
