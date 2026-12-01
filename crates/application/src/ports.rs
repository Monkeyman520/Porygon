//! Application-layer ports implemented by infrastructure crates (KTD1).
//!
//! Domain stays pure. The daemon composition root wires concrete implementations
//! into [`crate::runtime::ApplicationRuntime`].

use domain::{
    BatchId, ClaimGeneration, ClientRequestId, OperationId, OperationState, ProjectId, WorkspaceId,
};
use project_registry::{RegisteredWorkspace, RegistryError};
use state_store::{
    AdmissionRequest, BatchRecord, OperationRecord, StateStoreError, StateStoreWriter,
    WorkspaceRecord,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Port for durable state mutations owned by the single SQLite writer actor.
pub trait DurableStatePort: Send + Sync {
    fn admit_operation(
        &self,
        request: AdmissionRequest,
    ) -> Result<(OperationId, OperationState), StateStoreError>;

    fn get_operation(
        &self,
        operation_id: OperationId,
    ) -> Result<Option<OperationRecord>, StateStoreError>;

    fn get_operation_by_client_request(
        &self,
        principal: &str,
        capability_audience: &str,
        project_id: ProjectId,
        client_request_id: &ClientRequestId,
    ) -> Result<Option<OperationRecord>, StateStoreError>;

    fn get_batch(&self, batch_id: BatchId) -> Result<Option<BatchRecord>, StateStoreError>;

    fn get_workspace(
        &self,
        workspace_id: WorkspaceId,
    ) -> Result<Option<WorkspaceRecord>, StateStoreError>;

    fn get_workspace_for_project(
        &self,
        project_id: ProjectId,
    ) -> Result<Option<WorkspaceRecord>, StateStoreError>;

    fn wal_checkpoint(&self) -> Result<(), StateStoreError>;

    /// SQLite file path (for external audit anchor placement).
    fn db_path(&self) -> PathBuf;

    fn check_integrity(&self) -> Result<String, StateStoreError>;

    fn get_database_epoch(&self) -> Result<(u64, String), StateStoreError>;

    fn get_latest_audit_checkpoint(&self) -> Result<(u64, String), StateStoreError>;

    fn get_stale_operations(
        &self,
        now_rfc3339: &str,
    ) -> Result<Vec<(OperationId, u64)>, StateStoreError>;

    fn update_operation_state(
        &self,
        operation_id: OperationId,
        expected_generation: ClaimGeneration,
        new_state: OperationState,
        result_json: Option<String>,
        error_json: Option<String>,
    ) -> Result<(), StateStoreError>;

    fn get_pending_publish_barriers(&self) -> Result<Vec<String>, StateStoreError>;
}

/// Port for encrypted content addressing, quota, and cross-store reconciliation.
pub trait ContentPort: Send + Sync {
    /// Blob store root directory.
    fn blob_root(&self) -> &Path;

    /// Removes dangling temporary blobs from interrupted writes (Spec §16.3).
    fn cleanup_dangling_temporaries(&self) -> Result<u64, ContentReconcileError>;
}

#[derive(Debug, thiserror::Error)]
pub enum ContentReconcileError {
    #[error("Content reconcile I/O: {0}")]
    Io(String),
    #[error("Content store error: {0}")]
    Store(String),
}

/// Port for post-crash publish recovery owned by the publisher (Spec §17.2, §24).
pub trait PublishRecoveryPort: Send + Sync {
    /// Recovers one batch journal. Returns a short outcome label (e.g. ROLLED_BACK).
    fn recover_batch(
        &self,
        batch_id: BatchId,
        workspace_root: &Path,
        db_path: &Path,
    ) -> Result<String, String>;
}

/// Port for project/workspace registration.
pub trait ProjectRegistryPort: Send + Sync {
    fn register_project(
        &self,
        project_name: String,
        workspace_path: PathBuf,
    ) -> Result<(ProjectId, RegisteredWorkspace), RegistryError>;
}

/// Adapter over `state_store::StateStoreWriter`.
pub struct StateStorePort {
    writer: Arc<StateStoreWriter>,
}

impl StateStorePort {
    pub fn new(writer: Arc<StateStoreWriter>) -> Self {
        Self { writer }
    }

    pub fn writer(&self) -> &Arc<StateStoreWriter> {
        &self.writer
    }
}

impl DurableStatePort for StateStorePort {
    fn admit_operation(
        &self,
        request: AdmissionRequest,
    ) -> Result<(OperationId, OperationState), StateStoreError> {
        self.writer.admit_operation(request)
    }

    fn get_operation(
        &self,
        operation_id: OperationId,
    ) -> Result<Option<OperationRecord>, StateStoreError> {
        self.writer.reader().get_operation(operation_id)
    }

    fn get_operation_by_client_request(
        &self,
        principal: &str,
        capability_audience: &str,
        project_id: ProjectId,
        client_request_id: &ClientRequestId,
    ) -> Result<Option<OperationRecord>, StateStoreError> {
        self.writer.reader().get_operation_by_client_request(
            principal,
            capability_audience,
            project_id,
            client_request_id,
        )
    }

    fn get_batch(&self, batch_id: BatchId) -> Result<Option<BatchRecord>, StateStoreError> {
        self.writer.reader().get_batch(batch_id)
    }

    fn get_workspace(
        &self,
        workspace_id: WorkspaceId,
    ) -> Result<Option<WorkspaceRecord>, StateStoreError> {
        self.writer.reader().get_workspace(workspace_id)
    }

    fn get_workspace_for_project(
        &self,
        project_id: ProjectId,
    ) -> Result<Option<WorkspaceRecord>, StateStoreError> {
        self.writer.reader().get_workspace_for_project(project_id)
    }

    fn wal_checkpoint(&self) -> Result<(), StateStoreError> {
        self.writer.wal_checkpoint()
    }

    fn db_path(&self) -> PathBuf {
        self.writer.reader().db_path().to_path_buf()
    }

    fn check_integrity(&self) -> Result<String, StateStoreError> {
        self.writer.reader().check_integrity()
    }

    fn get_database_epoch(&self) -> Result<(u64, String), StateStoreError> {
        self.writer.reader().get_database_epoch()
    }

    fn get_latest_audit_checkpoint(&self) -> Result<(u64, String), StateStoreError> {
        self.writer.reader().get_latest_audit_checkpoint()
    }

    fn get_stale_operations(
        &self,
        now_rfc3339: &str,
    ) -> Result<Vec<(OperationId, u64)>, StateStoreError> {
        self.writer.reader().get_stale_operations(now_rfc3339)
    }

    fn update_operation_state(
        &self,
        operation_id: OperationId,
        expected_generation: ClaimGeneration,
        new_state: OperationState,
        result_json: Option<String>,
        error_json: Option<String>,
    ) -> Result<(), StateStoreError> {
        self.writer.update_operation_state(
            operation_id,
            expected_generation,
            new_state,
            result_json,
            error_json,
        )
    }

    fn get_pending_publish_barriers(&self) -> Result<Vec<String>, StateStoreError> {
        self.writer.reader().get_pending_publish_barriers()
    }
}

/// Adapter over the content-store reconciler (blob root on disk).
pub struct ContentStorePort {
    blob_root: PathBuf,
}

impl ContentStorePort {
    pub fn new(blob_root: impl Into<PathBuf>) -> Self {
        Self {
            blob_root: blob_root.into(),
        }
    }
}

impl ContentPort for ContentStorePort {
    fn blob_root(&self) -> &Path {
        &self.blob_root
    }

    fn cleanup_dangling_temporaries(&self) -> Result<u64, ContentReconcileError> {
        content_store::Reconciler::cleanup_dangling_temporaries(&self.blob_root)
            .map_err(|e| ContentReconcileError::Store(e.to_string()))
    }
}

/// Adapter over `project_registry::ProjectRegistryService`.
pub struct ProjectRegistryPortImpl {
    writer: Arc<StateStoreWriter>,
}

impl ProjectRegistryPortImpl {
    pub fn new(writer: Arc<StateStoreWriter>) -> Self {
        Self { writer }
    }
}

impl ProjectRegistryPort for ProjectRegistryPortImpl {
    fn register_project(
        &self,
        project_name: String,
        workspace_path: PathBuf,
    ) -> Result<(ProjectId, RegisteredWorkspace), RegistryError> {
        project_registry::ProjectRegistryService::new(self.writer.clone())
            .register_project(project_name, workspace_path)
    }
}

/// Port for constrained Git inspection and mutation.
pub trait GitPort: Send + Sync {}

/// Port for trusted human approval decisions.
pub trait ApprovalPort: Send + Sync {}

/// Port for handle-relative filesystem confinement and security-grade probes.
pub trait PlatformFsPort: Send + Sync {}
