use crate::audit::{GENESIS_HASH, compute_event_hash};
use crate::migrations::apply_migrations;
use crate::schema::ProjectRegistrationRequest;
use domain::{
    AuditEventId, BatchId, BatchState, ClaimGeneration, OperationId, OperationState, ProjectId,
    WorkspaceId,
};
use rusqlite::{Connection, OpenFlags, params};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use thiserror::Error;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

#[derive(Debug, Error)]
pub enum StateStoreError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Migration error: {0}")]
    Migration(#[from] crate::migrations::MigrationError),
    #[error("Conflict: duplicate client request id with mismatched digest")]
    DuplicateRequestConflict,
    #[error(
        "Fencing violation: active generation is {current_gen}, operation attempted generation {attempted_gen}"
    )]
    FencingViolation {
        current_gen: u64,
        attempted_gen: u64,
    },
    #[error(
        "Batch head revision conflict for batch {batch_id}: expected revision {expected}, actual {actual}"
    )]
    HeadRevisionConflict {
        batch_id: BatchId,
        expected: u64,
        actual: u64,
    },
    #[error("Operation not found: {0}")]
    OperationNotFound(String),
    #[error("Actor channel closed")]
    ChannelClosed,
    #[error("Hash chain verification failed at sequence {sequence}")]
    AuditIntegrityViolation { sequence: u64 },
    #[error("Malformed record in database: {0}")]
    MalformedRecord(String),
}

pub enum DbCommand {
    RegisterProject {
        project_id: ProjectId,
        name: String,
        reply: Sender<Result<(), StateStoreError>>,
    },
    RegisterWorkspace {
        workspace_id: WorkspaceId,
        project_id: ProjectId,
        canonical_root: String,
        volume_id: String,
        security_grade: String,
        reply: Sender<Result<(), StateStoreError>>,
    },
    RegisterProjectAndWorkspace {
        request: ProjectRegistrationRequest,
        reply: Sender<Result<(), StateStoreError>>,
    },
    CreateBatch {
        batch_id: BatchId,
        workspace_id: WorkspaceId,
        project_id: ProjectId,
        base_commit_hash: Option<String>,
        reply: Sender<Result<(), StateStoreError>>,
    },
    UpdateBatchState {
        batch_id: BatchId,
        new_state: BatchState,
        reply: Sender<Result<(), StateStoreError>>,
    },
    AdmitOperation {
        request: crate::schema::AdmissionRequest,
        reply: Sender<Result<(OperationId, OperationState), StateStoreError>>,
    },
    ClaimOperation {
        operation_id: OperationId,
        lease_seconds: u64,
        reply: Sender<Result<ClaimGeneration, StateStoreError>>,
    },
    UpdateOperationState {
        operation_id: OperationId,
        expected_generation: ClaimGeneration,
        new_state: OperationState,
        result_json: Option<String>,
        error_json: Option<String>,
        reply: Sender<Result<(), StateStoreError>>,
    },
    AppendAuditEvent {
        operation_id: Option<OperationId>,
        batch_id: Option<BatchId>,
        event_type: String,
        payload_json: String,
        reply: Sender<Result<AuditEventId, StateStoreError>>,
    },
    VerifyAuditIntegrity {
        reply: Sender<Result<u64, StateStoreError>>,
    },
    RecordBlobReference {
        project_id: ProjectId,
        digest: String,
        size_bytes: u64,
        reply: Sender<Result<(), StateStoreError>>,
    },
    RecordMutationIntent {
        intent_id: String,
        batch_id: BatchId,
        operation_id: OperationId,
        payload_json: String,
        reply: Sender<Result<(), StateStoreError>>,
    },
    CommitLinearizedBatch {
        intent_id: Option<String>,
        expected_parent_revision: Option<u64>,
        blobs: Vec<(ProjectId, String, u64)>,
        changes: Vec<domain::ChangeBlob>,
        reply: Sender<Result<(), StateStoreError>>,
    },
    CreateBatchWithBaseline {
        batch_id: BatchId,
        workspace_id: WorkspaceId,
        project_id: ProjectId,
        initial_state: BatchState,
        base_commit_hash: Option<String>,
        entries: Vec<(String, String, u64, bool, bool)>,
        reply: Sender<Result<(), StateStoreError>>,
    },
    AdvanceDatabaseEpoch {
        nonce: String,
        reply: Sender<Result<u64, StateStoreError>>,
    },
}

