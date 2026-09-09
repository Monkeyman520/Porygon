use domain::OperationId;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

#[derive(Debug, Error)]
pub enum ReplayError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(
        "Deterministic replay digest mismatch at sequence {sequence}: expected call digest {expected}, actual {actual}"
    )]
    DigestMismatch {
        sequence: u64,
        expected: String,
        actual: String,
    },
    #[error("Corrupted host call record: {0}")]
    Corrupted(String),
}

/// Computes the deterministic HostCall ID derived from:
/// `(operation_id, code_digest, suspension_sequence, call_digest)` (Spec §14).
pub fn compute_host_call_id(
    operation_id: &OperationId,
    code_digest: &str,
    suspension_sequence: u64,
    call_digest: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(operation_id.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(code_digest.as_bytes());
    hasher.update(b":");
    hasher.update(suspension_sequence.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(call_digest.as_bytes());
    format!("hc-{}", hex::encode(hasher.finalize()))
}

/// Durable record of a completed host call for replay (Spec §14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredHostCall {
    pub host_call_id: String,
    pub operation_id: OperationId,
    pub code_digest: String,
    pub suspension_sequence: u64,
    pub call_digest: String,
    pub request_json: String,
    pub result_json: String,
    pub created_at: String,
}

/// SQLite-backed host call journal providing memoized result replay.
pub struct HostCallJournal;

impl HostCallJournal {
    pub fn init(conn: &Connection) -> Result<(), ReplayError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS monty_host_calls (
                host_call_id TEXT PRIMARY KEY,
                operation_id TEXT NOT NULL,
                code_digest TEXT NOT NULL,
                suspension_sequence INTEGER NOT NULL,
                call_digest TEXT NOT NULL,
                request_json TEXT NOT NULL,
                result_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                CONSTRAINT uq_op_seq UNIQUE (operation_id, suspension_sequence)
            );
            CREATE INDEX IF NOT EXISTS idx_host_calls_op ON monty_host_calls(operation_id);",
        )?;
        Ok(())
    }

    /// Checks if a prior host call result exists at `suspension_sequence`.
    pub fn check_or_replay(
        conn: &Connection,
        operation_id: &OperationId,
        code_digest: &str,
        suspension_sequence: u64,
        call_digest: &str,
    ) -> Result<Option<String>, ReplayError> {
        let mut stmt = conn.prepare(
            "SELECT code_digest, call_digest, result_json FROM monty_host_calls
             WHERE operation_id = ?1 AND suspension_sequence = ?2",
        )?;

        let mut rows = stmt.query(params![operation_id.to_string(), suspension_sequence])?;
        if let Some(row) = rows.next()? {
            let stored_code_digest: String = row.get(0)?;
            let stored_call_digest: String = row.get(1)?;
            let result_json: String = row.get(2)?;

            if stored_code_digest != code_digest || stored_call_digest != call_digest {
                return Err(ReplayError::DigestMismatch {
                    sequence: suspension_sequence,
                    expected: format!("{stored_code_digest}:{stored_call_digest}"),
                    actual: format!("{code_digest}:{call_digest}"),
                });
            }

            Ok(Some(result_json))
        } else {
            Ok(None)
        }
    }

    /// Durably records a completed host-call request and serialized result before returning to worker.
    pub fn record_result(
        conn: &Connection,
        operation_id: &OperationId,
        code_digest: &str,
        suspension_sequence: u64,
        call_digest: &str,
        request_json: &str,
        result_json: &str,
    ) -> Result<String, ReplayError> {
        let host_call_id = compute_host_call_id(
            operation_id,
            code_digest,
            suspension_sequence,
            call_digest,
        );
        let now = OffsetDateTime::now_utc().format(&Rfc3339).unwrap_or_default();

        conn.execute(
            "INSERT INTO monty_host_calls (
                host_call_id, operation_id, code_digest, suspension_sequence, call_digest, request_json, result_json, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                host_call_id,
                operation_id.to_string(),
                code_digest,
                suspension_sequence,
                call_digest,
                request_json,
                result_json,
                now,
            ],
        )?;

        Ok(host_call_id)
    }
}
