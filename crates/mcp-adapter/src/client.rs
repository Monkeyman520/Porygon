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
    #[error("Session bootstrap failed: {0}")]
    SessionBootstrap(String),
}

/// Agent IPC client. Sessions are daemon-issued via session_open and bound to the OS peer.
pub struct AgentClient {
    endpoint_path: String,
    operator_principal: String,
    session_token: std::sync::Mutex<Option<SessionToken>>,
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
        Self {
            endpoint_path: endpoint_path.into(),
            operator_principal: operator_principal.into(),
            session_token: std::sync::Mutex::new(None),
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

    pub fn session_token(&self) -> Option<SessionToken> {
        self.session_token.lock().ok().and_then(|g| g.clone())
    }

    #[cfg(windows)]
    pub fn connect(&self) -> Result<std::fs::File, AgentClientError> {
        daemon::ipc::endpoint_windows::connect_named_pipe(&self.endpoint_path)
            .map_err(AgentClientError::Io)
    }

    #[cfg(unix)]
    pub fn connect(&self) -> Result<std::os::unix::net::UnixStream, AgentClientError> {
        std::os::unix::net::UnixStream::connect(&self.endpoint_path).map_err(AgentClientError::Io)
    }

    /// Bootstraps a daemon-signed Agent session for this OS peer.
    pub fn connect_authorized<S: Read + Write>(
        &self,
        stream: &mut S,
    ) -> Result<SessionToken, AgentClientError> {
        let req = AgentRpcRequest {
            id: format!("agent-session-{}", uuid::Uuid::now_v7()),
            token: bootstrap_token(&self.endpoint_path),
            method: "session_open".to_string(),
            project_id: self.project_id,
            workspace_id: self.workspace_id,
            batch_id: None,
            client_request_id: ClientRequestId::new(format!(
                "req-session-{}",
                uuid::Uuid::now_v7()
            )),
            request_digest: String::new(),
            payload: serde_json::json!({ "principal": self.operator_principal }),
        };
        let req_bytes = serde_json::to_vec(&req)?;
        write_frame(stream, &req_bytes)?;
        let resp_bytes = read_frame(stream, DEFAULT_MAX_FRAME_BYTES)?;
        let resp: AgentRpcResponse = serde_json::from_slice(&resp_bytes)?;
        if !resp.success {
            let msg = resp
                .error
                .map(|e| format!("[{}] {}", e.code, e.message))
                .unwrap_or_else(|| "session_open failed".into());
            return Err(AgentClientError::SessionBootstrap(msg));
        }
        let result = resp
            .result
            .ok_or_else(|| AgentClientError::SessionBootstrap("missing result".into()))?;
        let token_val = result
            .get("token")
            .cloned()
            .ok_or_else(|| AgentClientError::SessionBootstrap("missing token".into()))?;
        let token: SessionToken = serde_json::from_value(token_val)
            .map_err(|e| AgentClientError::SessionBootstrap(e.to_string()))?;
        if let Ok(mut guard) = self.session_token.lock() {
            *guard = Some(token.clone());
        }
        Ok(token)
    }

    pub fn call_stream<S: Read + Write>(
        &self,
        stream: &mut S,
        method: &str,
        batch_id: Option<BatchId>,
        client_request_id: ClientRequestId,
        payload: serde_json::Value,
    ) -> Result<AgentRpcResponse, AgentClientError> {
        let token = {
            let guard = self
                .session_token
                .lock()
                .map_err(|_| AgentClientError::SessionBootstrap("session lock poisoned".into()))?;
            match guard.as_ref() {
                Some(t) => t.clone(),
                None => {
                    drop(guard);
                    self.connect_authorized(stream)?
                }
            }
        };

        let payload_bytes = serde_json::to_vec(&payload)?;
        let mut hasher = Sha256::new();
        hasher.update(&payload_bytes);
        let request_digest = hex::encode(hasher.finalize());

        let req = AgentRpcRequest {
            id: format!("mcp-req-{}", uuid::Uuid::now_v7()),
            token,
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

fn bootstrap_token(endpoint_path: &str) -> SessionToken {
    SessionToken {
        token_id: "bootstrap".into(),
        role: EndpointRole::Agent,
        principal: "bootstrap".into(),
        expires_at: time::OffsetDateTime::now_utc() + time::Duration::minutes(1),
        peer_fingerprint: "bootstrap".into(),
        endpoint_path: endpoint_path.to_string(),
        mac: String::new(),
    }
}
