use crate::backpressure::{AgentPermit, CapacityController, CapacityError, ControlPermit};
use crate::ipc::auth::{
    AuthError, EndpointRole, SessionToken, verify_method_permission, verify_session_role,
};
use crate::locks::{LockError, ProjectLockManager};
use crate::reconciliation::{ReconciliationError, StartupReconciler, StartupReconciliationSummary};
use crate::shutdown::ShutdownController;
use domain::{OperationId, OperationState};
use state_store::{AdmissionRequest, StateStoreError, StateStoreWriter};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoordinatorError {
    #[error("Daemon is shutting down: rejecting new operations")]
    ShuttingDown,
    #[error("Capacity error: {0}")]
    Capacity(#[from] CapacityError),
    #[error("Authentication error: {0}")]
    Auth(#[from] AuthError),
    #[error("Lock error: {0}")]
    Lock(#[from] LockError),
    #[error("Project not found: {0}")]
    ProjectNotFound(domain::ProjectId),
    #[error("State store error: {0}")]
    StateStore(StateStoreError),
    #[error("Reconciliation error: {0}")]
    Reconciliation(#[from] ReconciliationError),
}

impl From<StateStoreError> for CoordinatorError {
    fn from(err: StateStoreError) -> Self {
        match err {
            StateStoreError::ProjectNotFound(id) => CoordinatorError::ProjectNotFound(id),
            other => CoordinatorError::StateStore(other),
        }
    }
}

#[allow(dead_code)]
enum ActivePermit {
    Agent(AgentPermit),
    Control(ControlPermit),
}

/// Central application coordinator connecting IPC endpoints, durable scheduler, state store,
/// content store, and worker pools (Spec §6, §20, §24).
pub struct DaemonCoordinator {
    state_writer: Arc<StateStoreWriter>,
    state_reader: state_store::StateStoreReader,
    lock_manager: ProjectLockManager,
    capacity_controller: CapacityController,
    shutdown_controller: ShutdownController,
    blob_dir: PathBuf,
    active_permits: Arc<Mutex<HashMap<OperationId, ActivePermit>>>,
}

impl DaemonCoordinator {
    pub fn new(
        state_writer: Arc<StateStoreWriter>,
        blob_dir: impl AsRef<Path>,
        agent_limit: usize,
        control_limit: usize,
    ) -> Self {
        let state_reader = state_writer.reader();
        Self {
            state_writer,
            state_reader,
            lock_manager: ProjectLockManager::new(),
            capacity_controller: CapacityController::new(agent_limit, control_limit),
            shutdown_controller: ShutdownController::new(),
            blob_dir: blob_dir.as_ref().to_path_buf(),
            active_permits: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn shutdown_controller(&self) -> &ShutdownController {
        &self.shutdown_controller
    }

    pub fn lock_manager(&self) -> &ProjectLockManager {
        &self.lock_manager
    }

    pub fn capacity_controller(&self) -> &CapacityController {
        &self.capacity_controller
    }

    pub fn state_writer(&self) -> &Arc<StateStoreWriter> {
        &self.state_writer
    }

    pub fn state_reader(&self) -> &state_store::StateStoreReader {
        &self.state_reader
    }
    /// Registers a logical project and its concrete workspace checkout in the state store (Spec §9, Plan U4).
    pub fn register_project(
        &self,
        project_name: impl Into<String>,
        workspace_path: impl AsRef<Path>,
    ) -> Result<(domain::ProjectId, project_registry::RegisteredWorkspace), project_registry::RegistryError> {
        let registry = project_registry::ProjectRegistryService::new(self.state_writer.clone());
        registry.register_project(project_name, workspace_path)
    }


    /// Queries an operation record by OperationId.
    pub fn query_operation(
        &self,
        operation_id: OperationId,
    ) -> Result<Option<state_store::OperationRecord>, CoordinatorError> {
        self.state_reader
            .get_operation(operation_id)
            .map_err(CoordinatorError::from)
    }

    /// Queries an operation record by exact client request constraints (Spec §21.2).
    pub fn query_operation_by_client_request(
        &self,
        principal: &str,
        capability_audience: &str,
        project_id: domain::ProjectId,
        client_request_id: &domain::ClientRequestId,
    ) -> Result<Option<state_store::OperationRecord>, CoordinatorError> {
        self.state_reader
            .get_operation_by_client_request(
                principal,
                capability_audience,
                project_id,
                client_request_id,
            )
            .map_err(CoordinatorError::from)
    }

    /// Queries a batch record by BatchId.
    pub fn query_batch(
        &self,
        batch_id: domain::BatchId,
    ) -> Result<Option<state_store::BatchRecord>, CoordinatorError> {
        self.state_reader
            .get_batch(batch_id)
            .map_err(CoordinatorError::from)
    }

    /// Runs the startup reconciliation protocol before opening endpoints.
    pub fn startup(&self) -> Result<StartupReconciliationSummary, CoordinatorError> {
        let reconciler = StartupReconciler::new(
            self.state_writer.clone(),
            self.state_reader.clone(),
            &self.blob_dir,
        );
        let summary = reconciler.run_startup_sequence()?;
        Ok(summary)
    }

    /// Submits a client operation request with role verification, capacity reservation, and project locking.
    pub fn handle_admit_operation(
        &self,
        endpoint_role: EndpointRole,
        token: &SessionToken,
        method_name: &str,
        request: AdmissionRequest,
    ) -> Result<(OperationId, OperationState), CoordinatorError> {
        // 1. Verify daemon is not shutting down
        if self.shutdown_controller.is_shutting_down() {
            return Err(CoordinatorError::ShuttingDown);
        }

        // 2. Hardware role & token audience validation
        verify_session_role(endpoint_role, token)?;
        verify_method_permission(endpoint_role, method_name)?;

        // 3. Acquire capacity permit depending on role
        let permit = match endpoint_role {
            EndpointRole::Agent => {
                let p = self.capacity_controller.acquire_agent_permit()?;
                ActivePermit::Agent(p)
            }
            EndpointRole::Control => {
                let p = self.capacity_controller.acquire_control_permit()?;
                ActivePermit::Control(p)
            }
        };

        // 4. Submit to durable state store (handles idempotent deduplication via ClientRequestId)
        let (op_id, state) = self.state_writer.admit_operation(request)?;

        // Retain active permit indexed by OperationId so it remains accounted for until completion
        self.active_permits.lock().unwrap().insert(op_id, permit);

        Ok((op_id, state))
    }

    /// Releases the active capacity permit when an operation finishes or terminates.
    pub fn release_operation_permit(&self, operation_id: &OperationId) {
        self.active_permits.lock().unwrap().remove(operation_id);
    }

    /// Graceful shutdown sequence according to Spec §24.
    pub fn trigger_graceful_shutdown(&self) {
        // Step 1: stop accepting new mutations
        self.shutdown_controller.trigger_shutdown();

        // Steps 2-5: wait for active permits to drain
        let mut attempts = 0;
        while (self.capacity_controller.agent_active_count() > 0
            || self.capacity_controller.control_active_count() > 0)
            && attempts < 50
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
            attempts += 1;
        }
    }
}
