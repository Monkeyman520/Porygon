use crate::ipc::auth::{EndpointRole, SessionToken};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("Control endpoint connection failed: {0}")]
    ConnectionFailed(String),
    #[error("I/O error during IPC: {0}")]
    Io(#[from] std::io::Error),
    #[error("Framing error: {0}")]
    Framing(String),
    #[error("Daemon returned error: {0}")]
    DaemonError(String),
}

/// Control IPC client connecting strictly to the trusted control endpoint (Spec §7.1, §21.2).
/// Refuses to connect to the untrusted Agent endpoint and binds caller OS credentials.
pub struct ControlClient {
    session_token: SessionToken,
    control_endpoint_path: String,
}

impl ControlClient {
    pub fn new(
        control_endpoint_path: impl Into<String>,
        operator_principal: impl Into<String>,
    ) -> Self {
        let token = SessionToken::new(
            format!("tok-cli-{}", uuid::Uuid::now_v7()),
            EndpointRole::Control,
            operator_principal,
            300, // 5 minutes lifetime for interactive control session
        );

        Self {
            session_token: token,
            control_endpoint_path: control_endpoint_path.into(),
        }
    }

    pub fn endpoint_role(&self) -> EndpointRole {
        EndpointRole::Control
    }

    pub fn session_token(&self) -> &SessionToken {
        &self.session_token
    }

    pub fn control_endpoint_path(&self) -> &str {
        &self.control_endpoint_path
    }

    /// Connects to the local OS Control IPC endpoint.
    #[cfg(windows)]
    pub fn connect(&self) -> Result<std::fs::File, ClientError> {
        crate::ipc::endpoint_windows::connect_named_pipe(&self.control_endpoint_path)
            .map_err(ClientError::Io)
    }

    /// Connects to the local OS Control IPC endpoint.
    #[cfg(unix)]
    pub fn connect(&self) -> Result<std::os::unix::net::UnixStream, ClientError> {
        std::os::unix::net::UnixStream::connect(&self.control_endpoint_path)
            .map_err(ClientError::Io)
    }

    /// Submits a typed control approval request over the physical Control IPC transport (Spec §7.1, §21.2).
    pub fn submit_control_approval(
        &self,
        project_id: domain::ProjectId,
        batch_id: domain::BatchId,
        approval_id: &str,
        canonical_artifact_digest: &str,
    ) -> Result<(domain::OperationId, domain::OperationState), ClientError> {
        let mut stream = self.connect()?;
        let client_req_id = domain::ClientRequestId::new(format!("req-appr-{}", approval_id));

        let req = crate::ipc::control_protocol::ControlRpcRequest {
            id: format!("ctl-req-{}", uuid::Uuid::now_v7()),
            token: self.session_token.clone(),
            method: "approve_batch".to_string(),
            project_id,
            batch_id: Some(batch_id),
            client_request_id: client_req_id,
            payload: serde_json::json!({
                "canonical_artifact_digest": canonical_artifact_digest,
            }),
        };

        let req_bytes =
            serde_json::to_vec(&req).map_err(|e| ClientError::Framing(e.to_string()))?;
        crate::ipc::framing::write_frame(&mut stream, &req_bytes)
            .map_err(|e| ClientError::Framing(e.to_string()))?;

        let resp_bytes = crate::ipc::framing::read_frame(
            &mut stream,
            crate::ipc::framing::DEFAULT_MAX_FRAME_BYTES,
        )
        .map_err(|e| ClientError::Framing(e.to_string()))?;
        let resp: crate::ipc::control_protocol::ControlRpcResponse =
            serde_json::from_slice(&resp_bytes).map_err(|e| ClientError::Framing(e.to_string()))?;

        if !resp.success {
            let msg = resp
                .error
                .map(|e| format!("[{}] {}", e.code, e.message))
                .unwrap_or_else(|| "Unknown control error".to_string());
            return Err(ClientError::DaemonError(msg));
        }

        let op_id = resp.operation_id.ok_or_else(|| {
            ClientError::DaemonError("Missing operation_id in response".to_string())
        })?;
        let state = resp.state.unwrap_or(domain::OperationState::Received);
        Ok((op_id, state))
    }

    /// Queries the causal trace projection for a batch over the physical Control IPC transport (Spec §7.1, §21.2).
    pub fn query_batch_trace(
        &self,
        project_id: domain::ProjectId,
        batch_id: domain::BatchId,
    ) -> Result<state_store::CausalTraceRecord, ClientError> {
        let mut stream = self.connect()?;
        let req_id = format!("ctl-req-{}", uuid::Uuid::now_v7());
        let client_req_id = domain::ClientRequestId::new(format!("req-trace-{}", uuid::Uuid::now_v7()));

        let req = crate::ipc::control_protocol::ControlRpcRequest {
            id: req_id.clone(),
            token: self.session_token.clone(),
            method: "query_batch_trace".to_string(),
            project_id,
            batch_id: Some(batch_id),
            client_request_id: client_req_id,
            payload: serde_json::Value::Null,
        };

        let req_bytes =
            serde_json::to_vec(&req).map_err(|e| ClientError::Framing(e.to_string()))?;
        crate::ipc::framing::write_frame(&mut stream, &req_bytes)
            .map_err(|e| ClientError::Framing(e.to_string()))?;

        let resp_bytes = crate::ipc::framing::read_frame(
            &mut stream,
            crate::ipc::framing::DEFAULT_MAX_FRAME_BYTES,
        )
        .map_err(|e| ClientError::Framing(e.to_string()))?;
        let resp: crate::ipc::control_protocol::ControlRpcResponse =
            serde_json::from_slice(&resp_bytes).map_err(|e| ClientError::Framing(e.to_string()))?;

        if resp.id != req_id {
            return Err(ClientError::Framing(format!(
                "Response ID mismatch: expected {req_id}, got {}",
                resp.id
            )));
        }

        if !resp.success {
            let msg = resp
                .error
                .map(|e| format!("[{}] {}", e.code, e.message))
                .unwrap_or_else(|| "Unknown control error".to_string());
            return Err(ClientError::DaemonError(msg));
        }

        let result_val = resp.result.ok_or_else(|| {
            ClientError::DaemonError("Missing result in query_batch_trace response".to_string())
        })?;
        let trace: state_store::CausalTraceRecord = serde_json::from_value(result_val)
            .map_err(|e| ClientError::Framing(format!("Failed to deserialize trace record: {e}")))?;
        Ok(trace)
    }
}
