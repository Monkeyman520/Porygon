//! Daemon composition root: wires infrastructure ports into the application runtime
//! and hosts transport (IPC listeners). Use-case logic lives in `application` (KTD1).

use application::{
    ApplicationError, ApplicationRuntime, AuthError, BatchId, CapacityController, ClientRequestId,
    ContentStorePort, EndpointRole, OperationId, OperationState, PeerIdentity, ProjectId,
    ProjectLockManager, ProjectRegistryPortImpl, PublishRecoveryPort, SessionIssuer, SessionToken,
    ShutdownController, StartupReconciliationSummary, StateStorePort,
};
use project_registry::{RegisteredWorkspace, RegistryError};
use state_store::{
    AdmissionRequest, BatchRecord, OperationRecord, StateStoreError, StateStoreWriter,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

/// Adapter: publisher recovery port over workspace root + SQLite path.
pub struct PublisherRecoveryPort {
    state_writer: Arc<StateStoreWriter>,
}

impl PublisherRecoveryPort {
    pub fn new(state_writer: Arc<StateStoreWriter>) -> Self {
        Self { state_writer }
    }
}

impl PublishRecoveryPort for PublisherRecoveryPort {
    fn recover_batch(
        &self,
        batch_id: BatchId,
        workspace_root: &Path,
        _db_path: &Path,
    ) -> Result<String, String> {
        let coordinator =
            publisher::PublishRecoveryCoordinator::new(workspace_root, self.state_writer.clone());
        coordinator
            .reconcile_batch_durable(batch_id)
            .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Error)]
pub enum CoordinatorError {
    #[error("Daemon is shutting down: rejecting new operations")]
    ShuttingDown,
    #[error("Capacity error: {0}")]
    Capacity(#[from] application::CapacityError),
    #[error("Authentication error: {0}")]
    Auth(#[from] AuthError),
    #[error("Lock error: {0}")]
    Lock(#[from] application::LockError),
    #[error("Project not found: {0}")]
    ProjectNotFound(ProjectId),
    #[error("State store error: {0}")]
    StateStore(StateStoreError),
    #[error("Application error: {0}")]
    Application(ApplicationError),
}

impl From<ApplicationError> for CoordinatorError {
    fn from(err: ApplicationError) -> Self {
        match err {
            ApplicationError::ShuttingDown => CoordinatorError::ShuttingDown,
            ApplicationError::Capacity(e) => CoordinatorError::Capacity(e),
            ApplicationError::Auth(e) => CoordinatorError::Auth(e),
            ApplicationError::Lock(e) => CoordinatorError::Lock(e),
            ApplicationError::ProjectNotFound(id) => CoordinatorError::ProjectNotFound(id),
            ApplicationError::StateStore(e) => CoordinatorError::from(e),
            other => CoordinatorError::Application(other),
        }
    }
}

impl From<StateStoreError> for CoordinatorError {
    fn from(err: StateStoreError) -> Self {
        match err {
            StateStoreError::ProjectNotFound(id) => CoordinatorError::ProjectNotFound(id),
            other => CoordinatorError::StateStore(other),
        }
    }
}

/// Summary returned by user-directed safe GC (`run_gc`, Spec §19).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GcSummary {
    pub temp_blobs_cleaned: u64,
    pub unreferenced_blobs_removed: u64,
    pub reclaimed_bytes: u64,
    pub remaining_blobs: u64,
    pub remaining_bytes: u64,
}

/// Composition root: holds infra handles + the application use-case runtime.
pub struct DaemonCoordinator {
    state_writer: Arc<StateStoreWriter>,
    state_reader: state_store::StateStoreReader,
    runtime: Arc<ApplicationRuntime>,
    blob_dir: PathBuf,
    blob_store: Option<Arc<content_store::BlobStore>>,
    key_provider: Arc<dyn domain::KeyProvider>,
    audit_hmac_key: Vec<u8>,
    quota_limit_bytes: u64,
    backup_scratch_dir: PathBuf,
    worker_queue_enabled: std::sync::atomic::AtomicBool,
}

impl DaemonCoordinator {
    pub fn new(
        state_writer: Arc<StateStoreWriter>,
        blob_dir: impl AsRef<Path>,
        agent_limit: usize,
        control_limit: usize,
    ) -> Self {
        Self::with_session_issuer(
            state_writer,
            blob_dir,
            agent_limit,
            control_limit,
            Arc::new(SessionIssuer::from_random()),
        )
    }

    pub fn with_session_issuer(
        state_writer: Arc<StateStoreWriter>,
        blob_dir: impl AsRef<Path>,
        agent_limit: usize,
        control_limit: usize,
        session_issuer: Arc<SessionIssuer>,
    ) -> Self {
        let state_reader = state_writer.reader();
        let blob_dir = blob_dir.as_ref().to_path_buf();
        let backup_scratch_dir = blob_dir.join("publish_scratch");
        let state_port = Arc::new(StateStorePort::new(state_writer.clone()));
        let registry_port = Arc::new(ProjectRegistryPortImpl::new(state_writer.clone()));
        let content_port = Arc::new(ContentStorePort::new(blob_dir.clone()));
        let recovery_port = Arc::new(PublisherRecoveryPort::new(state_writer.clone()));
        let runtime = Arc::new(
            ApplicationRuntime::new(
                state_port,
                registry_port,
                content_port,
                session_issuer,
                agent_limit,
                control_limit,
            )
            .with_publish_recovery(recovery_port),
        );
        Self {
            state_writer,
            state_reader,
            runtime,
            blob_dir,
            blob_store: None,
            key_provider: Arc::new(platform_fs::SeedKeyProvider::new([0x42; 32])),
            audit_hmac_key: vec![0x42; 32],
            quota_limit_bytes: 10 * 1024 * 1024 * 1024,
            backup_scratch_dir,
            worker_queue_enabled: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Configures the daemon's persisted audit HMAC key (used for backup verification/signing).
    pub fn with_audit_hmac_key(mut self, hmac_key: Vec<u8>) -> Self {
        self.audit_hmac_key = hmac_key;
        self
    }

    /// Configures the daemon's storage quota limit (for `storage_status` reporting).
    pub fn with_quota_limit_bytes(mut self, quota_limit_bytes: u64) -> Self {
        self.quota_limit_bytes = quota_limit_bytes;
        self
    }

    pub fn audit_hmac_key(&self) -> &[u8] {
        &self.audit_hmac_key
    }

    pub fn backup_signing_key(&self) -> Vec<u8> {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(b"porygon-backup-signing-key-v1:");
        h.update(&self.audit_hmac_key);
        h.finalize().to_vec()
    }

    pub fn quota_limit_bytes(&self) -> u64 {
        self.quota_limit_bytes
    }

    /// Executes user-directed safe GC (Spec §19): removes dangling temporary blobs and
    /// unreferenced blob objects while strictly preserving every blob referenced by
    /// `baseline_entries`, `change_blobs`, or `publish_journal`.
    pub fn run_safe_gc(&self) -> Result<GcSummary, String> {
        let temp_blobs_cleaned =
            content_store::Reconciler::cleanup_dangling_temporaries(&self.blob_dir)
                .map_err(|e| format!("GC temp cleanup failed: {e}"))?;

        let referenced = self
            .state_reader
            .get_all_referenced_blob_digests()
            .map_err(|e| format!("GC reference scan failed: {e}"))?;
        let all_blobs = self
            .state_reader
            .list_all_blob_references()
            .map_err(|e| format!("GC blob table scan failed: {e}"))?;

        let mut removed = 0u64;
        let mut reclaimed_bytes = 0u64;

        for (project_id, digest, size_bytes) in all_blobs {
            if referenced.contains(&digest) {
                continue;
            }
            // Remove physical blob file if present, then delete SQLite accounting row.
            if digest.len() >= 2 {
                let candidate = self
                    .blob_dir
                    .join(project_id.to_string())
                    .join(&digest[..2])
                    .join(format!("{digest}.blob"));
                if candidate.exists() {
                    let _ = std::fs::remove_file(&candidate);
                }
            }
            if self
                .state_writer
                .delete_blob_reference(project_id, &digest)
                .is_ok()
            {
                removed += 1;
                reclaimed_bytes += size_bytes;
            }
        }

        let summary = self
            .state_reader
            .get_storage_summary()
            .map_err(|e| format!("GC summary query failed: {e}"))?;

        let _ = self.state_writer.append_audit_event(
            None,
            None,
            "GC_EXECUTED",
            serde_json::json!({
                "temp_blobs_cleaned": temp_blobs_cleaned,
                "unreferenced_blobs_removed": removed,
                "reclaimed_bytes": reclaimed_bytes,
                "remaining_blobs": summary.blob_count,
                "remaining_bytes": summary.total_bytes,
            })
            .to_string(),
        );

        Ok(GcSummary {
            temp_blobs_cleaned,
            unreferenced_blobs_removed: removed,
            reclaimed_bytes,
            remaining_blobs: summary.blob_count,
            remaining_bytes: summary.total_bytes,
        })
    }

    /// Installs the configured encrypted `BlobStore`, `KeyProvider`, and publish scratch dir.
    pub fn with_execution_services(
        mut self,
        blob_store: Arc<content_store::BlobStore>,
        key_provider: Arc<dyn domain::KeyProvider>,
        backup_scratch_dir: impl Into<PathBuf>,
    ) -> Self {
        self.blob_store = Some(blob_store);
        self.key_provider = key_provider;
        self.backup_scratch_dir = backup_scratch_dir.into();
        self
    }

    pub fn blob_store(&self) -> Option<&Arc<content_store::BlobStore>> {
        self.blob_store.as_ref()
    }

    pub fn key_provider(&self) -> &Arc<dyn domain::KeyProvider> {
        &self.key_provider
    }

    pub fn backup_scratch_dir(&self) -> &Path {
        &self.backup_scratch_dir
    }

    /// Spawns the fenced background worker loop (`T0025`) bound to this coordinator's
    /// state store, blob store, key provider, and permit release hook.
    pub fn spawn_worker_loop(
        self: &Arc<Self>,
        config: scheduler::WorkerConfig,
    ) -> Result<scheduler::WorkerHandle, CoordinatorError> {
        let blob_store = self.blob_store.clone().ok_or_else(|| {
            CoordinatorError::Application(ApplicationError::SchemaIntegrity(
                "BlobStore must be configured before starting worker loop".to_string(),
            ))
        })?;
        self.set_worker_queue_enabled(true);
        let executor = Arc::new(crate::executor::DaemonToolExecutor::new(
            self.state_writer.clone(),
            blob_store,
            self.key_provider.clone(),
            self.backup_scratch_dir.clone(),
        ));
        let coord_ref = Arc::clone(self);
        let on_complete: Arc<dyn Fn(&OperationId) + Send + Sync> = Arc::new(move |op_id| {
            coord_ref.release_operation_permit(op_id);
        });
        Ok(scheduler::WorkerLoop::spawn(
            self.state_writer.clone(),
            executor,
            on_complete,
            config,
        ))
    }

    /// Enables admitting incoming operations directly into `QUEUED` for background worker execution.
    pub fn with_worker_queue_enabled(self, enabled: bool) -> Self {
        self.worker_queue_enabled
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
        self
    }

    pub fn set_worker_queue_enabled(&self, enabled: bool) {
        self.worker_queue_enabled
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn worker_queue_enabled(&self) -> bool {
        self.worker_queue_enabled
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn runtime(&self) -> &Arc<ApplicationRuntime> {
        &self.runtime
    }

    pub fn session_issuer(&self) -> &Arc<SessionIssuer> {
        self.runtime.session_issuer()
    }

    pub fn issue_session(
        &self,
        role: EndpointRole,
        principal: impl Into<String>,
        peer: &PeerIdentity,
        endpoint_path: &str,
        ttl_seconds: u64,
    ) -> Result<SessionToken, AuthError> {
        self.runtime
            .issue_session(role, principal, peer, endpoint_path, ttl_seconds)
    }

    pub fn verify_session(
        &self,
        expected_role: EndpointRole,
        endpoint_path: &str,
        peer: &PeerIdentity,
        token: &SessionToken,
    ) -> Result<(), AuthError> {
        self.runtime
            .verify_session(expected_role, endpoint_path, peer, token)
    }

    pub fn shutdown_controller(&self) -> &ShutdownController {
        self.runtime.shutdown_controller()
    }

    pub fn lock_manager(&self) -> &ProjectLockManager {
        self.runtime.lock_manager()
    }

    pub fn capacity_controller(&self) -> &CapacityController {
        self.runtime.capacity_controller()
    }

    pub fn state_writer(&self) -> &Arc<StateStoreWriter> {
        &self.state_writer
    }

    pub fn state_reader(&self) -> &state_store::StateStoreReader {
        &self.state_reader
    }

    pub fn blob_dir(&self) -> &Path {
        &self.blob_dir
    }

    pub fn register_project(
        &self,
        project_name: impl Into<String>,
        workspace_path: impl AsRef<Path>,
    ) -> Result<(ProjectId, RegisteredWorkspace), RegistryError> {
        self.runtime
            .register_project(project_name, workspace_path.as_ref().to_path_buf())
            .map_err(|e| match e {
                ApplicationError::Registry(re) => re,
                other => RegistryError::InvalidPath(other.to_string()),
            })
    }

    pub fn query_operation(
        &self,
        operation_id: OperationId,
    ) -> Result<Option<OperationRecord>, CoordinatorError> {
        Ok(self.runtime.query_operation(operation_id)?)
    }

    pub fn query_operation_by_client_request(
        &self,
        principal: &str,
        capability_audience: &str,
        project_id: ProjectId,
        client_request_id: &ClientRequestId,
    ) -> Result<Option<OperationRecord>, CoordinatorError> {
        Ok(self.runtime.query_operation_by_client_request(
            principal,
            capability_audience,
            project_id,
            client_request_id,
        )?)
    }

    pub fn query_batch(&self, batch_id: BatchId) -> Result<Option<BatchRecord>, CoordinatorError> {
        Ok(self.runtime.query_batch(batch_id)?)
    }

    /// Startup reconciliation is an application use case (KTD1); daemon only wires ports.
    pub fn startup(&self) -> Result<StartupReconciliationSummary, CoordinatorError> {
        Ok(self.runtime.run_startup_sequence()?)
    }

    /// Strict startup reconciliation for the runnable daemon lifecycle (Spec 0002 R1, E2E-3).
    pub fn startup_strict(&self) -> Result<StartupReconciliationSummary, CoordinatorError> {
        Ok(self.runtime.run_startup_sequence_strict()?)
    }

    pub fn flush_audit_anchor_and_checkpoint(&self) -> Result<(), CoordinatorError> {
        Ok(self.runtime.flush_audit_anchor_and_checkpoint()?)
    }

    pub fn handle_admit_operation(
        &self,
        endpoint_role: EndpointRole,
        token: &SessionToken,
        peer: &PeerIdentity,
        endpoint_path: &str,
        method_name: &str,
        request: AdmissionRequest,
    ) -> Result<(OperationId, OperationState), CoordinatorError> {
        Ok(self.runtime.admit_operation(
            endpoint_role,
            token,
            peer,
            endpoint_path,
            method_name,
            request,
        )?)
    }

    pub fn release_operation_permit(&self, operation_id: &OperationId) {
        self.runtime.release_operation_permit(operation_id);
    }

    pub fn trigger_graceful_shutdown(&self) {
        self.runtime.trigger_graceful_shutdown();
    }
}
