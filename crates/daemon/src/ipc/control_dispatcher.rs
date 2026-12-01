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

                let supplied_digest = req
                    .payload
                    .get("canonical_artifact_digest")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let supplied_approval_id = req
                    .payload
                    .get("approval_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("appr-{}", uuid::Uuid::now_v7()));
                let user_presence_method = req
                    .payload
                    .get("user_presence_method")
                    .and_then(|v| v.as_str())
                    .unwrap_or("control_ipc")
                    .to_string();
                let acknowledged_truncation = req
                    .payload
                    .get("explicit_truncation_acknowledged")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                // Compute authoritative digest when blob_store is configured and batch exists.
                let batch_opt = match self.coordinator.query_batch(batch_id) {
                    Ok(b) => b,
                    Err(e) => {
                        return ControlRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string());
                    }
                };

                let mut effective_digest = supplied_digest.clone();
                if let (Some(batch), Some(blob_store)) = (&batch_opt, self.coordinator.blob_store())
                {
                    let key = match self
                        .coordinator
                        .key_provider()
                        .get_project_key(&batch.project_id)
                    {
                        Ok(k) => k,
                        Err(e) => {
                            return ControlRpcResponse::err(req_id, "KEY_ERROR", e.to_string());
                        }
                    };
                    match crate::executor::build_review_artifact_and_baseline(
                        self.coordinator.state_reader(),
                        blob_store,
                        &key,
                        batch_id,
                    ) {
                        Ok((artifact, _)) => {
                            let computed = artifact.compute_artifact_digest();
                            if !supplied_digest.is_empty()
                                && supplied_digest != "auto"
                                && supplied_digest != computed
                            {
                                return ControlRpcResponse::err(
                                    req_id,
                                    "DIGEST_MISMATCH",
                                    format!(
                                        "Approval digest mismatch: supplied '{supplied_digest}', expected '{computed}'"
                                    ),
                                );
                            }
                            effective_digest = computed;
                        }
                        Err(e) => {
                            return ControlRpcResponse::err(req_id, "REVIEW_ARTIFACT_ERROR", e);
                        }
                    }
                }

                // Persist durable HumanApprovalRecord if batch exists in state-store.
                if let Some(ref batch) = batch_opt {
                    let now = time::OffsetDateTime::now_utc();
                    let expires = now + time::Duration::seconds(3600);
                    let approval_row = state_store::ApprovalRecord {
                        approval_id: supplied_approval_id.clone(),
                        project_id: batch.project_id,
                        workspace_id: batch.workspace_id,
                        batch_id,
                        manifest_digest: effective_digest.clone(),
                        review_artifact_digest: effective_digest.clone(),
                        approved_by: req.token.principal.clone(),
                        user_presence_method,
                        acknowledged_truncation,
                        expires_at: expires
                            .format(&time::format_description::well_known::Rfc3339)
                            .unwrap_or_default(),
                        revoked_at: None,
                        created_at: now
                            .format(&time::format_description::well_known::Rfc3339)
                            .unwrap_or_default(),
                    };
                    if let Err(e) = self
                        .coordinator
                        .state_writer()
                        .record_approval(approval_row)
                    {
                        return ControlRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string());
                    }
                    let _ = self.coordinator.state_writer().append_audit_event(
                        None,
                        Some(batch_id),
                        "BATCH_APPROVED",
                        serde_json::json!({
                            "approval_id": supplied_approval_id,
                            "batch_id": batch_id.to_string(),
                            "approved_by": req.token.principal,
                            "review_artifact_digest": effective_digest,
                        })
                        .to_string(),
                    );
                }

                let admission_req = AdmissionRequest::new(
                    domain::OperationId::new_v7(),
                    req.project_id,
                    req.client_request_id,
                    &req.token.principal,
                    "CONTROL",
                    &effective_digest,
                )
                .with_batch(batch_id)
                .with_method("approve_batch")
                .with_payload_json(req.payload.to_string());

                match self.coordinator.handle_admit_operation(
                    EndpointRole::Control,
                    &req.token,
                    &self.peer,
                    &self.endpoint_path,
                    "approve_batch",
                    admission_req,
                ) {
                    Ok((op_id, state)) => {
                        // Synchronous control action completes immediately; release permit.
                        self.coordinator.release_operation_permit(&op_id);
                        ControlRpcResponse::ok(
                            req_id,
                            op_id,
                            state,
                            Some(serde_json::json!({
                                "approval_id": supplied_approval_id,
                                "batch_id": batch_id.to_string(),
                                "canonical_artifact_digest": effective_digest,
                                "manifest_digest": effective_digest,
                            })),
                        )
                    }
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
            "publish_batch" => {
                let Some(batch_id) = req.batch_id else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "batch_id is required",
                    );
                };
                let Some(blob_store) = self.coordinator.blob_store() else {
                    return ControlRpcResponse::err(
                        req_id,
                        "UNAVAILABLE",
                        "BlobStore is not configured on this coordinator",
                    );
                };
                match crate::executor::execute_publish_batch(
                    self.coordinator.state_writer(),
                    blob_store,
                    self.coordinator.key_provider().as_ref(),
                    self.coordinator.backup_scratch_dir(),
                    batch_id,
                    None,
                ) {
                    Ok(files_published) => ControlRpcResponse {
                        id: req_id,
                        success: true,
                        operation_id: None,
                        state: Some(domain::OperationState::Succeeded),
                        result: Some(serde_json::json!({
                            "batch_id": batch_id.to_string(),
                            "state": domain::BatchState::Published.as_db_str(),
                            "files_published": files_published,
                        })),
                        error: None,
                    },
                    Err(e) => ControlRpcResponse::err(req_id, "PUBLISH_FAILED", e),
                }
            }
            "reveal_secret" => {
                let user_presence = req
                    .payload
                    .get("user_presence_confirmed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !user_presence {
                    return ControlRpcResponse::err(
                        req_id,
                        "USER_PRESENCE_REQUIRED",
                        "Fresh user presence confirmation is required for reveal_secret",
                    );
                }
                let Some(blob_store) = self.coordinator.blob_store() else {
                    return ControlRpcResponse::err(
                        req_id,
                        "UNAVAILABLE",
                        "BlobStore is not configured on this coordinator",
                    );
                };

                // Resolve blob_digest either directly or from (batch_id, path)
                let resolved_digest =
                    if let Some(d) = req.payload.get("blob_digest").and_then(|v| v.as_str()) {
                        d.to_string()
                    } else if let (Some(bid), Some(path_str)) = (
                        req.batch_id,
                        req.payload.get("path").and_then(|v| v.as_str()),
                    ) {
                        match workspace_engine::BatchVfs::load_from_reader(
                            self.coordinator.state_reader(),
                            bid,
                        ) {
                            Ok(vfs) => {
                                if vfs.project_id() != req.project_id {
                                    return ControlRpcResponse::err(
                                        req_id,
                                        "PROJECT_MISMATCH",
                                        "Specified project_id does not own batch",
                                    );
                                }
                                let norm = match workspace_engine::normalize_relative_path(
                                    std::path::Path::new(path_str),
                                ) {
                                    Ok(p) => p,
                                    Err(e) => {
                                        return ControlRpcResponse::err(
                                            req_id,
                                            "INVALID_ARGUMENT",
                                            e.to_string(),
                                        );
                                    }
                                };
                                match vfs.get_file(&norm) {
                                    Some(entry) => entry.blob_digest().as_str().to_string(),
                                    None => {
                                        return ControlRpcResponse::err(
                                            req_id,
                                            "NOT_FOUND",
                                            format!("Path '{path_str}' not found in batch '{bid}'"),
                                        );
                                    }
                                }
                            }
                            Err(e) => {
                                return ControlRpcResponse::err(req_id, "NOT_FOUND", e.to_string());
                            }
                        }
                    } else {
                        return ControlRpcResponse::err(
                            req_id,
                            "INVALID_ARGUMENT",
                            "Either blob_digest or (batch_id + path) is required",
                        );
                    };

                let key = match self
                    .coordinator
                    .key_provider()
                    .get_project_key(&req.project_id)
                {
                    Ok(k) => k,
                    Err(e) => {
                        return ControlRpcResponse::err(req_id, "KEY_ERROR", e.to_string());
                    }
                };
                let plaintext = match blob_store.get_blob(
                    req.project_id,
                    &key,
                    &domain::BlobDigest::new(&resolved_digest),
                ) {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        return ControlRpcResponse::err(req_id, "BLOB_ERROR", e.to_string());
                    }
                };

                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                h.update(&plaintext);
                let secret_sha256 = hex::encode(h.finalize());
                let destination_sink = req
                    .payload
                    .get("destination_sink")
                    .and_then(|v| v.as_str())
                    .unwrap_or("cli_control_reveal");

                // Audit record MUST NEVER store plaintext secret bytes (Spec §22).
                let audit_event_id = match self.coordinator.state_writer().append_audit_event(
                    None,
                    req.batch_id,
                    "SECRET_REVEALED",
                    serde_json::json!({
                        "operator_principal": req.token.principal,
                        "project_id": req.project_id.to_string(),
                        "blob_digest": resolved_digest,
                        "secret_sha256": secret_sha256,
                        "destination_sink": destination_sink,
                    })
                    .to_string(),
                ) {
                    Ok(id) => id.to_string(),
                    Err(e) => {
                        return ControlRpcResponse::err(req_id, "AUDIT_ERROR", e.to_string());
                    }
                };

                ControlRpcResponse {
                    id: req_id,
                    success: true,
                    operation_id: None,
                    state: Some(domain::OperationState::Succeeded),
                    result: Some(serde_json::json!({
                        "blob_digest": resolved_digest,
                        "secret_sha256": secret_sha256,
                        "audit_event_id": audit_event_id,
                        "plaintext_hex": hex::encode(&plaintext),
                    })),
                    error: None,
                }
            }
            "backup_create" => {
                let Some(target_dir) = req.payload.get("target_dir").and_then(|v| v.as_str())
                else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "target_dir is required",
                    );
                };
                let Some(passphrase) = req.payload.get("passphrase").and_then(|v| v.as_str())
                else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "passphrase is required",
                    );
                };
                let db_path = self.coordinator.state_reader().db_path().to_path_buf();
                let blob_dir = self.coordinator.blob_dir().to_path_buf();
                let signing_key = self.coordinator.backup_signing_key();
                let master_bundle = self.coordinator.audit_hmac_key();
                match crate::backup::BackupExporter::export_backup(
                    &self.coordinator,
                    &db_path,
                    &blob_dir,
                    std::path::Path::new(target_dir),
                    master_bundle,
                    passphrase,
                    &signing_key,
                ) {
                    Ok(manifest) => {
                        let _ = self.coordinator.state_writer().append_audit_event(
                            None,
                            None,
                            "BACKUP_CREATED",
                            serde_json::json!({
                                "backup_id": manifest.backup_id,
                                "database_epoch": manifest.database_epoch,
                                "file_count": manifest.files.len(),
                            })
                            .to_string(),
                        );
                        let _ = self.coordinator.flush_audit_anchor_and_checkpoint();
                        ControlRpcResponse {
                            id: req_id,
                            success: true,
                            operation_id: None,
                            state: Some(domain::OperationState::Succeeded),
                            result: serde_json::to_value(&manifest).ok(),
                            error: None,
                        }
                    }
                    Err(e) => ControlRpcResponse::err(req_id, "BACKUP_FAILED", e.to_string()),
                }
            }
            "backup_verify" => {
                let Some(backup_dir) = req.payload.get("backup_dir").and_then(|v| v.as_str())
                else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "backup_dir is required",
                    );
                };
                let Some(quarantine_dir) =
                    req.payload.get("quarantine_dir").and_then(|v| v.as_str())
                else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "quarantine_dir is required",
                    );
                };
                let Some(passphrase) = req.payload.get("passphrase").and_then(|v| v.as_str())
                else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "passphrase is required",
                    );
                };
                let signing_key = self.coordinator.backup_signing_key();
                let audit_key = self.coordinator.audit_hmac_key();
                match crate::backup::BackupRestorer::restore_into_quarantine(
                    std::path::Path::new(backup_dir),
                    std::path::Path::new(quarantine_dir),
                    passphrase,
                    &signing_key,
                    audit_key,
                ) {
                    Ok((manifest, _)) => ControlRpcResponse {
                        id: req_id,
                        success: true,
                        operation_id: None,
                        state: Some(domain::OperationState::Succeeded),
                        result: serde_json::to_value(&manifest).ok(),
                        error: None,
                    },
                    Err(e) => {
                        ControlRpcResponse::err(req_id, "BACKUP_VERIFY_FAILED", e.to_string())
                    }
                }
            }
            "run_gc" => match self.coordinator.run_safe_gc() {
                Ok(summary) => ControlRpcResponse {
                    id: req_id,
                    success: true,
                    operation_id: None,
                    state: Some(domain::OperationState::Succeeded),
                    result: serde_json::to_value(&summary).ok(),
                    error: None,
                },
                Err(e) => ControlRpcResponse::err(req_id, "GC_FAILED", e),
            },
            "get_review_artifact" => {
                let Some(batch_id) = req.batch_id else {
                    return ControlRpcResponse::err(
                        req_id,
                        "INVALID_ARGUMENT",
                        "batch_id is required",
                    );
                };
                let Some(blob_store) = self.coordinator.blob_store() else {
                    return ControlRpcResponse::err(
                        req_id,
                        "UNAVAILABLE",
                        "BlobStore is not configured on this coordinator",
                    );
                };
                let batch = match self.coordinator.query_batch(batch_id) {
                    Ok(Some(b)) => b,
                    Ok(None) => {
                        return ControlRpcResponse::err(req_id, "NOT_FOUND", "Batch not found");
                    }
                    Err(e) => {
                        return ControlRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string());
                    }
                };
                let key = match self
                    .coordinator
                    .key_provider()
                    .get_project_key(&batch.project_id)
                {
                    Ok(k) => k,
                    Err(e) => {
                        return ControlRpcResponse::err(req_id, "KEY_ERROR", e.to_string());
                    }
                };
                match crate::executor::build_review_artifact_and_baseline(
                    self.coordinator.state_reader(),
                    blob_store,
                    &key,
                    batch_id,
                ) {
                    Ok((artifact, _)) => {
                        let digest = artifact.compute_artifact_digest();
                        ControlRpcResponse {
                            id: req_id,
                            success: true,
                            operation_id: None,
                            state: None,
                            result: Some(serde_json::json!({
                                "artifact": artifact,
                                "canonical_artifact_digest": digest,
                                "manifest_digest": digest,
                            })),
                            error: None,
                        }
                    }
                    Err(e) => ControlRpcResponse::err(req_id, "REVIEW_ARTIFACT_ERROR", e),
                }
            }
            "list_batches" => {
                let filter_proj = req
                    .payload
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .and_then(|s| uuid::Uuid::parse_str(s).ok())
                    .map(domain::ProjectId::from_uuid);
                match self.coordinator.state_reader().list_batches(filter_proj) {
                    Ok(batches) => ControlRpcResponse {
                        id: req_id,
                        success: true,
                        operation_id: None,
                        state: None,
                        result: serde_json::to_value(&batches).ok(),
                        error: None,
                    },
                    Err(e) => ControlRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string()),
                }
            }
            "storage_status" => match self.coordinator.state_reader().get_storage_summary() {
                Ok(summary) => {
                    let hard_limit = self.coordinator.quota_limit_bytes();
                    let soft_limit = (hard_limit as f64 * 0.80) as u64;
                    ControlRpcResponse {
                        id: req_id,
                        success: true,
                        operation_id: None,
                        state: None,
                        result: Some(serde_json::json!({
                            "used_bytes": summary.total_bytes,
                            "blob_count": summary.blob_count,
                            "soft_limit_bytes": soft_limit,
                            "hard_limit_bytes": hard_limit,
                        })),
                        error: None,
                    }
                }
                Err(e) => ControlRpcResponse::err(req_id, "STATE_STORE_ERROR", e.to_string()),
            },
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
