use crate::actor::StateStoreError;
use crate::schema::{BatchRecord, OperationRecord};
use domain::{BatchId, ClientRequestId, OperationId, ProjectId, WorkspaceId};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

/// Thread-safe read-only query repository for State Store SQLite database.
///
/// Encapsulates read connections, prepared statement execution, and domain record deserialization
/// without contending with the dedicated single-writer actor.
#[derive(Debug, Clone)]
pub struct StateStoreReader {
    db_path: PathBuf,
}

impl StateStoreReader {
    /// Creates a new StateStoreReader targeting the SQLite database at `path`.
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            db_path: path.as_ref().to_path_buf(),
        }
    }

    /// Database file path.
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Creates a short-lived read connection for watermark and projection queries.
    fn open_connection(&self) -> Result<Connection, StateStoreError> {
        let conn = Connection::open_with_flags(
            &self.db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA query_only = ON;")?;
        Ok(conn)
    }

    /// Executes SQLite PRAGMA integrity_check.
    pub fn check_integrity(&self) -> Result<String, StateStoreError> {
        let conn = self.open_connection()?;
        let mut integrity_stmt = conn.prepare("PRAGMA integrity_check")?;
        let integrity: String = integrity_stmt.query_row([], |r| r.get(0))?;
        Ok(integrity)
    }

    /// Queries operations with expired worker leases in CLAIMED or RUNNING state.
    pub fn get_stale_operations(
        &self,
        before_timestamp: &str,
    ) -> Result<Vec<(OperationId, u64)>, StateStoreError> {
        let conn = self.open_connection()?;
        let mut stale_ops_stmt = conn.prepare(
            "SELECT operation_id, claim_generation FROM operations
             WHERE state IN ('CLAIMED', 'RUNNING') AND worker_lease_until IS NOT NULL AND worker_lease_until < ?1",
        )?;
        let rows = stale_ops_stmt.query_map(rusqlite::params![before_timestamp], |r| {
            let op_str: String = r.get(0)?;
            let claim_gen: u64 = r.get::<_, i64>(1)? as u64;
            Ok((op_str, claim_gen))
        })?;
        let mut result = Vec::new();
        for row in rows {
            let (op_str, claim_gen): (String, u64) = row?;
            let op_uuid = uuid::Uuid::parse_str(&op_str).map_err(|e| {
                StateStoreError::MalformedRecord(format!("Invalid operation_id UUID: {e}"))
            })?;
            result.push((OperationId::from_uuid(op_uuid), claim_gen));
        }
        Ok(result)
    }

    /// Queries latest sequence and hash from audit_events.
    pub fn get_latest_audit_checkpoint(&self) -> Result<(u64, String), StateStoreError> {
        let conn = self.open_connection()?;
        let mut stmt = conn.prepare(
            "SELECT sequence, hash FROM audit_events ORDER BY sequence DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([])?;
        if let Some(r) = rows.next()? {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))
        } else {
            Ok((
                0,
                "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
            ))
        }
    }

    /// Queries active publish barriers requiring recovery.
    pub fn get_pending_publish_barriers(&self) -> Result<Vec<String>, StateStoreError> {
        let conn = self.open_connection()?;
        let mut table_check = conn.prepare(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='publish_barriers'",
        )?;
        let table_exists: i64 = table_check.query_row([], |r| r.get(0))?;

        if table_exists > 0 {
            let mut publish_stmt = conn.prepare(
                "SELECT batch_id FROM publish_barriers WHERE barrier IN ('START_PUBLISH', 'COMMIT_DECIDED')",
            )?;
            let pending: Vec<String> = publish_stmt
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            Ok(pending)
        } else {
            Ok(Vec::new())
        }
    }

    /// Queries causal trace projection for a batch.
    pub fn query_batch_trace(
        &self,
        batch_id: BatchId,
    ) -> Result<crate::projections::causal_trace::CausalTraceRecord, StateStoreError> {
        let conn = self.open_connection()?;
        let trace = crate::projections::causal_trace::CausalTraceProjector::query_batch_trace(
            &conn, batch_id,
        )?;
        Ok(trace)
    }

    /// Loads complete typed VFS snapshot for a batch, encapsulating raw SQL queries for baseline entries and change blobs.
    pub fn get_batch_vfs_snapshot(
        &self,
        batch_id: BatchId,
    ) -> Result<Option<crate::schema::BatchVfsSnapshot>, StateStoreError> {
        let conn = self.open_connection()?;
        let batch = self.get_batch(batch_id)?;
        let batch = match batch {
            Some(b) => b,
            None => return Ok(None),
        };

        let mut base_stmt = conn.prepare(
            "SELECT relative_path, blob_digest, size_bytes, is_untracked, requires_approval
             FROM baseline_entries WHERE batch_id = ?1 ORDER BY relative_path ASC",
        )?;
        let base_rows = base_stmt.query_map(rusqlite::params![batch_id.to_string()], |r| {
            Ok(crate::schema::BaselineEntryRecord {
                relative_path: r.get(0)?,
                blob_digest: r.get(1)?,
                size_bytes: r.get::<_, i64>(2)? as u64,
                is_untracked: r.get::<_, i64>(3)? != 0,
                requires_approval: r.get::<_, i64>(4)? != 0,
            })
        })?;
        let baseline_entries = base_rows.collect::<Result<Vec<_>, _>>()?;

        let mut change_stmt = conn.prepare(
            "SELECT sequence, change_type, original_path, resolved_path, project_relative_path,
                    before_blob, after_blob, patch_blob, before_metadata_json, after_metadata_json,
                    parent_revision, attempt_id, format_decision_source
             FROM change_blobs WHERE batch_id = ?1 ORDER BY sequence ASC",
        )?;
        let change_rows = change_stmt.query_map(rusqlite::params![batch_id.to_string()], |r| {
            Ok(crate::schema::ChangeBlobRecord {
                sequence: r.get::<_, i64>(0)? as u64,
                change_type: r.get(1)?,
                original_path: r.get(2)?,
                resolved_path: r.get(3)?,
                project_relative_path: r.get(4)?,
                before_blob: r.get(5)?,
                after_blob: r.get(6)?,
                patch_blob: r.get(7)?,
                before_metadata_json: r.get(8)?,
                after_metadata_json: r.get(9)?,
                parent_revision: r.get::<_, i64>(10)? as u64,
                attempt_id: r.get(11)?,
                format_decision_source: r.get(12)?,
            })
        })?;
        let change_blobs = change_rows.collect::<Result<Vec<_>, _>>()?;

        Ok(Some(crate::schema::BatchVfsSnapshot {
            batch_id: batch.batch_id,
            project_id: batch.project_id,
            workspace_id: batch.workspace_id,
            base_commit_hash: batch.base_commit_hash,
            head_revision: batch.head_revision,
            baseline_entries,
            change_blobs,
        }))
    }

    /// Queries the current database epoch counter and nonce (Spec §18, §24, R28).
    pub fn get_database_epoch(&self) -> Result<(u64, String), StateStoreError> {
        let conn = self.open_connection()?;
        let mut stmt =
            conn.prepare("SELECT epoch_counter, epoch_nonce FROM database_epoch WHERE id = 1")?;
        let res: (i64, String) = stmt.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((res.0 as u64, res.1))
    }

    /// Queries an operation record by OperationId.
    pub fn get_operation(
        &self,
        operation_id: OperationId,
    ) -> Result<Option<OperationRecord>, StateStoreError> {
        let conn = self.open_connection()?;
        let mut stmt = conn.prepare(
            "SELECT operation_id, project_id, workspace_id, batch_id, client_request_id,
                    principal, capability_audience, request_digest, state, claim_generation,
                    worker_lease_until, result_json, error_json, created_at, updated_at
             FROM operations WHERE operation_id = ?1",
        )?;
        let mut rows = stmt.query(rusqlite::params![operation_id.to_string()])?;
        if let Some(r) = rows.next()? {
            let op_id_str: String = r.get(0)?;
            let proj_id_str: String = r.get(1)?;
            let ws_id_str: Option<String> = r.get(2)?;
            let b_id_str: Option<String> = r.get(3)?;
            let client_req_str: String = r.get(4)?;
            let principal: String = r.get(5)?;
            let capability_audience: String = r.get(6)?;
            let request_digest: String = r.get(7)?;
            let state_str: String = r.get(8)?;
            let claim_generation: u64 = r.get::<_, i64>(9)? as u64;
            let worker_lease_until: Option<String> = r.get(10)?;
            let result_json: Option<String> = r.get(11)?;
            let error_json: Option<String> = r.get(12)?;
            let created_at: String = r.get(13)?;
            let updated_at: String = r.get(14)?;

            let op_state = domain::OperationState::from_db_str(&state_str)
                .map_err(|e| StateStoreError::MalformedRecord(e.to_string()))?;

            let operation_id = uuid::Uuid::parse_str(&op_id_str)
                .map(OperationId::from_uuid)
                .map_err(|e| {
                    StateStoreError::MalformedRecord(format!("Invalid operation_id UUID: {e}"))
                })?;
            let project_id = uuid::Uuid::parse_str(&proj_id_str)
                .map(ProjectId::from_uuid)
                .map_err(|e| {
                    StateStoreError::MalformedRecord(format!("Invalid project_id UUID: {e}"))
                })?;
            let workspace_id = match ws_id_str {
                Some(s) => Some(
                    uuid::Uuid::parse_str(&s)
                        .map(WorkspaceId::from_uuid)
                        .map_err(|e| {
                            StateStoreError::MalformedRecord(format!(
                                "Invalid workspace_id UUID: {e}"
                            ))
                        })?,
                ),
                None => None,
            };
            let batch_id = match b_id_str {
                Some(s) => Some(uuid::Uuid::parse_str(&s).map(BatchId::from_uuid).map_err(
                    |e| StateStoreError::MalformedRecord(format!("Invalid batch_id UUID: {e}")),
                )?),
                None => None,
            };

            Ok(Some(OperationRecord {
                operation_id,
                project_id,
                workspace_id,
                batch_id,
                client_request_id: ClientRequestId::new(client_req_str),
                principal,
                capability_audience,
                request_digest,
                state: op_state,
                claim_generation,
                worker_lease_until,
                result_json,
                error_json,
                created_at,
                updated_at,
            }))
        } else {
            Ok(None)
        }
    }

    /// Queries an operation record by exact (principal, capability_audience, project_id, client_request_id) matching the UNIQUE constraint.
    pub fn get_operation_by_client_request(
        &self,
        principal: &str,
        capability_audience: &str,
        project_id: ProjectId,
        client_request_id: &ClientRequestId,
    ) -> Result<Option<OperationRecord>, StateStoreError> {
        let conn = self.open_connection()?;
        let mut stmt = conn.prepare(
            "SELECT operation_id FROM operations
             WHERE principal = ?1 AND capability_audience = ?2 AND project_id = ?3 AND client_request_id = ?4",
        )?;
        let mut rows = stmt.query(rusqlite::params![
            principal,
            capability_audience,
            project_id.to_string(),
            client_request_id.as_str()
        ])?;
        if let Some(r) = rows.next()? {
            let op_id_str: String = r.get(0)?;
            let op_id = uuid::Uuid::parse_str(&op_id_str)
                .map(OperationId::from_uuid)
                .map_err(|e| {
                    StateStoreError::MalformedRecord(format!("Invalid operation_id UUID: {e}"))
                })?;
            self.get_operation(op_id)
        } else {
            Ok(None)
        }
    }

    /// Queries a batch record by BatchId.
    pub fn get_batch(
        &self,
        batch_id: BatchId,
    ) -> Result<Option<BatchRecord>, StateStoreError> {
        let conn = self.open_connection()?;
        let mut stmt = conn.prepare(
            "SELECT batch_id, workspace_id, project_id, state, base_commit_hash, head_revision, created_at, updated_at
             FROM batches WHERE batch_id = ?1",
        )?;
        let mut rows = stmt.query(rusqlite::params![batch_id.to_string()])?;
        if let Some(r) = rows.next()? {
            let b_id_str: String = r.get(0)?;
            let ws_id_str: String = r.get(1)?;
            let proj_id_str: String = r.get(2)?;
            let state_str: String = r.get(3)?;
            let base_commit_hash: Option<String> = r.get(4)?;
            let head_revision: u64 = r.get::<_, i64>(5)? as u64;
            let created_at: String = r.get(6)?;
            let updated_at: String = r.get(7)?;

            let batch_state = domain::BatchState::from_db_str(&state_str)
                .map_err(|e| StateStoreError::MalformedRecord(e.to_string()))?;

            let batch_id = uuid::Uuid::parse_str(&b_id_str)
                .map(BatchId::from_uuid)
                .map_err(|e| {
                    StateStoreError::MalformedRecord(format!("Invalid batch_id UUID: {e}"))
                })?;
            let workspace_id = uuid::Uuid::parse_str(&ws_id_str)
                .map(WorkspaceId::from_uuid)
                .map_err(|e| {
                    StateStoreError::MalformedRecord(format!("Invalid workspace_id UUID: {e}"))
                })?;
            let project_id = uuid::Uuid::parse_str(&proj_id_str)
                .map(ProjectId::from_uuid)
                .map_err(|e| {
                    StateStoreError::MalformedRecord(format!("Invalid project_id UUID: {e}"))
                })?;

            Ok(Some(BatchRecord {
                batch_id,
                workspace_id,
                project_id,
                state: batch_state,
                base_commit_hash,
                head_revision,
                created_at,
                updated_at,
            }))
        } else {
            Ok(None)
        }
    }
}
