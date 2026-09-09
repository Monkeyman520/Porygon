use domain::{BatchId, OperationId, ProjectId, WorkspaceId};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TraceError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Batch not found: {0}")]
    BatchNotFound(String),
}

/// A unified causal change trace linking the entire lifecycle of mutations across a project, workspace, and batch (AE12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalTraceRecord {
    pub batch_id: BatchId,
    pub project_id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub batch_state: String,
    pub base_commit_hash: Option<String>,
    pub head_revision: u64,
    pub operations: Vec<CausalOperationTrace>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalOperationTrace {
    pub operation_id: OperationId,
    pub state: String,
    pub client_request_id: String,
    pub changes: Vec<CausalChangeRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausalChangeRecord {
    pub change_id: String,
    pub sequence: u64,
    pub change_type: String,
    pub original_path: String,
    pub resolved_path: String,
    pub before_blob: Option<String>,
    pub after_blob: Option<String>,
    pub format_decision_source: Option<String>,
    pub attempt_id: Option<String>,
}

/// Unified causal query projector querying across SQLite tables without client-side manual joins.
pub struct CausalTraceProjector;

impl CausalTraceProjector {
    /// Queries the full causal lifecycle trace for a specific batch.
    pub fn query_batch_trace(
        conn: &Connection,
        batch_id: BatchId,
    ) -> Result<CausalTraceRecord, TraceError> {
        let mut batch_stmt = conn.prepare(
            "SELECT project_id, workspace_id, state, base_commit_hash, head_revision
             FROM batches WHERE batch_id = ?1",
        )?;

        let (proj_str, ws_str, state, base_commit_hash, head_revision): (
            String,
            String,
            String,
            Option<String>,
            u64,
        ) = batch_stmt.query_row(params![batch_id.to_string()], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, i64>(4)? as u64,
            ))
        })?;

        let project_id = ProjectId::from_uuid(uuid::Uuid::parse_str(&proj_str).unwrap());
        let workspace_id = WorkspaceId::from_uuid(uuid::Uuid::parse_str(&ws_str).unwrap());

        // Query operations belonging to this batch
        let mut op_stmt = conn.prepare(
            "SELECT operation_id, state, client_request_id FROM operations
             WHERE batch_id = ?1 ORDER BY created_at ASC",
        )?;

        let op_rows = op_stmt.query_map(params![batch_id.to_string()], |r| {
            let op_str: String = r.get(0)?;
            let op_id = OperationId::from_uuid(uuid::Uuid::parse_str(&op_str).unwrap());
            Ok((op_id, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?;

        let mut operations = Vec::new();
        for op_row in op_rows {
            let (op_id, op_state, client_req_id) = op_row?;

            // Query ChangeBlobs for this operation
            let mut cb_stmt = conn.prepare(
                "SELECT change_id, sequence, change_type, original_path, resolved_path, before_blob, after_blob, format_decision_source, attempt_id
                 FROM change_blobs WHERE operation_id = ?1 ORDER BY sequence ASC",
            )?;

            let cb_rows = cb_stmt.query_map(params![op_id.to_string()], |r| {
                Ok(CausalChangeRecord {
                    change_id: r.get(0)?,
                    sequence: r.get::<_, i64>(1)? as u64,
                    change_type: r.get(2)?,
                    original_path: r.get(3)?,
                    resolved_path: r.get(4)?,
                    before_blob: r.get(5)?,
                    after_blob: r.get(6)?,
                    format_decision_source: r.get(7)?,
                    attempt_id: r.get(8)?,
                })
            })?;

            let mut changes = Vec::new();
            for cb in cb_rows {
                changes.push(cb?);
            }

            operations.push(CausalOperationTrace {
                operation_id: op_id,
                state: op_state,
                client_request_id: client_req_id,
                changes,
            });
        }

        Ok(CausalTraceRecord {
            batch_id,
            project_id,
            workspace_id,
            batch_state: state,
            base_commit_hash,
            head_revision,
            operations,
        })
    }
}
