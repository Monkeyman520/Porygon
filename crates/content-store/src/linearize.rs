use crate::blob::{BlobStore, BlobStoreError};
use domain::{BatchId, ChangeBlob, ChangeBlobId, OperationId, ProjectId};
use state_store::{StateStoreError, StateStoreWriter};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LinearizationError {
    #[error("Blob store error: {0}")]
    Blob(#[from] BlobStoreError),
    #[error("State store error: {0}")]
    State(#[from] StateStoreError),
    #[error("Missing uncommitted blob: {0}")]
    MissingBlob(String),
}

/// Prepared file mutation artifact awaiting atomic commit (KTD4, Spec §11.3, §16.3).
#[derive(Debug, Clone)]
pub struct PreparedMutation {
    pub change: ChangeBlob,
    pub key: Vec<u8>,
    pub before_bytes: Option<Vec<u8>>,
    pub after_bytes: Option<Vec<u8>>,
    pub patch_bytes: Option<Vec<u8>>,
}

/// Fault injection hook point for testing process crash boundaries (Spec §26).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultInjectionPoint {
    None,
    /// Crash immediately after durable mutation intent is persisted, before any blob write.
    CrashAfterIntent,
    /// Crash after encrypted temp blobs are written, before finalize/rename.
    CrashAfterTempWrite,
    /// Crash after all physical files are finalized, right before SQLite linearization.
    CrashBeforeSqliteCommit,
    /// Crash immediately after the SQLite linearization transaction commits.
    CrashAfterSqliteCommit,
}

/// Coordinates multi-file intent and atomic linearization point commits across physical disk and SQLite.
pub struct CrossStoreCoordinator {
    blob_store: Arc<BlobStore>,
    state_store: Arc<StateStoreWriter>,
    fault_point: FaultInjectionPoint,
}

impl CrossStoreCoordinator {
    pub fn new(blob_store: Arc<BlobStore>, state_store: Arc<StateStoreWriter>) -> Self {
        Self {
            blob_store,
            state_store,
            fault_point: FaultInjectionPoint::None,
        }
    }

    pub fn with_fault_injection(mut self, fault: FaultInjectionPoint) -> Self {
        self.fault_point = fault;
        self
    }

    /// Single blob commit helper charged to an explicit owning batch.
    pub fn commit_blob_linearized(
        &self,
        project_id: ProjectId,
        owning_batch: BatchId,
        key: &[u8],
        plaintext: &[u8],
    ) -> Result<domain::BlobDigest, LinearizationError> {
        let size = plaintext.len() as u64;
        let digest = self
            .blob_store
            .put_blob(project_id, owning_batch, key, plaintext)?;
        self.state_store
            .record_blob_reference(project_id, &digest, size)?;
        Ok(digest)
    }

    /// Multi-file atomic batch-head mutation commit (KTD4, Spec §11.3):
    /// 1. Persists durable mutation intent in SQLite before touching physical disk.
    /// 2. Prepares and writes all encrypted blobs on physical disk (before, after, patch) and flushes them.
    /// 3. If FaultInjectionPoint::CrashBeforeSqliteCommit is set, terminates process immediately.
    /// 4. Collects all blob metadata and ChangeBlobs into a single transaction payload.
    /// 5. Executes ONE atomic SQLite transaction committing all blob references, ChangeBlobs, and marking intent COMMITTED.
    pub fn commit_prepared_mutations(
        &self,
        batch_id: BatchId,
        operation_id: OperationId,
        expected_parent_revision: Option<u64>,
        mutations: &[PreparedMutation],
    ) -> Result<Vec<ChangeBlobId>, LinearizationError> {
        self.commit_prepared_mutations_fenced(
            batch_id,
            operation_id,
            expected_parent_revision,
            mutations,
            None,
        )
    }

    /// Same as commit_prepared_mutations, with optional worker fencing on the owning operation.
    pub fn commit_prepared_mutations_fenced(
        &self,
        batch_id: BatchId,
        operation_id: OperationId,
        expected_parent_revision: Option<u64>,
        mutations: &[PreparedMutation],
        expected_generation: Option<u64>,
    ) -> Result<Vec<ChangeBlobId>, LinearizationError> {
        let intent_id = format!("intent-{}", uuid::Uuid::now_v7());
        let intent_payload = serde_json::json!({
            "mutation_count": mutations.len(),
            "paths": mutations.iter().map(|m| m.change.original_path.to_string_lossy()).collect::<Vec<_>>()
        });

        // Step 1: Persist durable intent in SQLite first (state = PREPARING)
        self.state_store.record_mutation_intent(
            &intent_id,
            batch_id,
            operation_id,
            intent_payload.to_string(),
        )?;

        let mut blob_refs = Vec::new();
        let mut changes = Vec::with_capacity(mutations.len());

        // Step 2: Finalize all participating physical blobs (before, after, patch) and bind digests to ChangeBlob
        for m in mutations {
            let mut change = m.change.clone();

            if let Some(before) = &m.before_bytes {
                let digest =
                    self.blob_store
                        .put_blob(m.change.project_id, batch_id, &m.key, before)?;
                blob_refs.push((
                    m.change.project_id,
                    digest.as_str().to_string(),
                    before.len() as u64,
                ));
                change.before_blob = Some(digest);
            }
            if let Some(after) = &m.after_bytes {
                let digest =
                    self.blob_store
                        .put_blob(m.change.project_id, batch_id, &m.key, after)?;
                blob_refs.push((
                    m.change.project_id,
                    digest.as_str().to_string(),
                    after.len() as u64,
                ));
                change.after_blob = Some(digest);
            }
            if let Some(patch) = &m.patch_bytes {
                let digest =
                    self.blob_store
                        .put_blob(m.change.project_id, batch_id, &m.key, patch)?;
                blob_refs.push((
                    m.change.project_id,
                    digest.as_str().to_string(),
                    patch.len() as u64,
                ));
                change.patch_blob = Some(digest);
            }
            changes.push(change);
        }
        // Step 3: Inject process crash if configured, right before SQLite atomic transaction
        if self.fault_point == FaultInjectionPoint::CrashBeforeSqliteCommit {
            std::process::exit(99);
        }

        // Step 4 & 5: Commit all references and mark intent COMMITTED in ONE atomic SQLite transaction
        // Step 4 & 5: Commit all references and mark intent COMMITTED with CAS head advancement in ONE atomic SQLite transaction
        self.state_store.commit_linearized_batch(
            Some(intent_id),
            expected_parent_revision,
            blob_refs,
            changes,
            expected_generation.map(|g| (operation_id, g)),
        )?;
        let committed_ids = mutations.iter().map(|m| m.change.change_id).collect();
        Ok(committed_ids)
    }
}
