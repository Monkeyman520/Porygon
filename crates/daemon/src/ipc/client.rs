use crate::ipc::auth::{EndpointRole, SessionToken};
use crate::ipc::framing::{DEFAULT_MAX_FRAME_BYTES, read_frame, write_frame};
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
    #[error("Session bootstrap failed: {0}")]
    SessionBootstrap(String),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectRegistrationResult {
    pub project_id: domain::ProjectId,
    pub workspace_id: domain::WorkspaceId,
    pub canonical_root: std::path::PathBuf,
    pub volume_id: String,
    pub security_grade: String,
    pub git_head_commit: String,
}

/// Control IPC client connecting strictly to the trusted control endpoint (Spec §7.1, §21.2).
/// Sessions are always daemon-issued via `session_open` and bound to the OS peer.
pub struct ControlClient {
    control_endpoint_path: String,
    operator_principal: String,
    session_token: std::sync::Mutex<Option<SessionToken>>,
}

impl ControlClient {
    pub fn new(
        control_endpoint_path: impl Into<String>,
        operator_principal: impl Into<String>,
    ) -> Self {
        Self {
            control_endpoint_path: control_endpoint_path.into(),
            operator_principal: operator_principal.into(),
            session_token: std::sync::Mutex::new(None),
        }
    }

    pub fn endpoint_role(&self) -> EndpointRole {
        EndpointRole::Control
    }

    pub fn operator_principal(&self) -> &str {
        &self.operator_principal
    }

    pub fn session_token(&self) -> Option<SessionToken> {
        self.session_token.lock().ok().and_then(|g| g.clone())
    }

    pub fn control_endpoint_path(&self) -> &str {
        &self.control_endpoint_path
    }

    #[cfg(windows)]
    pub fn connect(&self) -> Result<std::fs::File, ClientError> {
        crate::ipc::endpoint_windows::connect_named_pipe(&self.control_endpoint_path)
            .map_err(ClientError::Io)
    }

    #[cfg(unix)]
    pub fn connect(&self) -> Result<std::os::unix::net::UnixStream, ClientError> {
        std::os::unix::net::UnixStream::connect(&self.control_endpoint_path)
            .map_err(ClientError::Io)
    }

    /// Opens a connection and bootstraps a daemon-signed Control session for this OS peer.
    pub fn connect_authorized<S: std::io::Read + std::io::Write>(
        &self,
        stream: &mut S,
    ) -> Result<SessionToken, ClientError> {
        let req = crate::ipc::control_protocol::ControlRpcRequest {
            id: format!("ctl-session-{}", uuid::Uuid::now_v7()),
            // Bootstrap does not require a prior MAC; authorized solely by OS peer + endpoint.
            token: dummy_bootstrap_token(&self.control_endpoint_path),
            method: "session_open".to_string(),
            project_id: domain::ProjectId::new_v7(),
            batch_id: None,
            client_request_id: domain::ClientRequestId::new(format!(
                "req-session-{}",
                uuid::Uuid::now_v7()
            )),
            payload: serde_json::json!({ "principal": self.operator_principal }),
        };

        let req_bytes =
            serde_json::to_vec(&req).map_err(|e| ClientError::Framing(e.to_string()))?;
        write_frame(stream, &req_bytes).map_err(|e| ClientError::Framing(e.to_string()))?;
        let resp_bytes = read_frame(stream, DEFAULT_MAX_FRAME_BYTES)
            .map_err(|e| ClientError::Framing(e.to_string()))?;
        let resp: crate::ipc::control_protocol::ControlRpcResponse =
            serde_json::from_slice(&resp_bytes).map_err(|e| ClientError::Framing(e.to_string()))?;

        if !resp.success {
            let msg = resp
                .error
                .map(|e| format!("[{}] {}", e.code, e.message))
                .unwrap_or_else(|| "Unknown session_open error".to_string());
            return Err(ClientError::SessionBootstrap(msg));
        }

        let result = resp
            .result
            .ok_or_else(|| ClientError::SessionBootstrap("missing result".into()))?;
        let token: SessionToken = serde_json::from_value(
            result
                .get("token")
                .cloned()
                .ok_or_else(|| ClientError::SessionBootstrap("missing token".into()))?,
        )
        .map_err(|e| ClientError::SessionBootstrap(e.to_string()))?;
        Ok(token)
    }

