use content_store::BlobStore;
use domain::{AttemptId, BatchId, BatchState, ChangeType, ClaimGeneration, KeyProvider, ProjectId};
use git_engine::ConstrainedGitRunner;
use project_registry::BaselineCaptureEngine;
use publisher::{
    CanonicalReviewArtifact, CanonicalReviewItem, HumanApprovalRecord, PublishEngine,
    escape_presentation_path,
};
use scheduler::{ExecutionOutcome, OperationExecutor};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use state_store::{OperationRecord, StateStoreReader, StateStoreWriter, WorkspaceRecord};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use workspace_engine::{
    BatchHeadCommitter, BatchVfs, ReadFileRequest, VersionToken, WriteAction, WriteFileItem,
};

/// Executes durable queued operations against Porygon's core engines under `claim_generation` fencing.
pub struct DaemonToolExecutor {
    state_writer: Arc<StateStoreWriter>,
    blob_store: Arc<BlobStore>,
    key_provider: Arc<dyn KeyProvider>,
    backup_scratch_dir: PathBuf,
}

impl DaemonToolExecutor {
    pub fn new(
        state_writer: Arc<StateStoreWriter>,
        blob_store: Arc<BlobStore>,
        key_provider: Arc<dyn KeyProvider>,
        backup_scratch_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            state_writer,
            blob_store,
            key_provider,
            backup_scratch_dir: backup_scratch_dir.into(),
        }
    }

    fn resolve_workspace(&self, op: &OperationRecord) -> Result<WorkspaceRecord, String> {
        let reader = self.state_writer.reader();
        if let Some(ws_id) = op.workspace_id {
            reader
                .get_workspace(ws_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("Workspace '{ws_id}' not found"))
        } else {
            reader
                .get_workspace_for_project(op.project_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("No workspace registered for project '{}'", op.project_id))
        }
    }

    fn resolve_batch_id(op: &OperationRecord, payload: &Value) -> Result<BatchId, String> {
        if let Some(b) = op.batch_id {
            return Ok(b);
        }
        if let Some(s) = payload.get("batch_id").and_then(|v| v.as_str()) {
            let u = uuid::Uuid::parse_str(s)
                .map_err(|e| format!("Invalid batch_id UUID '{s}': {e}"))?;
            return Ok(BatchId::from_uuid(u));
        }
        Err("batch_id is required for this operation".to_string())
    }

    fn project_key(&self, project_id: &ProjectId) -> Result<Vec<u8>, String> {
        self.key_provider
            .get_project_key(project_id)
            .map_err(|e| format!("Failed to derive project key: {e}"))
    }

    fn handle_batch_create(&self, op: &OperationRecord) -> Result<ExecutionOutcome, String> {
        let ws = self.resolve_workspace(op)?;
        let key = self.project_key(&op.project_id)?;
        let engine = BaselineCaptureEngine::new(self.blob_store.clone(), self.state_writer.clone());
        let (batch_id, snapshot) = engine
            .capture_baseline(
                op.project_id,
                ws.workspace_id,
                Path::new(&ws.canonical_root),
                &key,
            )
            .map_err(|e| format!("Baseline capture failed: {e}"))?;

        let _ = self.state_writer.append_audit_event(
            Some(op.operation_id),
            Some(batch_id),
            "BATCH_CREATED",
            json!({
                "project_id": op.project_id.to_string(),
                "workspace_id": ws.workspace_id.to_string(),
                "base_commit_hash": snapshot.base_commit_hash,
                "initial_state": snapshot.state.as_db_str(),
            })
            .to_string(),
        );

        Ok(ExecutionOutcome {
            result_json: Some(
                json!({
                    "batch_id": batch_id.to_string(),
                    "workspace_id": ws.workspace_id.to_string(),
                    "base_commit_hash": snapshot.base_commit_hash,
                    "state": snapshot.state.as_db_str(),
                    "baseline_file_count": snapshot.entries.len(),
                })
                .to_string(),
            ),
            stdout: None,
            stderr: None,
        })
    }

    fn handle_read_file(
        &self,
        op: &OperationRecord,
        payload: &Value,
    ) -> Result<ExecutionOutcome, String> {
        let batch_id = Self::resolve_batch_id(op, payload)?;
        let path_str = payload
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "read_file requires 'path'".to_string())?;

        let mut req = ReadFileRequest::new(path_str);
        if let Some(arr) = payload.get("byte_range").and_then(|v| v.as_array()) {
            if arr.len() == 2 {
                if let (Some(s), Some(e)) = (arr[0].as_u64(), arr[1].as_u64()) {
                    req = req.with_byte_range(s, e);
                }
            }
        }
        if let Some(arr) = payload.get("line_range").and_then(|v| v.as_array()) {
            if arr.len() == 2 {
                if let (Some(s), Some(e)) = (arr[0].as_u64(), arr[1].as_u64()) {
                    req = req.with_line_range(s as usize, e as usize);
                }
            }
        }
        if let Some(max_b) = payload.get("max_bytes").and_then(|v| v.as_u64()) {
            req = req.with_max_bytes(max_b as usize);
        }

        let reader = self.state_writer.reader();
        let vfs = BatchVfs::load_from_reader(&reader, batch_id)
            .map_err(|e| format!("Failed to load batch VFS: {e}"))?;
        let key = self.project_key(&vfs.project_id())?;
        let committer =
            BatchHeadCommitter::new(self.blob_store.clone(), self.state_writer.clone(), key);
        let resp = committer
            .read_file(&vfs, req)
            .map_err(|e| format!("read_file failed: {e}"))?;

        let content_str = String::from_utf8_lossy(&resp.content).to_string();
        Ok(ExecutionOutcome {
            result_json: Some(
                json!({
                    "batch_id": batch_id.to_string(),
                    "path": resp.path.to_string_lossy().to_string(),
                    "version_token": resp.version_token.as_str(),
                    "content": content_str,
                    "is_binary": resp.is_binary,
                    "size_bytes": resp.size_bytes,
                    "total_lines": resp.total_lines,
                    "truncated": resp.truncated,
                })
                .to_string(),
            ),
            stdout: None,
            stderr: None,
        })
    }

    fn handle_write_file(
        &self,
        op: &OperationRecord,
        payload: &Value,
        claim_generation: ClaimGeneration,
        attempt_id: AttemptId,
    ) -> Result<ExecutionOutcome, String> {
        let batch_id = Self::resolve_batch_id(op, payload)?;
        let path_str = payload
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "write_file requires 'path'".to_string())?;
        let expected_before = payload
            .get("expected_before_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "write_file requires 'expected_before_token'".to_string())?;
        let content_str = payload
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let explicit_action = payload.get("action").and_then(|v| v.as_str());

        let action = match explicit_action {
            Some("create") => WriteAction::Create {
                content: content_str.as_bytes().to_vec(),
                mode: None,
            },
            Some("replace") => WriteAction::Replace {
                content: content_str.as_bytes().to_vec(),
            },
            Some("delete") => WriteAction::Delete,
            Some("patch") => {
                let search = payload
                    .get("search_content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "write_file(patch) requires 'search_content'".to_string())?;
                WriteAction::Patch {
                    search_content: search.as_bytes().to_vec(),
                    replacement: content_str.as_bytes().to_vec(),
                }
            }
            Some(other) => return Err(format!("Unsupported write_file action '{other}'")),
            None => {
                if expected_before == VersionToken::NONEXISTENT {
                    WriteAction::Create {
                        content: content_str.as_bytes().to_vec(),
                        mode: None,
                    }
                } else {
                    WriteAction::Replace {
                        content: content_str.as_bytes().to_vec(),
                    }
                }
            }
        };

        let reader = self.state_writer.reader();
        let mut vfs = BatchVfs::load_from_reader(&reader, batch_id)
            .map_err(|e| format!("Failed to load batch VFS: {e}"))?;
        let key = self.project_key(&vfs.project_id())?;
        let committer =
            BatchHeadCommitter::new(self.blob_store.clone(), self.state_writer.clone(), key);

        let item = WriteFileItem::new(path_str, VersionToken(expected_before.to_string()), action);
        let change_ids = committer
            .commit_batch_writes_fenced(
                &mut vfs,
                op.operation_id,
                Some(attempt_id),
                &[item],
                Some(claim_generation.as_u64()),
            )
            .map_err(|e| format!("write_file failed: {e}"))?;

        // Reload committed VFS entry to return the persisted after_blob token.
        let refreshed_vfs = BatchVfs::load_from_reader(&reader, batch_id)
            .map_err(|e| format!("Failed to reload batch VFS: {e}"))?;
        let norm_path = workspace_engine::normalize_relative_path(Path::new(path_str))
            .map_err(|e| e.to_string())?;
        let new_token = refreshed_vfs
            .get_file(&norm_path)
            .map(|e| {
                VersionToken::from_digest(e.blob_digest())
                    .as_str()
                    .to_string()
            })
            .unwrap_or_else(|| VersionToken::NONEXISTENT.to_string());

        let change_id_strs: Vec<String> = change_ids.iter().map(|c| c.to_string()).collect();
        let _ = self.state_writer.append_audit_event(
            Some(op.operation_id),
            Some(batch_id),
            "FILE_WRITTEN",
            json!({
                "path": path_str,
                "change_blob_ids": change_id_strs,
                "head_revision": refreshed_vfs.current_head_sequence(),
            })
            .to_string(),
        );

        Ok(ExecutionOutcome {
            result_json: Some(
                json!({
                    "batch_id": batch_id.to_string(),
                    "path": path_str,
                    "change_blob_ids": change_id_strs,
                    "head_revision": refreshed_vfs.current_head_sequence(),
                    "version_token": new_token,
                })
                .to_string(),
            ),
            stdout: None,
            stderr: None,
        })
    }

    fn handle_batch_transition(
        &self,
        op: &OperationRecord,
        payload: &Value,
        target_state: BatchState,
        audit_event_type: &str,
    ) -> Result<ExecutionOutcome, String> {
        let batch_id = Self::resolve_batch_id(op, payload)?;
        let reader = self.state_writer.reader();
        let batch = reader
            .get_batch(batch_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Batch '{batch_id}' not found"))?;

        self.state_writer
            .update_batch_state(batch_id, target_state)
            .map_err(|e| format!("Failed to update batch state: {e}"))?;

        let review_digest = if target_state == BatchState::Sealed {
            let key = self.project_key(&batch.project_id)?;
            let (artifact, _) =
                build_review_artifact_and_baseline(&reader, &self.blob_store, &key, batch_id)?;
            Some(artifact.compute_artifact_digest())
        } else {
            None
        };

        let _ = self.state_writer.append_audit_event(
            Some(op.operation_id),
            Some(batch_id),
            audit_event_type,
            json!({
                "batch_id": batch_id.to_string(),
                "previous_state": batch.state.as_db_str(),
                "state": target_state.as_db_str(),
                "review_artifact_digest": review_digest,
            })
            .to_string(),
        );

        Ok(ExecutionOutcome {
            result_json: Some(
                json!({
                    "batch_id": batch_id.to_string(),
                    "state": target_state.as_db_str(),
                    "head_revision": batch.head_revision,
                    "review_artifact_digest": review_digest,
                })
                .to_string(),
            ),
            stdout: None,
            stderr: None,
        })
    }

    fn handle_git(
        &self,
        op: &OperationRecord,
        payload: &Value,
    ) -> Result<ExecutionOutcome, String> {
        let ws = self.resolve_workspace(op)?;
        let ws_root = Path::new(&ws.canonical_root);
        let action = payload
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("status");

        let runner = ConstrainedGitRunner::default();
        let (stdout_bytes, stderr_bytes, exit_code) = match action {
            "status" => match runner.run_git(ws_root, &["status", "--short", "--branch"]) {
                Ok(out) => (out, Vec::new(), 0),
                Err(git_engine::GitError::CommandFailed { code, stderr }) => {
                    (Vec::new(), stderr.into_bytes(), code.unwrap_or(1))
                }
                Err(e) => return Err(format!("git status failed: {e}")),
            },
            "diff" => match runner.run_git(ws_root, &["diff"]) {
                Ok(out) => (out, Vec::new(), 0),
                Err(git_engine::GitError::CommandFailed { code, stderr }) => {
                    (Vec::new(), stderr.into_bytes(), code.unwrap_or(1))
                }
                Err(e) => return Err(format!("git diff failed: {e}")),
            },
            "head_commit" => match runner.read_head_commit(ws_root) {
                Ok(head) => (head.into_bytes(), Vec::new(), 0),
                Err(e) => return Err(format!("git head_commit failed: {e}")),
            },
            "log" => match runner.run_git(ws_root, &["log", "-n", "10", "--oneline"]) {
                Ok(out) => (out, Vec::new(), 0),
                Err(git_engine::GitError::CommandFailed { code, stderr }) => {
                    (Vec::new(), stderr.into_bytes(), code.unwrap_or(1))
                }
                Err(e) => return Err(format!("git log failed: {e}")),
            },
            other => return Err(format!("Unsupported read-only git action '{other}'")),
        };

        let stdout_str = String::from_utf8_lossy(&stdout_bytes).to_string();
        let stderr_str = String::from_utf8_lossy(&stderr_bytes).to_string();

        Ok(ExecutionOutcome {
            result_json: Some(
                json!({
                    "action": action,
                    "exit_code": exit_code,
                    "stdout": stdout_str,
                    "stderr": stderr_str,
                })
                .to_string(),
            ),
            stdout: if stdout_bytes.is_empty() {
                None
            } else {
                Some(stdout_bytes)
            },
            stderr: if stderr_bytes.is_empty() {
                None
            } else {
                Some(stderr_bytes)
            },
        })
    }

    fn handle_publish_batch(
        &self,
        op: &OperationRecord,
        payload: &Value,
    ) -> Result<ExecutionOutcome, String> {
        let batch_id = Self::resolve_batch_id(op, payload)?;
        let files_published = execute_publish_batch(
            &self.state_writer,
            &self.blob_store,
            self.key_provider.as_ref(),
            &self.backup_scratch_dir,
            batch_id,
            Some(op.operation_id),
        )?;

        Ok(ExecutionOutcome {
            result_json: Some(
                json!({
                    "batch_id": batch_id.to_string(),
                    "state": BatchState::Published.as_db_str(),
                    "files_published": files_published,
                })
                .to_string(),
            ),
            stdout: None,
            stderr: None,
        })
    }
}

impl OperationExecutor for DaemonToolExecutor {
    fn execute(
        &self,
        op: &OperationRecord,
        claim_generation: ClaimGeneration,
        attempt_id: AttemptId,
    ) -> Result<ExecutionOutcome, String> {
        let method = op.method.as_deref().unwrap_or("");
        let payload: Value = op
            .payload_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));

        match method {
            "batch_create" => self.handle_batch_create(op),
            "read_file" => self.handle_read_file(op, &payload),
            "write_file" => self.handle_write_file(op, &payload, claim_generation, attempt_id),
            "batch_prepare" => {
                self.handle_batch_transition(op, &payload, BatchState::Preparing, "BATCH_PREPARED")
            }
            "batch_seal" => {
                self.handle_batch_transition(op, &payload, BatchState::Sealed, "BATCH_SEALED")
            }
            "batch_abort" => self.handle_batch_transition(
                op,
                &payload,
                BatchState::AbortedQuota,
                "BATCH_ABORTED",
            ),
            "git" | "git_inspect" => self.handle_git(op, &payload),
            "publish_batch" => self.handle_publish_batch(op, &payload),
            other => Err(format!("Unsupported worker operation method '{other}'")),
        }
    }
}

