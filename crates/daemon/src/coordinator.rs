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
        db_path: &Path,
    ) -> Result<String, String> {
        let coordinator =
            publisher::PublishRecoveryCoordinator::new(workspace_root, self.state_writer.clone());
        let conn = rusqlite::Connection::open(db_path).map_err(|e| e.to_string())?;
        coordinator
            .reconcile_batch(&conn, batch_id)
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

/// Composition root: holds infra handles + the application use-case runtime.
pub struct DaemonCoordinator {
    state_writer: Arc<StateStoreWriter>,
    state_reader: state_store::StateStoreReader,
    runtime: Arc<ApplicationRuntime>,
    blob_dir: PathBuf,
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
        }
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