    fn send_control<S: std::io::Read + std::io::Write>(
        &self,
        stream: &mut S,
        token: &SessionToken,
        method: &str,
        project_id: domain::ProjectId,
        batch_id: Option<domain::BatchId>,
        payload: serde_json::Value,
        expected_id: Option<&str>,
    ) -> Result<crate::ipc::control_protocol::ControlRpcResponse, ClientError> {
        let req_id = format!("ctl-req-{}", uuid::Uuid::now_v7());
        let client_req_id =
            domain::ClientRequestId::new(format!("req-{}-{}", method, uuid::Uuid::now_v7()));

        let req = crate::ipc::control_protocol::ControlRpcRequest {
            id: req_id.clone(),
            token: token.clone(),
            method: method.to_string(),
            project_id,
            batch_id,
            client_request_id: client_req_id,
            payload,
        };

        let req_bytes =
            serde_json::to_vec(&req).map_err(|e| ClientError::Framing(e.to_string()))?;
        write_frame(stream, &req_bytes).map_err(|e| ClientError::Framing(e.to_string()))?;
        let resp_bytes = read_frame(stream, DEFAULT_MAX_FRAME_BYTES)
            .map_err(|e| ClientError::Framing(e.to_string()))?;
        let resp: crate::ipc::control_protocol::ControlRpcResponse =
            serde_json::from_slice(&resp_bytes).map_err(|e| ClientError::Framing(e.to_string()))?;

        if let Some(expected) = expected_id {
            if resp.id != expected && resp.id != req_id {
                return Err(ClientError::Framing(format!(
                    "Response ID mismatch: expected {expected}, got {}",
                    resp.id
                )));
            }
        }

        Ok(resp)
    }