/// Builds the deterministic `CanonicalReviewArtifact` and live workspace baseline SHA-256 hashes
/// for a batch from its durable SQLite snapshot + encrypted blobs (+ lazy Git baseline).
pub fn build_review_artifact_and_baseline(
    reader: &StateStoreReader,
    blob_store: &BlobStore,
    project_key: &[u8],
    batch_id: BatchId,
) -> Result<(CanonicalReviewArtifact, Vec<(PathBuf, String)>), String> {
    let snapshot = reader
        .get_batch_vfs_snapshot(batch_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Batch '{batch_id}' not found"))?;
    let ws = reader
        .get_workspace(snapshot.workspace_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Workspace '{}' not found", snapshot.workspace_id))?;

    let baseline_map: BTreeMap<String, String> = snapshot
        .baseline_entries
        .iter()
        .map(|e| (e.relative_path.clone(), e.blob_digest.clone()))
        .collect();

    // Collapse change_blobs sequentially into the final effective change per project_relative_path.
    let mut final_by_path: BTreeMap<String, CanonicalReviewItem> = BTreeMap::new();
    let mut initial_before_by_path: BTreeMap<String, Option<String>> = BTreeMap::new();

    for cb in &snapshot.change_blobs {
        let rel = cb.project_relative_path.clone();
        initial_before_by_path
            .entry(rel.clone())
            .or_insert_with(|| cb.before_blob.clone());

        let ct = match cb.change_type.as_str() {
            "Create" => ChangeType::Create,
            "Replace" => ChangeType::Replace,
            "ApplyPatch" => ChangeType::ApplyPatch,
            "Delete" => ChangeType::Delete,
            "Rename" => ChangeType::Rename,
            "ChangeMode" => ChangeType::ChangeMode,
            "ChangeSymlink" => ChangeType::ChangeSymlink,
            _ => ChangeType::Replace,
        };
        let orig = PathBuf::from(&cb.original_path);
        let resolved = PathBuf::from(&cb.resolved_path);
        let after_meta: Option<domain::FileMetadata> = cb
            .after_metadata_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());
        let before_meta: Option<domain::FileMetadata> = cb
            .before_metadata_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());

        final_by_path.insert(
            rel.clone(),
            CanonicalReviewItem {
                original_path_escaped: escape_presentation_path(&orig),
                original_path: orig,
                resolved_path: resolved,
                change_type: ct,
                before_hash: initial_before_by_path.get(&rel).cloned().flatten(),
                after_hash: cb.after_blob.clone(),
                patch_hash: cb.patch_blob.clone(),
                before_size: before_meta.map(|m| m.size_bytes),
                after_size: after_meta.as_ref().map(|m| m.size_bytes),
                is_binary: false,
                is_symlink: after_meta.as_ref().map(|m| m.is_symlink).unwrap_or(false),
                symlink_target: after_meta.as_ref().and_then(|m| m.symlink_target.clone()),
                mode: after_meta.as_ref().map(|m| m.mode),
                format_decision_source: cb.format_decision_source.clone(),
                is_truncated: false,
            },
        );
    }

    let items: Vec<CanonicalReviewItem> = final_by_path.into_values().collect();
    let artifact = CanonicalReviewArtifact::new(
        snapshot.batch_id.to_string(),
        snapshot.project_id.to_string(),
        snapshot.workspace_id.to_string(),
        snapshot.head_revision,
        items.clone(),
    );

    // Compute expected live workspace pre-publish SHA-256 hashes for conflict detection.
    let mut baseline_hashes = Vec::with_capacity(items.len());
    let ws_root = Path::new(&ws.canonical_root);
    let git_runner = ConstrainedGitRunner::default();

    for item in &items {
        let rel_str = item.original_path.to_string_lossy().replace('\\', "/");
        let expected_sha = if let Some(base_digest) = baseline_map.get(&rel_str) {
            let bytes = blob_store
                .get_blob(
                    snapshot.project_id,
                    project_key,
                    &domain::BlobDigest::new(base_digest),
                )
                .map_err(|e| format!("Failed to read baseline blob for '{rel_str}': {e}"))?;
            sha256_hex(&bytes)
        } else if let Some(ref base_commit) = snapshot.base_commit_hash {
            let spec = format!("{base_commit}:{rel_str}");
            match git_runner.run_git(ws_root, &["cat-file", "-p", &spec]) {
                Ok(bytes) => sha256_hex(&bytes),
                Err(_) => "nonexistent".to_string(),
            }
        } else {
            "nonexistent".to_string()
        };
        baseline_hashes.push((item.original_path.clone(), expected_sha));
    }

    Ok((artifact, baseline_hashes))
}