pub struct StateStoreWriter {
    sender: Sender<DbCommand>,
    _worker_thread: JoinHandle<()>,
    db_path: PathBuf,
}

impl StateStoreWriter {
    pub fn new(path: impl AsRef<Path>, hmac_key: Vec<u8>) -> Result<Self, StateStoreError> {
        let db_path = path.as_ref().to_path_buf();
        let (tx, rx) = channel::<DbCommand>();
        let (init_tx, init_rx) = channel::<Result<(), StateStoreError>>();

        let thread_db_path = db_path.clone();
        let worker_thread = thread::Builder::new()
            .name("sqlite-writer-actor".to_string())
            .spawn(move || {
                run_writer_loop(thread_db_path, rx, hmac_key, init_tx);
            })
            .expect("Failed to spawn SQLite writer thread");

        // Synchronously wait for initialization and migration verification to complete
        init_rx
            .recv()
            .map_err(|_| StateStoreError::ChannelClosed)??;

        Ok(Self {
            sender: tx,
            _worker_thread: worker_thread,
            db_path,
        })
    }

    /// Creates a short-lived read connection for watermark queries without starving the writer.
    pub fn open_reader(&self) -> Result<Connection, StateStoreError> {
        let conn = Connection::open_with_flags(
            &self.db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA query_only = ON;")?;
        Ok(conn)
    }

    pub fn register_project(
        &self,
        project_id: ProjectId,
        name: impl Into<String>,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::RegisterProject {
                project_id,
                name: name.into(),
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn register_workspace(
        &self,
        workspace_id: WorkspaceId,
        project_id: ProjectId,
        canonical_root: impl Into<String>,
        volume_id: impl Into<String>,
        security_grade: impl Into<String>,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::RegisterWorkspace {
                workspace_id,
                project_id,
                canonical_root: canonical_root.into(),
                volume_id: volume_id.into(),
                security_grade: security_grade.into(),
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    /// Atomically registers a project and its workspace in one SQLite transaction (Spec §9, Plan U4).
    pub fn register_project_and_workspace(
        &self,
        request: ProjectRegistrationRequest,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::RegisterProjectAndWorkspace { request, reply })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn create_batch(
        &self,
        batch_id: BatchId,
        workspace_id: WorkspaceId,
        project_id: ProjectId,
        base_commit_hash: Option<String>,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::CreateBatch {
                batch_id,
                workspace_id,
                project_id,
                base_commit_hash,
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn update_batch_state(
        &self,
        batch_id: BatchId,
        new_state: BatchState,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::UpdateBatchState {
                batch_id,
                new_state,
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn admit_operation(
        &self,
        request: crate::schema::AdmissionRequest,
    ) -> Result<(OperationId, OperationState), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::AdmitOperation { request, reply })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn claim_operation(
        &self,
        operation_id: OperationId,
        lease_seconds: u64,
    ) -> Result<ClaimGeneration, StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::ClaimOperation {
                operation_id,
                lease_seconds,
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn update_operation_state(
        &self,
        operation_id: OperationId,
        expected_generation: ClaimGeneration,
        new_state: OperationState,
        result_json: Option<String>,
        error_json: Option<String>,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::UpdateOperationState {
                operation_id,
                expected_generation,
                new_state,
                result_json,
                error_json,
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn append_audit_event(
        &self,
        operation_id: Option<OperationId>,
        batch_id: Option<BatchId>,
        event_type: impl Into<String>,
        payload_json: impl Into<String>,
    ) -> Result<AuditEventId, StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::AppendAuditEvent {
                operation_id,
                batch_id,
                event_type: event_type.into(),
                payload_json: payload_json.into(),
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn verify_audit_integrity(&self) -> Result<u64, StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::VerifyAuditIntegrity { reply })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn record_blob_reference(
        &self,
        project_id: ProjectId,
        digest: &domain::BlobDigest,
        size_bytes: u64,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::RecordBlobReference {
                project_id,
                digest: digest.as_str().to_string(),
                size_bytes,
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    pub fn record_mutation_intent(
        &self,
        intent_id: impl Into<String>,
        batch_id: BatchId,
        operation_id: OperationId,
        payload_json: impl Into<String>,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::RecordMutationIntent {
                intent_id: intent_id.into(),
                batch_id,
                operation_id,
                payload_json: payload_json.into(),
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    /// Commits all blob references and ChangeBlobs in a single atomic SQLite transaction, updating intent to COMMITTED (KTD4),
    /// and validates/advances the batch head revision using compare-and-swap (Spec §11.3).
    pub fn commit_linearized_batch(
        &self,
        intent_id: Option<String>,
        expected_parent_revision: Option<u64>,
        blobs: Vec<(ProjectId, String, u64)>,
        changes: Vec<domain::ChangeBlob>,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::CommitLinearizedBatch {
                intent_id,
                expected_parent_revision,
                blobs,
                changes,
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }
    pub fn create_batch_with_baseline(
        &self,
        batch_id: BatchId,
        workspace_id: WorkspaceId,
        project_id: ProjectId,
        initial_state: BatchState,
        base_commit_hash: Option<String>,
        entries: Vec<(String, String, u64, bool, bool)>,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::CreateBatchWithBaseline {
                batch_id,
                workspace_id,
                project_id,
                initial_state,
                base_commit_hash,
                entries,
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    /// Queries the current database epoch counter and nonce (Spec §18, §24, R28).
    pub fn get_database_epoch(&self) -> Result<(u64, String), StateStoreError> {
        let conn = self.open_reader()?;
        let mut stmt =
            conn.prepare("SELECT epoch_counter, epoch_nonce FROM database_epoch WHERE id = 1")?;
        let res: (i64, String) = stmt.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((res.0 as u64, res.1))
    }

    /// Advances the monotonic database epoch counter with a new nonce via the serialized writer actor.
    pub fn advance_database_epoch(
        &self,
        new_nonce: impl Into<String>,
    ) -> Result<u64, StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::AdvanceDatabaseEpoch {
                nonce: new_nonce.into(),
                reply,
            })
            .map_err(|_| StateStoreError::ChannelClosed)?;
        rx.recv().map_err(|_| StateStoreError::ChannelClosed)?
    }

    /// Queries an operation record by OperationId.
    pub fn get_operation(
        &self,
        operation_id: OperationId,
    ) -> Result<Option<crate::schema::OperationRecord>, StateStoreError> {
        let conn = self.open_reader()?;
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

            let op_state = match state_str.as_str() {
                "RECEIVED" => domain::OperationState::Received,
                "VALIDATED" => domain::OperationState::Validated,
                "WAITING_APPROVAL" => domain::OperationState::WaitingApproval,
                "QUEUED" => domain::OperationState::Queued,
                "CLAIMED" => domain::OperationState::Claimed,
                "RUNNING" => domain::OperationState::Running,
                "VERIFYING" => domain::OperationState::Verifying,
                "SUCCEEDED" => domain::OperationState::Succeeded,
                "FAILED" => domain::OperationState::Failed,
                "CANCEL_REQUESTED" => domain::OperationState::CancelRequested,
                "CANCELLED" => domain::OperationState::Cancelled,
                "UNKNOWN" => domain::OperationState::Unknown,
                "RECOVERY_REQUIRED" => domain::OperationState::RecoveryRequired,
                other => {
                    return Err(StateStoreError::MalformedRecord(format!(
                        "Unknown operation state: {other}"
                    )));
                }
            };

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

            Ok(Some(crate::schema::OperationRecord {
                operation_id,
                project_id,
                workspace_id,
                batch_id,
                client_request_id: domain::ClientRequestId::new(client_req_str),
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
        client_request_id: &domain::ClientRequestId,
    ) -> Result<Option<crate::schema::OperationRecord>, StateStoreError> {
        let conn = self.open_reader()?;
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
    ) -> Result<Option<crate::schema::BatchRecord>, StateStoreError> {
        let conn = self.open_reader()?;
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

            let batch_state = match state_str.as_str() {
                "OPEN" => domain::BatchState::Open,
                "PREPARING" => domain::BatchState::Preparing,
                "SEALED" => domain::BatchState::Sealed,
                "VALIDATING" => domain::BatchState::Validating,
                "WAITING_APPROVAL" => domain::BatchState::WaitingApproval,
                "PUBLISHING" => domain::BatchState::Publishing,
                "PUBLISHED" => domain::BatchState::Published,
                "ABORTING_QUOTA" => domain::BatchState::AbortingQuota,
                "ABORTED_QUOTA" => domain::BatchState::AbortedQuota,
                "CONFLICTED" => domain::BatchState::Conflicted,
                "RECOVERY_REQUIRED" => domain::BatchState::RecoveryRequired,
                other => {
                    return Err(StateStoreError::MalformedRecord(format!(
                        "Unknown batch state: {other}"
                    )));
                }
            };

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

            Ok(Some(crate::schema::BatchRecord {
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

fn run_writer_loop(
    db_path: PathBuf,
    rx: Receiver<DbCommand>,
    hmac_key: Vec<u8>,
    init_tx: Sender<Result<(), StateStoreError>>,
) {
    let mut conn = match Connection::open(&db_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = init_tx.send(Err(StateStoreError::Sqlite(e)));
            return;
        }
    };

    if let Err(e) = apply_migrations(&mut conn) {
        let _ = init_tx.send(Err(StateStoreError::Migration(e)));
        return;
    }

    // Handshake initialization success before accepting actor commands
    let _ = init_tx.send(Ok(()));

    while let Ok(cmd) = rx.recv() {
        match cmd {
            DbCommand::RegisterProject {
                project_id,
                name,
                reply,
            } => {
                let now = OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .unwrap_or_default();
                let res = conn
                    .execute(
                        "INSERT INTO projects (project_id, name, created_at) VALUES (?1, ?2, ?3)",
                        params![project_id.to_string(), name, now],
                    )
                    .map(|_| ())
                    .map_err(StateStoreError::from);
                let _ = reply.send(res);
            }
            DbCommand::RegisterWorkspace {
                workspace_id,
                project_id,
                canonical_root,
                volume_id,
                security_grade,
                reply,
            } => {
                let now = OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .unwrap_or_default();
                let res = conn
                    .execute(
                        "INSERT INTO workspaces (workspace_id, project_id, canonical_root, volume_id, security_grade, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            workspace_id.to_string(),
                            project_id.to_string(),
                            canonical_root,
                            volume_id,
                            security_grade,
                            now
                        ],
                    )
                    .map(|_| ())
                    .map_err(StateStoreError::from);
                let _ = reply.send(res);
            }
            DbCommand::RegisterProjectAndWorkspace { request, reply } => {
                let res = (|| -> Result<(), StateStoreError> {
                    let tx = conn.transaction()?;
                    let now = OffsetDateTime::now_utc()
                        .format(&Rfc3339)
                        .unwrap_or_default();

                    tx.execute(
                        "INSERT INTO projects (project_id, name, created_at) VALUES (?1, ?2, ?3)",
                        params![request.project_id.to_string(), request.project_name, now],
                    )?;

                    tx.execute(
                        "INSERT INTO workspaces (workspace_id, project_id, canonical_root, volume_id, security_grade, git_commit_hash, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![
                            request.workspace_id.to_string(),
                            request.project_id.to_string(),
                            request.canonical_root,
                            request.volume_id,
                            request.security_grade,
                            request.git_commit,
                            now
                        ],
                    )?;

                    tx.commit()?;
                    Ok(())
                })();
                let _ = reply.send(res);
            }
            DbCommand::CreateBatch {
                batch_id,
                workspace_id,
                project_id,
                base_commit_hash,
                reply,
            } => {
                let now = OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .unwrap_or_default();
                let res = conn
                    .execute(
                        "INSERT INTO batches (batch_id, workspace_id, project_id, state, base_commit_hash, created_at, updated_at)
                         VALUES (?1, ?2, ?3, 'OPEN', ?4, ?5, ?6)",
                        params![
                            batch_id.to_string(),
                            workspace_id.to_string(),
                            project_id.to_string(),
                            base_commit_hash,
                            now,
                            now
                        ],
                    )
                    .map(|_| ())
                    .map_err(StateStoreError::from);
                let _ = reply.send(res);
            }
            DbCommand::UpdateBatchState {
                batch_id,
                new_state,
                reply,
            } => {
                let now = OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .unwrap_or_default();
                let res = conn
                    .execute(
                        "UPDATE batches SET state = ?1, updated_at = ?2 WHERE batch_id = ?3",
                        params![new_state.as_db_str(), now, batch_id.to_string()],
                    )
                    .map(|_| ())
                    .map_err(StateStoreError::from);
                let _ = reply.send(res);
            }
            DbCommand::AdmitOperation { request, reply } => {
                let res = (|| -> Result<(OperationId, OperationState), StateStoreError> {
                    let mut stmt = conn.prepare(
                        "SELECT operation_id, request_digest, state FROM operations
                         WHERE principal = ?1 AND capability_audience = ?2 AND project_id = ?3 AND client_request_id = ?4",
                    )?;
                    let existing = stmt.query_row(
                        params![
                            request.principal,
                            request.capability_audience,
                            request.project_id.to_string(),
                            request.client_request_id.as_str()
                        ],
                        |row| {
                            let op_str: String = row.get(0)?;
                            let digest: String = row.get(1)?;
                            let state_str: String = row.get(2)?;
                            Ok((op_str, digest, state_str))
                        },
                    );

                    match existing {
                        Ok((existing_op_id, existing_digest, existing_state)) => {
                            if existing_digest == request.request_digest {
                                let op_uuid =
                                    uuid::Uuid::parse_str(&existing_op_id).map_err(|e| {
                                        rusqlite::Error::FromSqlConversionFailure(
                                            0,
                                            rusqlite::types::Type::Text,
                                            Box::new(e),
                                        )
                                    })?;
                                let op_id = OperationId::from_uuid(op_uuid);
                                let state = match existing_state.as_str() {
                                    "RECEIVED" => OperationState::Received,
                                    "VALIDATED" => OperationState::Validated,
                                    "WAITING_APPROVAL" => OperationState::WaitingApproval,
                                    "QUEUED" => OperationState::Queued,
                                    "CLAIMED" => OperationState::Claimed,
                                    "RUNNING" => OperationState::Running,
                                    "VERIFYING" => OperationState::Verifying,
                                    "SUCCEEDED" => OperationState::Succeeded,
                                    "FAILED" => OperationState::Failed,
                                    "CANCEL_REQUESTED" => OperationState::CancelRequested,
                                    "CANCELLED" => OperationState::Cancelled,
                                    "RECOVERY_REQUIRED" => OperationState::RecoveryRequired,
                                    _ => OperationState::Unknown,
                                };
                                Ok((op_id, state))
                            } else {
                                Err(StateStoreError::DuplicateRequestConflict)
                            }
                        }
                        Err(rusqlite::Error::QueryReturnedNoRows) => {
                            let now = OffsetDateTime::now_utc()
                                .format(&Rfc3339)
                                .unwrap_or_default();
                            conn.execute(
                                "INSERT INTO operations (
                                    operation_id, project_id, workspace_id, batch_id,
                                    client_request_id, principal, capability_audience,
                                    request_digest, state, claim_generation, created_at, updated_at
                                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'RECEIVED', 0, ?9, ?10)",
                                params![
                                    request.operation_id.to_string(),
                                    request.project_id.to_string(),
                                    request.workspace_id.map(|w| w.to_string()),
                                    request.batch_id.map(|b| b.to_string()),
                                    request.client_request_id.as_str(),
                                    request.principal,
                                    request.capability_audience,
                                    request.request_digest,
                                    now,
                                    now
                                ],
                            )?;
                            Ok((request.operation_id, OperationState::Received))
                        }
                        Err(e) => Err(StateStoreError::Sqlite(e)),
                    }
                })();
                let _ = reply.send(res);
            }
            DbCommand::ClaimOperation {
                operation_id,
                lease_seconds,
                reply,
            } => {
                let res = (|| -> Result<ClaimGeneration, StateStoreError> {
                    let mut stmt = conn.prepare(
                        "SELECT claim_generation, state FROM operations WHERE operation_id = ?1",
                    )?;
                    let (current_gen, _state): (u64, String) = stmt
                        .query_row(params![operation_id.to_string()], |row| {
                            Ok((row.get(0)?, row.get(1)?))
                        })
                        .map_err(|_| {
                            StateStoreError::OperationNotFound(operation_id.to_string())
                        })?;

                    let next_gen = ClaimGeneration::new(current_gen).next();
                    let now = OffsetDateTime::now_utc();
                    let lease_until = (now + time::Duration::seconds(lease_seconds as i64))
                        .format(&Rfc3339)
                        .unwrap_or_default();
                    let now_str = now.format(&Rfc3339).unwrap_or_default();

                    conn.execute(
                        "UPDATE operations SET state = 'CLAIMED', claim_generation = ?1, worker_lease_until = ?2, updated_at = ?3
                         WHERE operation_id = ?4",
                        params![next_gen.as_u64(), lease_until, now_str, operation_id.to_string()],
                    )?;

                    Ok(next_gen)
                })();
                let _ = reply.send(res);
            }
            DbCommand::UpdateOperationState {
                operation_id,
                expected_generation,
                new_state,
                result_json,
                error_json,
                reply,
            } => {
                let res = (|| -> Result<(), StateStoreError> {
                    let mut stmt = conn.prepare(
                        "SELECT claim_generation FROM operations WHERE operation_id = ?1",
                    )?;
                    let current_gen: u64 = stmt
                        .query_row(params![operation_id.to_string()], |row| row.get(0))
                        .map_err(|_| {
                            StateStoreError::OperationNotFound(operation_id.to_string())
                        })?;

                    if current_gen != expected_generation.as_u64() {
                        return Err(StateStoreError::FencingViolation {
                            current_gen,
                            attempted_gen: expected_generation.as_u64(),
                        });
                    }

                    let now = OffsetDateTime::now_utc()
                        .format(&Rfc3339)
                        .unwrap_or_default();
                    let state_str = new_state.as_db_str();
                    conn.execute(
                        "UPDATE operations SET state = ?1, result_json = ?2, error_json = ?3, updated_at = ?4
                         WHERE operation_id = ?5 AND claim_generation = ?6",
                        params![
                            state_str,
                            result_json,
                            error_json,
                            now,
                            operation_id.to_string(),
                            expected_generation.as_u64()
                        ],
                    )?;

                    Ok(())
                })();
                let _ = reply.send(res);
            }
            DbCommand::AppendAuditEvent {
                operation_id,
                batch_id,
                event_type,
                payload_json,
                reply,
            } => {
                let res = (|| -> Result<AuditEventId, StateStoreError> {
                    let mut stmt = conn.prepare(
                        "SELECT sequence, hash FROM audit_events ORDER BY sequence DESC LIMIT 1",
                    )?;
                    let last = stmt
                        .query_row([], |row| {
                            Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
                        })
                        .ok();

                    let (seq, prev_hash) = match last {
                        Some((s, h)) => (s + 1, h),
                        None => (1, GENESIS_HASH.to_string()),
                    };

                    let hash =
                        compute_event_hash(&hmac_key, &prev_hash, seq, &event_type, &payload_json);
                    let event_id = AuditEventId::new_v7();
                    let now = OffsetDateTime::now_utc()
                        .format(&Rfc3339)
                        .unwrap_or_default();

                    conn.execute(
                        "INSERT INTO audit_events (
                            event_id, sequence, operation_id, batch_id, event_type, payload_json, prev_hash, hash, created_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![
                            event_id.to_string(),
                            seq,
                            operation_id.map(|o| o.to_string()),
                            batch_id.map(|b| b.to_string()),
                            event_type,
                            payload_json,
                            prev_hash,
                            hash,
                            now
                        ],
                    )?;

                    Ok(event_id)
                })();
                let _ = reply.send(res);
            }
            DbCommand::VerifyAuditIntegrity { reply } => {
                let res = (|| -> Result<u64, StateStoreError> {
                    let mut stmt = conn.prepare(
                        "SELECT sequence, event_type, payload_json, prev_hash, hash FROM audit_events ORDER BY sequence ASC",
                    )?;
                    let mut rows = stmt.query([])?;
                    let mut count = 0u64;
                    let mut expected_prev = GENESIS_HASH.to_string();

                    while let Some(row) = rows.next()? {
                        let seq: u64 = row.get(0)?;
                        let event_type: String = row.get(1)?;
                        let payload_json: String = row.get(2)?;
                        let prev_hash: String = row.get(3)?;
                        let hash: String = row.get(4)?;

                        if prev_hash != expected_prev {
                            return Err(StateStoreError::AuditIntegrityViolation { sequence: seq });
                        }
                        let expected_hash = compute_event_hash(
                            &hmac_key,
                            &prev_hash,
                            seq,
                            &event_type,
                            &payload_json,
                        );
                        if hash != expected_hash {
                            return Err(StateStoreError::AuditIntegrityViolation { sequence: seq });
                        }

                        expected_prev = hash;
                        count += 1;
                    }

                    Ok(count)
                })();
                let _ = reply.send(res);
            }
            DbCommand::RecordBlobReference {
                project_id,
                digest,
                size_bytes,
                reply,
            } => {
                let now = OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .unwrap_or_default();
                let res = conn
                    .execute(
                        "INSERT OR IGNORE INTO blobs (blob_digest, project_id, size_bytes, created_at)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![digest, project_id.to_string(), size_bytes, now],
                    )
                    .map(|_| ())
                    .map_err(StateStoreError::from);
                let _ = reply.send(res);
            }
            DbCommand::RecordMutationIntent {
                intent_id,
                batch_id,
                operation_id,
                payload_json,
                reply,
            } => {
                let now = OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .unwrap_or_default();
                let res = conn
                    .execute(
                        "INSERT INTO mutation_intents (intent_id, batch_id, operation_id, state, payload_json, created_at, updated_at)
                         VALUES (?1, ?2, ?3, 'PREPARING', ?4, ?5, ?6)",
                        params![intent_id, batch_id.to_string(), operation_id.to_string(), payload_json, now, now],
                    )
                    .map(|_| ())
                    .map_err(StateStoreError::from);
                let _ = reply.send(res);
            }
            DbCommand::CommitLinearizedBatch {
                intent_id,
                expected_parent_revision,
                blobs,
                changes,
                reply,
            } => {
                let res = (|| -> Result<(), StateStoreError> {
                    let tx = conn.transaction()?;
                    let now = OffsetDateTime::now_utc()
                        .format(&Rfc3339)
                        .unwrap_or_default();

                    // If changes are present and expected_parent_revision is specified, perform CAS on batch head_revision
                    if let (Some(first_change), Some(expected_rev)) =
                        (changes.first(), expected_parent_revision)
                    {
                        let batch_id = first_change.batch_id;
                        let current_rev: u64 = tx.query_row(
                            "SELECT head_revision FROM batches WHERE batch_id = ?1",
                            params![batch_id.to_string()],
                            |r| r.get(0),
                        )?;

                        if current_rev != expected_rev {
                            return Err(StateStoreError::HeadRevisionConflict {
                                batch_id,
                                expected: expected_rev,
                                actual: current_rev,
                            });
                        }

                        let max_seq = changes
                            .iter()
                            .map(|c| c.sequence)
                            .max()
                            .unwrap_or(expected_rev);
                        let rows_updated = tx.execute(
                            "UPDATE batches SET head_revision = ?1, updated_at = ?2 WHERE batch_id = ?3 AND head_revision = ?4",
                            params![max_seq, now, batch_id.to_string(), expected_rev],
                        )?;
                        if rows_updated == 0 {
                            return Err(StateStoreError::HeadRevisionConflict {
                                batch_id,
                                expected: expected_rev,
                                actual: current_rev,
                            });
                        }
                    }

                    if let Some(id) = &intent_id {
                        tx.execute(
                            "UPDATE mutation_intents SET state = 'COMMITTED', updated_at = ?1 WHERE intent_id = ?2",
                            params![now, id],
                        )?;
                    }

                    for (project_id, digest, size_bytes) in blobs {
                        tx.execute(
                            "INSERT OR IGNORE INTO blobs (blob_digest, project_id, size_bytes, created_at)
                             VALUES (?1, ?2, ?3, ?4)",
                            params![digest, project_id.to_string(), size_bytes, now],
                        )?;
                    }

                    for change in changes {
                        tx.execute(
                            "INSERT INTO change_blobs (
                                change_id, project_id, workspace_id, batch_id, operation_id, sequence,
                                change_type, original_path, resolved_path, project_relative_path,
                                before_blob, after_blob, patch_blob, before_metadata_json, after_metadata_json,
                                format_decision_source, created_at, parent_revision, attempt_id
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                            params![
                                change.change_id.to_string(),
                                change.project_id.to_string(),
                                change.workspace_id.to_string(),
                                change.batch_id.to_string(),
                                change.operation_id.to_string(),
                                change.sequence,
                                format!("{:?}", change.change_type),
                                change.original_path.to_string_lossy().to_string(),
                                change.resolved_path.to_string_lossy().to_string(),
                                change.project_relative_path.to_string_lossy().to_string(),
                                change.before_blob.map(|b| b.as_str().to_string()),
                                change.after_blob.map(|b| b.as_str().to_string()),
                                change.patch_blob.map(|b| b.as_str().to_string()),
                                serde_json::to_string(&change.before_metadata).unwrap_or_default(),
                                serde_json::to_string(&change.after_metadata).unwrap_or_default(),
                                change.format_decision_source,
                                now,
                                change.parent_revision,
                                change.attempt_id.map(|a| a.to_string()),
                            ],
                        )?;
                    }

                    tx.commit()?;
                    Ok(())
                })();
                let _ = reply.send(res);
            }
            DbCommand::CreateBatchWithBaseline {
                batch_id,
                workspace_id,
                project_id,
                initial_state,
                base_commit_hash,
                entries,
                reply,
            } => {
                let res = (|| -> Result<(), StateStoreError> {
                    let tx = conn.transaction()?;
                    let now = OffsetDateTime::now_utc()
                        .format(&Rfc3339)
                        .unwrap_or_default();

                    // 1. Atomically insert batch in its evaluated initial state (OPEN or WAITING_APPROVAL)
                    tx.execute(
                        "INSERT INTO batches (batch_id, workspace_id, project_id, state, base_commit_hash, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![
                            batch_id.to_string(),
                            workspace_id.to_string(),
                            project_id.to_string(),
                            initial_state.as_db_str(),
                            base_commit_hash,
                            now,
                            now
                        ],
                    )?;

                    // 2. Atomically insert all baseline entries in the exact same transaction
                    for (rel_path, blob_digest, size_bytes, is_untracked, requires_approval) in
                        entries
                    {
                        tx.execute(
                            "INSERT INTO baseline_entries 
                             (batch_id, project_id, workspace_id, relative_path, blob_digest, size_bytes, is_untracked, requires_approval, created_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                            params![
                                batch_id.to_string(),
                                project_id.to_string(),
                                workspace_id.to_string(),
                                rel_path,
                                blob_digest,
                                size_bytes,
                                if is_untracked { 1 } else { 0 },
                                if requires_approval { 1 } else { 0 },
                                now
                            ],
                        )?;
                    }

                    tx.commit()?;
                    Ok(())
                })();
                let _ = reply.send(res);
            }
            DbCommand::AdvanceDatabaseEpoch { nonce, reply } => {
                let res = (|| -> Result<u64, StateStoreError> {
                    let now = OffsetDateTime::now_utc()
                        .format(&Rfc3339)
                        .unwrap_or_default();
                    conn.execute(
                        "UPDATE database_epoch SET epoch_counter = epoch_counter + 1, epoch_nonce = ?1, updated_at = ?2 WHERE id = 1",
                        params![nonce, now],
                    )?;
                    let mut stmt =
                        conn.prepare("SELECT epoch_counter FROM database_epoch WHERE id = 1")?;
                    let counter: i64 = stmt.query_row([], |r| r.get(0))?;
                    Ok(counter as u64)
                })();
                let _ = reply.send(res);
            }
        }
    }
}
