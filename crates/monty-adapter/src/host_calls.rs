use crate::replay::{HostCallJournal, ReplayError};
use domain::OperationId;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;
use workspace_engine::{
    BatchHeadCommitter, BatchVfs, ReadFileRequest, VersionToken, VfsError, WriteAction,
    WriteFileItem,
};

#[derive(Debug, Error)]
pub enum HostCallError {
    #[error("Replay error: {0}")]
    Replay(#[from] ReplayError),
    #[error("VFS error: {0}")]
    Vfs(#[from] VfsError),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Unauthorized host call or capability violation: {0}")]
    Unauthorized(String),
}

/// Incoming host call requests from the sandboxed Monty worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum MontyHostRequest {
    ReadFile {
        path: PathBuf,
        byte_range: Option<(u64, u64)>,
        line_range: Option<(usize, usize)>,
    },
    WriteFile {
        path: PathBuf,
        expected_token: String,
        content: Vec<u8>,
    },
    Log {
        message: String,
    },
}

/// Outgoing responses from host functions back to the worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "result")]
pub enum MontyHostResponse {
    Ok(serde_json::Value),
    Error(String),
}

/// Computes the SHA256 digest of an incoming host request payload.
pub fn compute_call_digest(request: &MontyHostRequest) -> String {
    let serialized = serde_json::to_string(request).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(serialized.as_bytes());
    hex::encode(hasher.finalize())
}

/// Dispatches batch VFS reads and mutations through capability-checked host functions with replay.
pub struct MontyHostDispatcher {
    committer: Arc<BatchHeadCommitter>,
}

impl MontyHostDispatcher {
    pub fn new(committer: Arc<BatchHeadCommitter>) -> Self {
        Self { committer }
    }

    /// Dispatches a single host call with durable result memoization and replay:
    /// 1. Checks if result was already memoized at `suspension_sequence` in SQLite.
    /// 2. If present, returns memoized result immediately WITHOUT re-executing mutation.
    /// 3. If absent, executes the operation against `BatchVfs`, records result in SQLite, and returns.
    pub fn dispatch(
        &self,
        db_conn: &Connection,
        vfs: &mut BatchVfs,
        operation_id: &OperationId,
        code_digest: &str,
        suspension_sequence: u64,
        request: MontyHostRequest,
    ) -> Result<MontyHostResponse, HostCallError> {
        let call_digest = compute_call_digest(&request);

        // 1. Check for prior memoized result
        if let Some(memoized_json) = HostCallJournal::check_or_replay(
            db_conn,
            operation_id,
            code_digest,
            suspension_sequence,
            &call_digest,
        )? {
            let resp: MontyHostResponse = serde_json::from_str(&memoized_json)?;
            return Ok(resp);
        }

        // 2. Execute new host call
        let response = match &request {
            MontyHostRequest::ReadFile {
                path,
                byte_range,
                line_range,
            } => {
                let mut req = ReadFileRequest::new(path);
                if let Some((s, e)) = *byte_range {
                    req = req.with_byte_range(s, e);
                }
                if let Some((s, e)) = *line_range {
                    req = req.with_line_range(s, e);
                }

                match self.committer.read_file(vfs, req) {
                    Ok(resp) => {
                        let val = serde_json::json!({
                            "path": resp.path.to_string_lossy(),
                            "version_token": resp.version_token.as_str(),
                            "content": hex::encode(&resp.content),
                            "size_bytes": resp.size_bytes,
                            "is_binary": resp.is_binary,
                        });
                        MontyHostResponse::Ok(val)
                    }
                    Err(e) => MontyHostResponse::Error(e.to_string()),
                }
            }

            MontyHostRequest::WriteFile {
                path,
                expected_token,
                content,
            } => {
                let token = VersionToken(expected_token.clone());
                let item = WriteFileItem::new(
                    path.clone(),
                    token,
                    WriteAction::Replace {
                        content: content.clone(),
                    },
                );

                let attempt_id = Some(domain::AttemptId::new_v7());
                match self.committer.commit_batch_writes(
                    vfs,
                    *operation_id,
                    attempt_id,
                    &[item],
                ) {
                    Ok(committed_ids) => {
                        let val = serde_json::json!({
                            "committed_change_ids": committed_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
                            "new_head_sequence": vfs.current_head_sequence(),
                        });
                        MontyHostResponse::Ok(val)
                    }
                    Err(e) => MontyHostResponse::Error(e.to_string()),
                }
            }

            MontyHostRequest::Log { message } => {
                MontyHostResponse::Ok(serde_json::json!({ "logged": message }))
            }
        };

        // 3. Durably record request and result in SQLite before returning
        let req_json = serde_json::to_string(&request)?;
        let resp_json = serde_json::to_string(&response)?;

        HostCallJournal::record_result(
            db_conn,
            operation_id,
            code_digest,
            suspension_sequence,
            &call_digest,
            &req_json,
            &resp_json,
        )?;

        Ok(response)
    }
}
