use crate::migrations::apply_migrations;
use crate::schema::ProjectRegistrationRequest;
use domain::{
    AuditEventId, BatchId, BatchState, ClaimGeneration, OperationId, OperationState, ProjectId,
    WorkspaceId,
};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StateStoreError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Migration error: {0}")]
    Migration(#[from] crate::migrations::MigrationError),
    #[error("Trace error: {0}")]
    Trace(#[from] crate::projections::causal_trace::TraceError),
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
    #[error("Project not found: {0}")]
    ProjectNotFound(ProjectId),
    #[error("Actor channel closed")]
    ChannelClosed,
    #[error("Hash chain verification failed at sequence {sequence}")]
    AuditIntegrityViolation { sequence: u64 },
    #[error("Malformed record in database: {0}")]
    MalformedRecord(String),
}

pub(crate) enum DbCommand {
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
        /// Optional worker fencing check: (operation_id, expected claim_generation).
        expected_generation: Option<(OperationId, u64)>,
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

    /// Returns a dedicated read-only query repository.
    pub fn reader(&self) -> crate::reader::StateStoreReader {
        crate::reader::StateStoreReader::new(&self.db_path)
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
        expected_generation: Option<(OperationId, u64)>,
    ) -> Result<(), StateStoreError> {
        let (reply, rx) = channel();
        self.sender
            .send(DbCommand::CommitLinearizedBatch {
                intent_id,
                expected_parent_revision,
                blobs,
                changes,
                expected_generation,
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

    if let Err(e) = conn.execute_batch("PRAGMA foreign_keys = ON;") {
        let _ = init_tx.send(Err(StateStoreError::Sqlite(e)));
        return;
    }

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
                let _ = reply.send(crate::handlers::register_project(
                    &mut conn, project_id, &name,
                ));
            }
            DbCommand::RegisterWorkspace {
                workspace_id,
                project_id,
                canonical_root,
                volume_id,
                security_grade,
                reply,
            } => {
                let _ = reply.send(crate::handlers::register_workspace(
                    &mut conn,
                    workspace_id,
                    project_id,
                    &canonical_root,
                    &volume_id,
                    &security_grade,
                ));
            }
            DbCommand::RegisterProjectAndWorkspace { request, reply } => {
                let _ = reply.send(crate::handlers::register_project_and_workspace(
                    &mut conn, &request,
                ));
            }
            DbCommand::CreateBatch {
                batch_id,
                workspace_id,
                project_id,
                base_commit_hash,
                reply,
            } => {
                let _ = reply.send(crate::handlers::create_batch(
                    &mut conn,
                    batch_id,
                    workspace_id,
                    project_id,
                    base_commit_hash.as_deref(),
                ));
            }
            DbCommand::UpdateBatchState {
                batch_id,
                new_state,
                reply,
            } => {
                let _ = reply.send(crate::handlers::update_batch_state(
                    &mut conn, batch_id, new_state,
                ));
            }
            DbCommand::AdmitOperation { request, reply } => {
                let _ = reply.send(crate::handlers::admit_operation(&mut conn, &request));
            }
            DbCommand::ClaimOperation {
                operation_id,
                lease_seconds,
                reply,
            } => {
                let _ = reply.send(crate::handlers::claim_operation(
                    &mut conn,
                    operation_id,
                    lease_seconds,
                ));
            }
            DbCommand::UpdateOperationState {
                operation_id,
                expected_generation,
                new_state,
                result_json,
                error_json,
                reply,
            } => {
                let _ = reply.send(crate::handlers::update_operation_state(
                    &mut conn,
                    operation_id,
                    expected_generation,
                    new_state,
                    result_json.as_deref(),
                    error_json.as_deref(),
                ));
            }
            DbCommand::AppendAuditEvent {
                operation_id,
                batch_id,
                event_type,
                payload_json,
                reply,
            } => {
                let _ = reply.send(crate::handlers::append_audit_event(
                    &mut conn,
                    &hmac_key,
                    operation_id,
                    batch_id,
                    &event_type,
                    &payload_json,
                ));
            }
            DbCommand::VerifyAuditIntegrity { reply } => {
                let _ = reply.send(crate::handlers::verify_audit_integrity(
                    &mut conn, &hmac_key,
                ));
            }
            DbCommand::RecordBlobReference {
                project_id,
                digest,
                size_bytes,
                reply,
            } => {
                let _ = reply.send(crate::handlers::record_blob_reference(
                    &mut conn, project_id, &digest, size_bytes,
                ));
            }
            DbCommand::RecordMutationIntent {
                intent_id,
                batch_id,
                operation_id,
                payload_json,
                reply,
            } => {
                let _ = reply.send(crate::handlers::record_mutation_intent(
                    &mut conn,
                    &intent_id,
                    batch_id,
                    operation_id,
                    &payload_json,
                ));
            }
            DbCommand::CommitLinearizedBatch {
                intent_id,
                expected_parent_revision,
                blobs,
                changes,
                expected_generation,
                reply,
            } => {
                let _ = reply.send(crate::handlers::commit_linearized_batch(
                    &mut conn,
                    intent_id.as_deref(),
                    expected_parent_revision,
                    &blobs,
                    &changes,
                    expected_generation,
                ));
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
                let _ = reply.send(crate::handlers::create_batch_with_baseline(
                    &mut conn,
                    batch_id,
                    workspace_id,
                    project_id,
                    initial_state,
                    base_commit_hash.as_deref(),
                    &entries,
                ));
            }
            DbCommand::AdvanceDatabaseEpoch { nonce, reply } => {
                let _ = reply.send(crate::handlers::advance_database_epoch(&mut conn, &nonce));
            }
        }
    }
}
