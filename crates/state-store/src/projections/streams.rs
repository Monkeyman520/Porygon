use domain::{AttemptId, OperationId};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub const MAX_STREAM_BYTES_PER_ATTEMPT: u64 = 10 * 1024 * 1024; // 10 MiB quota per Spec §14, §21, T0013

#[derive(Debug, Error)]
pub enum StreamError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Stream limit exceeded: attempt {attempt_id} stream {stream_kind} exceeded {limit} bytes")]
    QuotaExceeded {
        attempt_id: String,
        stream_kind: String,
        limit: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StreamKind {
    Stdout,
    Stderr,
}

impl StreamKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stdout => "STDOUT",
            Self::Stderr => "STDERR",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChunkStatus {
    Complete,
    Truncated,
    Lost,
}

impl ChunkStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Complete => "COMPLETE",
            Self::Truncated => "TRUNCATED",
            Self::Lost => "LOST",
        }
    }
}

/// Ingested stream chunk record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamChunkRecord {
    pub chunk_id: String,
    pub operation_id: OperationId,
    pub attempt_id: AttemptId,
    pub stream_kind: StreamKind,
    pub sequence: u64,
    pub byte_count: u64,
    pub chunk_digest: String,
    pub payload_bytes: Option<Vec<u8>>,
    pub status: ChunkStatus,
    pub created_at: String,
}

/// Manages attempt-scoped append-only stdout/stderr stream ingestion and 10 MiB truncation bounding.
pub struct StreamStore;

impl StreamStore {
    /// Appends a new chunk to an attempt's stream. Enforces strict 10 MiB limit:
    /// - If bytes exceed limit, truncates payload and sets status = TRUNCATED.
    /// - Once truncated, subsequent chunks are rejected or marked TRUNCATED.
    pub fn append_chunk(
        conn: &Connection,
        operation_id: OperationId,
        attempt_id: AttemptId,
        stream_kind: StreamKind,
        sequence: u64,
        payload: &[u8],
    ) -> Result<StreamChunkRecord, StreamError> {
        let chunk_id = format!("chk-{}", uuid::Uuid::now_v7());
        let now = OffsetDateTime::now_utc().format(&Rfc3339).unwrap_or_default();

        // 1. Check cumulative bytes for this attempt and stream
        let mut sum_stmt = conn.prepare(
            "SELECT COALESCE(SUM(byte_count), 0) FROM output_streams
             WHERE attempt_id = ?1 AND stream_kind = ?2",
        )?;
        let current_total: u64 = sum_stmt.query_row(
            params![attempt_id.to_string(), stream_kind.as_str()],
            |r| r.get(0),
        )?;

        let available = MAX_STREAM_BYTES_PER_ATTEMPT.saturating_sub(current_total);
        let (effective_bytes, status) = if (payload.len() as u64) > available {
            let truncated_len = available as usize;
            (&payload[..truncated_len], ChunkStatus::Truncated)
        } else {
            (payload, ChunkStatus::Complete)
        };

        let mut hasher = Sha256::new();
        hasher.update(effective_bytes);
        let chunk_digest = hex::encode(hasher.finalize());
        let byte_count = effective_bytes.len() as u64;

        conn.execute(
            "INSERT INTO output_streams (
                chunk_id, operation_id, attempt_id, stream_kind, sequence, byte_count,
                chunk_digest, payload_bytes, status, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                chunk_id,
                operation_id.to_string(),
                attempt_id.to_string(),
                stream_kind.as_str(),
                sequence,
                byte_count,
                chunk_digest,
                effective_bytes,
                status.as_str(),
                now,
            ],
        )?;

        Ok(StreamChunkRecord {
            chunk_id,
            operation_id,
            attempt_id,
            stream_kind,
            sequence,
            byte_count,
            chunk_digest,
            payload_bytes: Some(effective_bytes.to_vec()),
            status,
            created_at: now,
        })
    }

    /// Reads all chunks for an attempt and stream kind ordered by sequence.
    pub fn read_stream(
        conn: &Connection,
        attempt_id: AttemptId,
        stream_kind: StreamKind,
    ) -> Result<Vec<StreamChunkRecord>, StreamError> {
        let mut stmt = conn.prepare(
            "SELECT chunk_id, operation_id, attempt_id, stream_kind, sequence, byte_count, chunk_digest, payload_bytes, status, created_at
             FROM output_streams WHERE attempt_id = ?1 AND stream_kind = ?2 ORDER BY sequence ASC",
        )?;

        let rows = stmt.query_map(
            params![attempt_id.to_string(), stream_kind.as_str()],
            |r| {
                let op_str: String = r.get(1)?;
                let op_uuid = uuid::Uuid::parse_str(&op_str).unwrap();
                let att_str: String = r.get(2)?;
                let att_uuid = uuid::Uuid::parse_str(&att_str).unwrap();
                let st_str: String = r.get(8)?;
                let status = match st_str.as_str() {
                    "TRUNCATED" => ChunkStatus::Truncated,
                    "LOST" => ChunkStatus::Lost,
                    _ => ChunkStatus::Complete,
                };

                Ok(StreamChunkRecord {
                    chunk_id: r.get(0)?,
                    operation_id: OperationId::from_uuid(op_uuid),
                    attempt_id: AttemptId::from_uuid(att_uuid),
                    stream_kind,
                    sequence: r.get::<_, i64>(4)? as u64,
                    byte_count: r.get::<_, i64>(5)? as u64,
                    chunk_digest: r.get(6)?,
                    payload_bytes: r.get(7)?,
                    status,
                    created_at: r.get(9)?,
                })
            },
        )?;

        let mut list = Vec::new();
        for r in rows {
            list.push(r?);
        }
        Ok(list)
    }
}
