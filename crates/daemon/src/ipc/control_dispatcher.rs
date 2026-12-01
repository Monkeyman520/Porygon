use crate::coordinator::DaemonCoordinator;
use crate::ipc::auth::{
    AuthError, EndpointRole, PeerIdentity, is_session_bootstrap_method, require_role_separation,
};
use crate::ipc::control_protocol::{ControlRpcRequest, ControlRpcResponse};
use crate::ipc::framing::{DEFAULT_MAX_FRAME_BYTES, read_frame, write_frame};
use state_store::AdmissionRequest;
use std::io::{Read, Write};
use std::sync::Arc;

/// Dispatches requests received strictly on the Trusted Control IPC endpoint (Spec §7.1, §21.2).
pub struct ControlRpcDispatcher {
    coordinator: Arc<DaemonCoordinator>,
    endpoint_path: String,
    peer: PeerIdentity,
}

impl ControlRpcDispatcher {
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

    fn handle_session_open(&self, req: ControlRpcRequest) -> ControlRpcResponse {
        let principal = req
            .payload
            .get("principal")
            .and_then(|v| v.as_str())
            .unwrap_or("operator")
            .to_string();
        // Fail-closed: control sessions require proven OS peer identity.
        if let Err(e) = require_role_separation(&self.peer) {
            return ControlRpcResponse::err(req.id, "ROLE_SEPARATION_UNPROVEN", e.to_string());
        }
        match self.coordinator.issue_session(
            EndpointRole::Control,
            principal,
            &self.peer,
            &self.endpoint_path,
            300,
        ) {
            Ok(token) => ControlRpcResponse {
                id: req.id,
                success: true,
                operation_id: None,
                state: None,
                result: Some(serde_json::json!({ "token": token })),
                error: None,
            },
            Err(e) => ControlRpcResponse::err(req.id, "AUTH_FAILED", e.to_string()),
        }
    }

