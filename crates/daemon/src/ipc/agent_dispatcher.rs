use crate::coordinator::DaemonCoordinator;
use crate::ipc::agent_protocol::{AgentRpcRequest, AgentRpcResponse};
use crate::ipc::auth::{
    AuthError, EndpointRole, PeerIdentity, is_session_bootstrap_method, require_role_separation,
};
use crate::ipc::framing::{DEFAULT_MAX_FRAME_BYTES, read_frame, write_frame};
use state_store::AdmissionRequest;
use std::io::{Read, Write};
use std::sync::Arc;

/// Dispatches requests received on the Agent IPC endpoint.
pub struct AgentRpcDispatcher {
    coordinator: Arc<DaemonCoordinator>,
    endpoint_path: String,
    peer: PeerIdentity,
}

impl AgentRpcDispatcher {
    pub fn new(coordinator: Arc<DaemonCoordinator>, endpoint_path: impl Into<String>) -> Self {
        Self {
            coordinator,
            endpoint_path: endpoint_path.into(),
            peer: PeerIdentity::unverified(0),
        }
    }

    /// Binds the OS-authenticated peer identity for this connection (Spec §4, §20).
    pub fn with_peer_identity(mut self, peer: PeerIdentity) -> Self {
        self.peer = peer;
        self
    }

    pub fn endpoint_path(&self) -> &str {
        &self.endpoint_path
    }

    pub fn peer(&self) -> &PeerIdentity {
        &self.peer
    }

    fn handle_session_open(&self, req: AgentRpcRequest) -> AgentRpcResponse {
        let principal = req
            .payload
            .get("principal")
            .and_then(|v| v.as_str())
            .unwrap_or("agent")
            .to_string();
        match self.coordinator.issue_session(
            EndpointRole::Agent,
            principal,
            &self.peer,
            &self.endpoint_path,
            3600,
        ) {
            Ok(token) => AgentRpcResponse {
                id: req.id,
                success: true,
                operation_id: None,
                state: None,
                result: Some(serde_json::json!({ "token": token })),
                error: None,
            },
            Err(e) => AgentRpcResponse::err(req.id, "AUTH_FAILED", e.to_string(), false),
        }
    }

    /// Handles a single incoming Agent RPC request, executing admission or query and returning a response.
    pub fn handle_request(&self, req: AgentRpcRequest) -> AgentRpcResponse {
        let req_id = req.id.clone();

        // Bootstrap: issue a daemon-signed session bound to this OS peer + physical endpoint.
        if is_session_bootstrap_method(&req.method) {
            return self.handle_session_open(req);
        }

        let is_allowed_agent_method = matches!(
            req.method.as_str(),
            "read_file"
                | "write_file"
                | "git"
                | "git_inspect"
                | "git_mutate"
                | "monty"
                | "monty_transform"
                | "batch_create"
                | "batch_status"
                | "batch_prepare"
                | "batch_seal"
                | "batch_abort"
                | "get_operation_status"
                | "get_batch_status"
        );

        if !is_allowed_agent_method {
            return AgentRpcResponse::err(
                req_id,
                "FORBIDDEN_METHOD",
                format!(
                    "Method '{}' is forbidden or unadvertised on the Agent endpoint",
                    req.method
                ),
                false,
            );
        }

        // Verify daemon-issued session against peer + endpoint (never trust client role claims).
        if let Err(e) = self.coordinator.verify_session(
            EndpointRole::Agent,
            &self.endpoint_path,
            &self.peer,
            &req.token,
        ) {
            let code = match e {
                AuthError::RoleSeparationUnproven => "ROLE_SEPARATION_UNPROVEN",
                AuthError::Expired(_) => "AUTH_FAILED",
                _ => "AUTH_FAILED",
            };
            return AgentRpcResponse::err(req_id, code, e.to_string(), false);
        }

        if req.method == "get_operation_status" {
            let op_res =
                if let Some(op_id_str) = req.payload.get("operation_id").and_then(|v| v.as_str()) {
                    match uuid::Uuid::parse_str(op_id_str) {
                        Ok(u) => self
                            .coordinator
                            .query_operation(domain::OperationId::from_uuid(u)),
                        Err(e) => {
                            return AgentRpcResponse::err(
                                req_id,
                                "INVALID_ARGUMENT",
                                format!("Invalid operation_id UUID: {e}"),
                                false,
                            );
                        }
                    }
                } else {
                    self.coordinator.query_operation_by_client_request(
                        &req.token.principal,
                        req.token.role.as_str(),
                        req.project_id,
                        &req.client_request_id,
                    )
                };
            return match op_res {
                Ok(Some(record)) => {
                    let res_val = record
                        .result_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
                    let err_val = record.error_json.as_ref().map(|e| {
                        crate::ipc::agent_protocol::AgentRpcError {
                            code: "EXECUTION_FAILED".to_string(),
                            message: e.clone(),
                            retryable: false,
                        }
                    });
                    AgentRpcResponse {
                        id: req_id,
                        success: true,
                        operation_id: Some(record.operation_id),
                        state: Some(record.state),
                        result: res_val,
                        error: err_val,
                    }
                }
                Ok(None) => {
                    AgentRpcResponse::err(req_id, "NOT_FOUND", "Operation not found", false)
                }
                Err(e) => AgentRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string(), false),
            };
        }

