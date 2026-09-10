use crate::coordinator::DaemonCoordinator;
use crate::ipc::agent_protocol::{AgentRpcRequest, AgentRpcResponse};
use crate::ipc::auth::EndpointRole;
use crate::ipc::framing::{DEFAULT_MAX_FRAME_BYTES, read_frame, write_frame};
use state_store::AdmissionRequest;
use std::io::{Read, Write};
use std::sync::Arc;

/// Dispatches requests received on the Agent IPC endpoint.
pub struct AgentRpcDispatcher {
    coordinator: Arc<DaemonCoordinator>,
}

impl AgentRpcDispatcher {
    pub fn new(coordinator: Arc<DaemonCoordinator>) -> Self {
        Self { coordinator }
    }

    /// Handles a single incoming Agent RPC request, executing admission or query and returning a response.
    pub fn handle_request(&self, req: AgentRpcRequest) -> AgentRpcResponse {
        let req_id = req.id.clone();

        // Strict Agent endpoint allowlist according to Spec §20, §21.1 and T0016 acceptance.
        // Shell, exec, and human-only control methods are strictly forbidden.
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

        // Enforce physical endpoint role and token audience/expiry verification (Spec §4, §20)
        if let Err(e) = crate::ipc::auth::verify_session_role(EndpointRole::Agent, &req.token) {
            return AgentRpcResponse::err(req_id, "AUTH_FAILED", e.to_string(), false);
        }

        // 1. Status / Query method: "get_operation_status"
        if req.method == "get_operation_status" {
            let op_res = self.coordinator.query_operation_by_client_request(
                &req.token.principal,
                req.token.role.as_str(),
                req.project_id,
                &req.client_request_id,
            );
            return match op_res {
                Ok(Some(record)) => {
                    let res_val = record
                        .result_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
                    AgentRpcResponse::ok(req_id, record.operation_id, record.state, res_val)
                }
                Ok(None) => {
                    AgentRpcResponse::err(req_id, "NOT_FOUND", "Operation not found", false)
                }
                Err(e) => AgentRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string(), false),
            };
        }

        // 2. Status / Query method: "get_batch_status"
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

        // 3. Operational tool mutations (read_file, write_file, git_inspect, git_mutate, monty_transform, batch_create, batch_seal, etc.)
        let admission_req = AdmissionRequest::new(
            domain::OperationId::new_v7(),
            req.project_id,
            req.client_request_id.clone(),
            &req.token.principal,
            req.token.role.as_str(),
            &req.request_digest,
        );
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
            &req.method,
            admission_req,
        ) {
            Ok((op_id, state)) => {
                // If the operation already completed in a prior attempt, fetch its result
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
                _ => AgentRpcResponse::err(req_id, "ADMISSION_FAILED", e.to_string(), false),
            },
        }
    }

    /// Serves a framed connection stream loop until EOF or error.
    pub fn serve_connection<S: Read + Write>(&self, mut stream: S) {
        loop {
            let frame = match read_frame(&mut stream, DEFAULT_MAX_FRAME_BYTES) {
                Ok(bytes) => bytes,
                Err(_) => break, // EOF or disconnected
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
}