    pub fn submit_control_approval(
        &self,
        project_id: domain::ProjectId,
        batch_id: domain::BatchId,
        approval_id: &str,
        canonical_artifact_digest: &str,
    ) -> Result<(domain::OperationId, domain::OperationState), ClientError> {
        let mut stream = self.connect()?;
        let token = self.connect_authorized(&mut stream)?;
        if let Ok(mut g) = self.session_token.lock() {
            *g = Some(token.clone());
        }

        let resp = self.send_control(
            &mut stream,
            &token,
            "approve_batch",
            project_id,
            Some(batch_id),
            serde_json::json!({
                "canonical_artifact_digest": canonical_artifact_digest,
                "approval_id": approval_id,
            }),
            None,
        )?;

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

    pub fn query_batch_trace(
        &self,
        project_id: domain::ProjectId,
        batch_id: domain::BatchId,
    ) -> Result<state_store::CausalTraceRecord, ClientError> {
        let mut stream = self.connect()?;
        let token = self.connect_authorized(&mut stream)?;
        if let Ok(mut g) = self.session_token.lock() {
            *g = Some(token.clone());
        }

        let resp = self.send_control(
            &mut stream,
            &token,
            "query_batch_trace",
            project_id,
            Some(batch_id),
            serde_json::Value::Null,
            None,
        )?;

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
        let trace: state_store::CausalTraceRecord =
            serde_json::from_value(result_val).map_err(|e| {
                ClientError::Framing(format!("Failed to deserialize trace record: {e}"))
            })?;
        Ok(trace)
    }

    pub fn register_project(
        &self,
        project_name: Option<&str>,
        workspace_path: &std::path::Path,
    ) -> Result<ProjectRegistrationResult, ClientError> {
        let mut stream = self.connect()?;
        let token = self.connect_authorized(&mut stream)?;
        if let Ok(mut g) = self.session_token.lock() {
            *g = Some(token.clone());
        }

        let resp = self.send_control(
            &mut stream,
            &token,
            "register_project",
            domain::ProjectId::new_v7(),
            None,
            serde_json::json!({
                "workspace_path": workspace_path.to_string_lossy().to_string(),
                "project_name": project_name,
            }),
            None,
        )?;

        if !resp.success {
            let msg = resp
                .error
                .map(|e| format!("[{}] {}", e.code, e.message))
                .unwrap_or_else(|| "Unknown control error".to_string());
            return Err(ClientError::DaemonError(msg));
        }

        let result_val = resp.result.ok_or_else(|| {
            ClientError::DaemonError("Missing result in register_project response".to_string())
        })?;
        let result: ProjectRegistrationResult =
            serde_json::from_value(result_val).map_err(|e| {
                ClientError::Framing(format!("Failed to deserialize registration result: {e}"))
            })?;
        Ok(result)
    }

    /// Sends a generic authorized Control RPC request and returns its `result` JSON payload.
    pub fn call_control(
        &self,
        method: &str,
        project_id: domain::ProjectId,
        batch_id: Option<domain::BatchId>,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, ClientError> {
        let mut stream = self.connect()?;
        let token = self.connect_authorized(&mut stream)?;
        if let Ok(mut g) = self.session_token.lock() {
            *g = Some(token.clone());
        }

        let resp = self.send_control(
            &mut stream,
            &token,
            method,
            project_id,
            batch_id,
            payload,
            None,
        )?;
        if !resp.success {
            let msg = resp
                .error
                .map(|e| format!("[{}] {}", e.code, e.message))
                .unwrap_or_else(|| "Unknown control error".to_string());
            return Err(ClientError::DaemonError(msg));
        }
        Ok(resp.result.unwrap_or(serde_json::Value::Null))
    }

    pub fn publish_batch(
        &self,
        project_id: domain::ProjectId,
        batch_id: domain::BatchId,
    ) -> Result<serde_json::Value, ClientError> {
        self.call_control(
            "publish_batch",
            project_id,
            Some(batch_id),
            serde_json::json!({}),
        )
    }

    pub fn get_review_artifact(
        &self,
        project_id: domain::ProjectId,
        batch_id: domain::BatchId,
    ) -> Result<(publisher::CanonicalReviewArtifact, String), ClientError> {
        let val = self.call_control(
            "get_review_artifact",
            project_id,
            Some(batch_id),
            serde_json::json!({}),
        )?;
        let artifact: publisher::CanonicalReviewArtifact =
            serde_json::from_value(val["artifact"].clone()).map_err(|e| {
                ClientError::Framing(format!(
                    "Failed to deserialize CanonicalReviewArtifact: {e}"
                ))
            })?;
        let digest = val["canonical_artifact_digest"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        Ok((artifact, digest))
    }

    pub fn list_batches(
        &self,
        project_id: Option<domain::ProjectId>,
    ) -> Result<Vec<state_store::BatchRecord>, ClientError> {
        let pid = project_id.unwrap_or_else(domain::ProjectId::new_v7);
        let payload = match project_id {
            Some(p) => serde_json::json!({ "project_id": p.to_string() }),
            None => serde_json::json!({}),
        };
        let val = self.call_control("list_batches", pid, None, payload)?;
        serde_json::from_value(val)
            .map_err(|e| ClientError::Framing(format!("Failed to deserialize batch list: {e}")))
    }

    pub fn storage_status(&self) -> Result<serde_json::Value, ClientError> {
        self.call_control(
            "storage_status",
            domain::ProjectId::new_v7(),
            None,
            serde_json::json!({}),
        )
    }

    pub fn run_gc(&self) -> Result<crate::coordinator::GcSummary, ClientError> {
        let val = self.call_control(
            "run_gc",
            domain::ProjectId::new_v7(),
            None,
            serde_json::json!({}),
        )?;
        serde_json::from_value(val)
            .map_err(|e| ClientError::Framing(format!("Failed to deserialize GC summary: {e}")))
    }

    pub fn backup_create(
        &self,
        target_dir: &std::path::Path,
        passphrase: &str,
    ) -> Result<crate::backup::BackupManifest, ClientError> {
        let val = self.call_control(
            "backup_create",
            domain::ProjectId::new_v7(),
            None,
            serde_json::json!({
                "target_dir": target_dir.to_string_lossy().to_string(),
                "passphrase": passphrase,
            }),
        )?;
        serde_json::from_value(val)
            .map_err(|e| ClientError::Framing(format!("Failed to deserialize BackupManifest: {e}")))
    }

    pub fn backup_verify(
        &self,
        backup_dir: &std::path::Path,
        quarantine_dir: &std::path::Path,
        passphrase: &str,
    ) -> Result<crate::backup::BackupManifest, ClientError> {
        let val = self.call_control(
            "backup_verify",
            domain::ProjectId::new_v7(),
            None,
            serde_json::json!({
                "backup_dir": backup_dir.to_string_lossy().to_string(),
                "quarantine_dir": quarantine_dir.to_string_lossy().to_string(),
                "passphrase": passphrase,
            }),
        )?;
        serde_json::from_value(val)
            .map_err(|e| ClientError::Framing(format!("Failed to deserialize BackupManifest: {e}")))
    }

    pub fn reveal_secret(
        &self,
        project_id: domain::ProjectId,
        batch_id: Option<domain::BatchId>,
        blob_digest: Option<&str>,
        path: Option<&str>,
        destination_sink: &str,
        user_presence_confirmed: bool,
    ) -> Result<(Vec<u8>, String, String), ClientError> {
        let mut payload = serde_json::json!({
            "user_presence_confirmed": user_presence_confirmed,
            "destination_sink": destination_sink,
        });
        if let Some(d) = blob_digest {
            payload["blob_digest"] = serde_json::Value::String(d.to_string());
        }
        if let Some(p) = path {
            payload["path"] = serde_json::Value::String(p.to_string());
        }
        let val = self.call_control("reveal_secret", project_id, batch_id, payload)?;
        let hex_str = val["plaintext_hex"].as_str().unwrap_or_default();
        let bytes = hex::decode(hex_str)
            .map_err(|e| ClientError::Framing(format!("Invalid plaintext_hex: {e}")))?;
        let sha = val["secret_sha256"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let audit_id = val["audit_event_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        Ok((bytes, sha, audit_id))
    }
}

/// Placeholder token used only for the session_open bootstrap frame.
/// It carries no MAC and is never accepted for privileged methods.
fn dummy_bootstrap_token(endpoint_path: &str) -> SessionToken {
    SessionToken {
        token_id: "bootstrap".into(),
        role: EndpointRole::Control,
        principal: "bootstrap".into(),
        expires_at: time::OffsetDateTime::now_utc() + time::Duration::minutes(1),
        peer_fingerprint: "bootstrap".into(),
        endpoint_path: endpoint_path.to_string(),
        mac: String::new(),
    }
}