/// Validates the persisted approval for a sealed batch and publishes it atomically to disk
/// via `PublishEngine::publish_batch_durable`.
pub fn execute_publish_batch(
    state_writer: &Arc<StateStoreWriter>,
    blob_store: &Arc<BlobStore>,
    key_provider: &dyn KeyProvider,
    backup_scratch_dir: &Path,
    batch_id: BatchId,
    operation_id: Option<domain::OperationId>,
) -> Result<usize, String> {
    let reader = state_writer.reader();
    let batch = reader
        .get_batch(batch_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Batch '{batch_id}' not found"))?;
    if !matches!(
        batch.state,
        BatchState::Sealed | BatchState::WaitingApproval
    ) {
        return Err(format!(
            "Batch '{batch_id}' must be SEALED or WAITING_APPROVAL before publishing (current state: {})",
            batch.state.as_db_str()
        ));
    }
    let ws = reader
        .get_workspace(batch.workspace_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Workspace '{}' not found", batch.workspace_id))?;

    let approval_row = reader
        .get_latest_approval_for_batch(batch_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Batch '{batch_id}' has no durable human approval"))?;

    let key = key_provider
        .get_project_key(&batch.project_id)
        .map_err(|e| format!("Failed to derive project key: {e}"))?;

    let (artifact, baseline_hashes) =
        build_review_artifact_and_baseline(&reader, blob_store, &key, batch_id)?;

    let created_at = OffsetDateTime::parse(&approval_row.created_at, &Rfc3339)
        .unwrap_or_else(|_| OffsetDateTime::now_utc());
    let expires_at = OffsetDateTime::parse(&approval_row.expires_at, &Rfc3339)
        .unwrap_or_else(|_| OffsetDateTime::now_utc());
    let human_approval = HumanApprovalRecord {
        approval_id: approval_row.approval_id.clone(),
        batch_id: batch_id.to_string(),
        user_principal: approval_row.approved_by.clone(),
        canonical_artifact_digest: approval_row.review_artifact_digest.clone(),
        manifest_digest: approval_row.manifest_digest.clone(),
        explicit_truncation_acknowledged: approval_row.acknowledged_truncation,
        created_at,
        expires_at,
        revoked_at: approval_row.revoked_at.clone(),
    };

    let engine = PublishEngine::new(
        &ws.canonical_root,
        backup_scratch_dir,
        blob_store.clone(),
        state_writer.clone(),
        key,
    );
    engine
        .publish_batch_durable(&artifact, &human_approval, &baseline_hashes)
        .map_err(|e| format!("Publish failed: {e}"))?;

    let _ = state_writer.append_audit_event(
        operation_id,
        Some(batch_id),
        "BATCH_PUBLISHED",
        json!({
            "batch_id": batch_id.to_string(),
            "approval_id": approval_row.approval_id,
            "files_published": artifact.items.len(),
        })
        .to_string(),
    );

    Ok(artifact.items.len())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}