    /// Handles a single incoming Control RPC request, enforcing Control role and admission.
    pub fn handle_request(&self, req: ControlRpcRequest) -> ControlRpcResponse {
        let req_id = req.id.clone();

        if is_session_bootstrap_method(&req.method) {
            return self.handle_session_open(req);
        }

        // Human-only capabilities require proven OS peer identity (Spec §4 fail-closed).
        if let Err(e) = require_role_separation(&self.peer) {
            return ControlRpcResponse::err(req_id, "ROLE_SEPARATION_UNPROVEN", e.to_string());
        }

        // Verify daemon-issued session bound to this peer + control endpoint.
        if let Err(e) = self.coordinator.verify_session(
            EndpointRole::Control,
            &self.endpoint_path,
            &self.peer,
            &req.token,
        ) {
            let code = match e {
                AuthError::RoleSeparationUnproven => "ROLE_SEPARATION_UNPROVEN",
                _ => "AUTH_FAILED",
            };
            return ControlRpcResponse::err(req_id, code, e.to_string());
        }

        if let Err(e) =
            crate::ipc::auth::verify_method_permission(EndpointRole::Control, &req.method)
        {
            return ControlRpcResponse::err(req_id, "METHOD_NOT_PERMITTED", e.to_string());
        }

        match req.method.as_str() {
            "register_project" => {
                let workspace_path =
                    match req.payload.get("workspace_path").and_then(|v| v.as_str()) {
                        Some(p) => p,
                        None => {
                            return ControlRpcResponse::err(
                                req_id,
                                "INVALID_ARGUMENT",
                                "workspace_path is required",
                            );
                        }
                    };
                let project_name = req
                    .payload
                    .get("project_name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| {
                        std::path::Path::new(workspace_path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("project")
                            .to_string()
                    });

                match self
                    .coordinator
                    .register_project(project_name, workspace_path)
                {
                    Ok((proj_id, registered)) => {
                        let result_val = serde_json::json!({
                            "project_id": proj_id.to_string(),
                            "workspace_id": registered.workspace_id.to_string(),
                            "canonical_root": registered.canonical_root.to_string_lossy().to_string(),
                            "volume_id": registered.volume_id,
                            "security_grade": format!("{:?}", registered.security_grade),
                            "git_head_commit": registered.git_head_commit,
                        });
                        ControlRpcResponse {
                            id: req_id,
                            success: true,
                            operation_id: None,
                            state: None,
                            result: Some(result_val),
                            error: None,
                        }
                    }
                    Err(e) => ControlRpcResponse::err(req_id, "REGISTRATION_FAILED", e.to_string()),
                }
            }
            "approve_batch" => {
                let Some(batch_id) = req.batch_id else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "batch_id is required",
                    );
                };

                let canonical_digest = req
                    .payload
                    .get("canonical_artifact_digest")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();

                let admission_req = AdmissionRequest::new(
                    domain::OperationId::new_v7(),
                    req.project_id,
                    req.client_request_id,
                    &req.token.principal,
                    "CONTROL",
                    canonical_digest,
                )
                .with_batch(batch_id);

                match self.coordinator.handle_admit_operation(
                    EndpointRole::Control,
                    &req.token,
                    &self.peer,
                    &self.endpoint_path,
                    "approve_batch",
                    admission_req,
                ) {
                    Ok((op_id, state)) => ControlRpcResponse::ok(req_id, op_id, state, None),
                    Err(e) => {
                        let code = match &e {
                            crate::coordinator::CoordinatorError::Auth(
                                AuthError::RoleSeparationUnproven,
                            ) => "ROLE_SEPARATION_UNPROVEN",
                            _ => "ADMISSION_FAILED",
                        };
                        ControlRpcResponse::err(req_id, code, e.to_string())
                    }
                }
            }
            "get_batch_status" => {
                let Some(batch_id) = req.batch_id else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "batch_id is required",
                    );
                };
                match self.coordinator.query_batch(batch_id) {
                    Ok(Some(record)) => ControlRpcResponse {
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
                    Ok(None) => ControlRpcResponse::err(req_id, "NOT_FOUND", "Batch not found"),
                    Err(e) => ControlRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string()),
                }
            }
            "query_batch_trace" => {
                let Some(batch_id) = req.batch_id else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "batch_id is required",
                    );
                };

                // 1. Look up batch record to verify existence and authentic project ownership
                let batch_record = match self.coordinator.query_batch(batch_id) {
                    Ok(Some(rec)) => rec,
                    Ok(None) => {
                        return ControlRpcResponse::err(req_id, "NOT_FOUND", "Batch not found");
                    }
                    Err(e) => {
                        return ControlRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string());
                    }
                };

                // 2. Unconditionally enforce project ownership matching
                if req.project_id != batch_record.project_id {
                    return ControlRpcResponse::err(
                        req_id,
                        "PROJECT_MISMATCH",
                        "Specified project_id does not own batch",
                    );
                }

                // 3. Query causal projection trace for the verified batch
                match self.coordinator.state_reader().query_batch_trace(batch_id) {
                    Ok(trace) => match serde_json::to_value(&trace) {
                        Ok(val) => ControlRpcResponse {
                            id: req_id,
                            success: true,
                            operation_id: None,
                            state: None,
                            result: Some(val),
                            error: None,
                        },
                        Err(e) => {
                            ControlRpcResponse::err(req_id, "SERIALIZATION_ERROR", e.to_string())
                        }
                    },
                    Err(e) => ControlRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string()),
                }
            }
            other => ControlRpcResponse::err(
                req_id,
                "UNKNOWN_METHOD",
                format!("Unknown control method: {other}"),
            ),
        }
    }

    /// Serves a framed connection stream loop until EOF or error.
    pub fn serve_connection<S: Read + Write>(&self, mut stream: S) {
        loop {
            let frame = match read_frame(&mut stream, DEFAULT_MAX_FRAME_BYTES) {
                Ok(bytes) => bytes,
                Err(_) => break,
            };

            let req: ControlRpcRequest = match serde_json::from_slice(&frame) {
                Ok(r) => r,
                Err(e) => {
                    let err_resp =
                        ControlRpcResponse::err("unknown", "DESERIALIZATION_ERROR", e.to_string());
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
}