        if req.method == "get_batch_status" {
            let Some(batch_id) = req.batch_id else {
                return AgentRpcResponse::err(
                    req_id,
                    "INVALID_ARGUMENT",
                    "batch_id is required",
                    false,
                );
            };
            return match self.coordinator.query_batch(batch_id) {
                Ok(Some(record)) => AgentRpcResponse {
                    id: req_id,
                    success: true,
                    operation_id: None,
                    state: None,
                    result: Some(serde_json::json!({
                        "batch_id": record.batch_id.to_string(),
                        "workspace_id": record.workspace_id.to_string(),
                        "project_id": record.project_id.to_string(),
                        "state": record.state,
                        "head_revision": record.head_revision,
                        "base_commit_hash": record.base_commit_hash,
                    })),
                    error: None,
                },
                Ok(None) => AgentRpcResponse::err(req_id, "NOT_FOUND", "Batch not found", false),
                Err(e) => AgentRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string(), false),
            };
        }

        let initial_state = if self.coordinator.worker_queue_enabled() {
            domain::OperationState::Queued
        } else {
            domain::OperationState::Received
        };
        let admission_req = AdmissionRequest::new(
            domain::OperationId::new_v7(),
            req.project_id,
            req.client_request_id.clone(),
            &req.token.principal,
            req.token.role.as_str(),
            &req.request_digest,
        )
        .with_method(&req.method)
        .with_payload_json(req.payload.to_string())
        .with_initial_state(initial_state);
        let admission_req = if let Some(ws) = req.workspace_id {
            admission_req.with_workspace(ws)
        } else {
            admission_req
        };
        let admission_req = if let Some(b) = req.batch_id {
            admission_req.with_batch(b)
        } else {
            admission_req
        };

        match self.coordinator.handle_admit_operation(
            EndpointRole::Agent,
            &req.token,
            &self.peer,
            &self.endpoint_path,
            &req.method,
            admission_req,
        ) {
            Ok((op_id, state)) => {
                let mut result_json = None;
                if let Ok(Some(rec)) = self.coordinator.query_operation(op_id) {
                    if let Some(r) = rec.result_json {
                        result_json = serde_json::from_str(&r).ok();
                    }
                }
                AgentRpcResponse::ok(req_id, op_id, state, result_json)
            }
            Err(e) => match &e {
                crate::coordinator::CoordinatorError::ProjectNotFound(proj_id) => {
                    AgentRpcResponse::err(
                        req_id,
                        "PROJECT_NOT_FOUND",
                        format!("Project '{proj_id}' is not registered with the daemon"),
                        false,
                    )
                }
                crate::coordinator::CoordinatorError::Auth(AuthError::RoleSeparationUnproven) => {
                    AgentRpcResponse::err(req_id, "ROLE_SEPARATION_UNPROVEN", e.to_string(), false)
                }
                _ => AgentRpcResponse::err(req_id, "ADMISSION_FAILED", e.to_string(), false),
            },
        }
    }

    /// Serves a framed connection stream loop until EOF or error.
    pub fn serve_connection<S: Read + Write>(&self, mut stream: S) {
        loop {
            let frame = match read_frame(&mut stream, DEFAULT_MAX_FRAME_BYTES) {
                Ok(bytes) => bytes,
                Err(_) => break,
            };

            let req: AgentRpcRequest = match serde_json::from_slice(&frame) {
                Ok(r) => r,
                Err(e) => {
                    let err_resp = AgentRpcResponse::err(
                        "unknown",
                        "DESERIALIZATION_ERROR",
                        e.to_string(),
                        false,
                    );
                    if let Ok(bytes) = serde_json::to_vec(&err_resp) {
                        let _ = write_frame(&mut stream, &bytes);
                    }
                    continue;
                }
            };

            let resp = self.handle_request(req);
            if let Ok(bytes) = serde_json::to_vec(&resp) {
                if write_frame(&mut stream, &bytes).is_err() {
                    break;
                }
            }
        }
    }

    /// Convenience constructor used by tests that have no live OS peer.
    pub fn for_test(coordinator: Arc<DaemonCoordinator>, endpoint_path: impl Into<String>) -> Self {
        Self::new(coordinator, endpoint_path)
    }
}

// Silence unused import when require_role_separation is only used via coordinator path.
#[allow(unused_imports)]
use require_role_separation as _require_role_separation;
