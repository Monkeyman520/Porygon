//! Cross-store use-case coordinator (KTD1).
//!
//! Owns admission, session issuance/verification, project registration, startup
//! reconciliation, and query use cases. Infrastructure ports are injected.

use crate::auth::{
    AuthError, EndpointRole, PeerIdentity, SessionIssuer, SessionToken, require_role_separation,
    verify_method_permission,
};
use crate::capacity::{ActivePermit, CapacityController, CapacityError};
use crate::locks::{LockError, ProjectLockManager};
use crate::ports::{
    ContentPort, ContentReconcileError, DurableStatePort, ProjectRegistryPort, PublishRecoveryPort,
};
use crate::shutdown::ShutdownController;
use domain::{BatchId, ClaimGeneration, ClientRequestId, OperationId, OperationState, ProjectId};
use project_registry::{RegisteredWorkspace, RegistryError};
use state_store::{AdmissionRequest, BatchRecord, OperationRecord, StateStoreError};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApplicationError {
    #[error("Daemon is shutting down: rejecting new operations")]
    ShuttingDown,
    #[error("Capacity error: {0}")]
    Capacity(#[from] CapacityError),
    #[error("Authentication error: {0}")]
    Auth(#[from] AuthError),
    #[error("Lock error: {0}")]
    Lock(#[from] LockError),
    #[error("Project not found: {0}")]
    ProjectNotFound(ProjectId),
    #[error("State store error: {0}")]
    StateStore(StateStoreError),
    #[error("Registry error: {0}")]
    Registry(#[from] RegistryError),
    #[error("Schema integrity violation: {0}")]
    SchemaIntegrity(String),
    #[error("Content reconcile error: {0}")]
    Content(#[from] ContentReconcileError),
    #[error("Audit anchor verification failed: {0}")]
    AuditAnchor(String),
}

impl From<StateStoreError> for ApplicationError {
    fn from(err: StateStoreError) -> Self {
        match err {
            StateStoreError::ProjectNotFound(id) => ApplicationError::ProjectNotFound(id),
            other => ApplicationError::StateStore(other),
        }
    }
}

/// Results of the complete startup reconciliation sequence (Spec §16.3, §23, §24).
#[derive(Debug, Clone, Default)]
pub struct StartupReconciliationSummary {
    pub stale_leases_reclaimed: usize,
    pub pending_batches_inspected: usize,
    pub unreferenced_blobs_cleaned: usize,
    pub temporary_blobs_cleaned: usize,
    pub publish_recovery_triggered: usize,
}

/// Use-case runtime coordinating durable state, capacity, sessions, and registration.
pub struct ApplicationRuntime {
    state: Arc<dyn DurableStatePort>,
    registry: Arc<dyn ProjectRegistryPort>,
    content: Arc<dyn ContentPort>,
    publish_recovery: Option<Arc<dyn PublishRecoveryPort>>,
    session_issuer: Arc<SessionIssuer>,
    capacity: CapacityController,
    shutdown: ShutdownController,
    locks: ProjectLockManager,
    active_permits: Arc<Mutex<HashMap<OperationId, ActivePermit>>>,
}

impl ApplicationRuntime {
    pub fn new(
        state: Arc<dyn DurableStatePort>,
        registry: Arc<dyn ProjectRegistryPort>,
        content: Arc<dyn ContentPort>,
        session_issuer: Arc<SessionIssuer>,
        agent_limit: usize,
        control_limit: usize,
    ) -> Self {
        Self {
            state,
            registry,
            content,
            publish_recovery: None,
            session_issuer,
            capacity: CapacityController::new(agent_limit, control_limit),
            shutdown: ShutdownController::new(),
            locks: ProjectLockManager::new(),
            active_permits: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Installs the publish-recovery port (publisher infrastructure).
    pub fn with_publish_recovery(mut self, port: Arc<dyn PublishRecoveryPort>) -> Self {
        self.publish_recovery = Some(port);
        self
    }

    pub fn session_issuer(&self) -> &Arc<SessionIssuer> {
        &self.session_issuer
    }

    pub fn shutdown_controller(&self) -> &ShutdownController {
        &self.shutdown
    }

    pub fn lock_manager(&self) -> &ProjectLockManager {
        &self.locks
    }

    pub fn capacity_controller(&self) -> &CapacityController {
        &self.capacity
    }

    /// Startup reconciliation (Spec §16.3, §23, §24).
    pub fn run_startup_sequence(&self) -> Result<StartupReconciliationSummary, ApplicationError> {
        self.run_startup_sequence_with_options(false)
    }

    /// Strict startup reconciliation for the runnable daemon lifecycle (Spec 0002 R1, E2E-3):
    /// rejects a missing `audit.anchor` when the database already contains audit events or epoch > 1.
    pub fn run_startup_sequence_strict(
        &self,
    ) -> Result<StartupReconciliationSummary, ApplicationError> {
        self.run_startup_sequence_with_options(true)
    }

    fn run_startup_sequence_with_options(
        &self,
        strict_audit_anchor: bool,
    ) -> Result<StartupReconciliationSummary, ApplicationError> {
        let mut summary = StartupReconciliationSummary::default();

        let integrity = self.state.check_integrity()?;
        if integrity != "ok" {
            return Err(ApplicationError::SchemaIntegrity(format!(
                "SQLite integrity check failed: {integrity}"
            )));
        }

        // External audit anchor — reject silent rollback before accepting mutations.
        {
            let (epoch, _nonce) = self.state.get_database_epoch()?;
            let (live_seq, live_hash) = self.state.get_latest_audit_checkpoint()?;
            let anchor = state_store::ExternalAuditAnchor::for_db_path(&self.state.db_path());
            let verify_res = if strict_audit_anchor {
                anchor.verify_live_tip_strict(live_seq, &live_hash, epoch)
            } else {
                anchor.verify_live_tip(live_seq, &live_hash, epoch)
            };
            verify_res.map_err(|e| ApplicationError::AuditAnchor(e.to_string()))?;
            anchor
                .store(&state_store::AuditAnchor {
                    sequence: live_seq,
                    hash: live_hash,
                    database_epoch: epoch,
                    updated_at: time::OffsetDateTime::now_utc()
                        .format(&time::format_description::well_known::Rfc3339)
                        .unwrap_or_default(),
                })
                .map_err(|e| ApplicationError::AuditAnchor(e.to_string()))?;
        }

        // Reclaim stale worker leases.
        let now = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        for (op_id, claim_gen) in self.state.get_stale_operations(&now)? {
            self.state.update_operation_state(
                op_id,
                ClaimGeneration::new(claim_gen),
                OperationState::RecoveryRequired,
                None,
                Some("{\"error\":\"Worker lease expired before completion\"}".to_string()),
            )?;
            self.release_operation_permit(&op_id);
            summary.stale_leases_reclaimed += 1;
        }

        // Cross-store content reconciliation.
        summary.temporary_blobs_cleaned = self.content.cleanup_dangling_temporaries()? as usize;

        // Publish recovery for pending journals — resolve each batch's actual workspace root from SQLite.
        if let Some(recovery) = &self.publish_recovery {
            let pending = self.state.get_pending_publish_barriers()?;
            summary.pending_batches_inspected = pending.len();
            let db_path = self.state.db_path();
            for batch_id_str in &pending {
                if let Ok(u) = uuid::Uuid::parse_str(batch_id_str) {
                    let batch_id = BatchId::from_uuid(u);
                    let workspace_root = match self.state.get_batch(batch_id)? {
                        Some(batch) => match self.state.get_workspace(batch.workspace_id)? {
                            Some(ws) => PathBuf::from(ws.canonical_root),
                            None => continue,
                        },
                        None => continue,
                    };
                    if recovery
                        .recover_batch(batch_id, &workspace_root, &db_path)
                        .is_ok()
                    {
                        summary.publish_recovery_triggered += 1;
                    }
                }
            }
        }

        Ok(summary)
    }

    pub fn issue_session(
        &self,
        role: EndpointRole,
        principal: impl Into<String>,
        peer: &PeerIdentity,
        endpoint_path: &str,
        ttl_seconds: u64,
    ) -> Result<SessionToken, AuthError> {
        self.session_issuer
            .issue(role, principal, peer, endpoint_path, ttl_seconds)
    }

    pub fn verify_session(
        &self,
        expected_role: EndpointRole,
        endpoint_path: &str,
        peer: &PeerIdentity,
        token: &SessionToken,
    ) -> Result<(), AuthError> {
        self.session_issuer
            .verify(expected_role, endpoint_path, peer, token)
    }

    pub fn register_project(
        &self,
        project_name: impl Into<String>,
        workspace_path: impl Into<PathBuf>,
    ) -> Result<(ProjectId, RegisteredWorkspace), ApplicationError> {
        Ok(self
            .registry
            .register_project(project_name.into(), workspace_path.into())?)
    }

    pub fn query_operation(
        &self,
        operation_id: OperationId,
    ) -> Result<Option<OperationRecord>, ApplicationError> {
        Ok(self.state.get_operation(operation_id)?)
    }

    pub fn query_operation_by_client_request(
        &self,
        principal: &str,
        capability_audience: &str,
        project_id: ProjectId,
        client_request_id: &ClientRequestId,
    ) -> Result<Option<OperationRecord>, ApplicationError> {
        Ok(self.state.get_operation_by_client_request(
            principal,
            capability_audience,
            project_id,
            client_request_id,
        )?)
    }

    pub fn query_batch(&self, batch_id: BatchId) -> Result<Option<BatchRecord>, ApplicationError> {
        Ok(self.state.get_batch(batch_id)?)
    }

    pub fn admit_operation(
        &self,
        endpoint_role: EndpointRole,
        token: &SessionToken,
        peer: &PeerIdentity,
        endpoint_path: &str,
        method_name: &str,
        request: AdmissionRequest,
    ) -> Result<(OperationId, OperationState), ApplicationError> {
        if self.shutdown.is_shutting_down() {
            return Err(ApplicationError::ShuttingDown);
        }

        self.verify_session(endpoint_role, endpoint_path, peer, token)?;
        verify_method_permission(endpoint_role, method_name)?;
        if endpoint_role == EndpointRole::Control {
            require_role_separation(peer)?;
        }

        let permit = match endpoint_role {
            EndpointRole::Agent => ActivePermit::Agent(self.capacity.acquire_agent_permit()?),
            EndpointRole::Control => ActivePermit::Control(self.capacity.acquire_control_permit()?),
        };

        let (op_id, state) = self.state.admit_operation(request)?;
        // Never hold a permit for an already-terminal deduplicated operation.
        let is_terminal = matches!(
            state,
            OperationState::Succeeded
                | OperationState::Failed
                | OperationState::Cancelled
                | OperationState::RecoveryRequired
        );
        if !is_terminal {
            self.active_permits.lock().unwrap().insert(op_id, permit);
        }
        Ok((op_id, state))
    }

    pub fn release_operation_permit(&self, operation_id: &OperationId) {
        self.active_permits.lock().unwrap().remove(operation_id);
    }

    pub fn release_all_permits(&self) {
        self.active_permits.lock().unwrap().clear();
    }

    pub fn flush_audit_anchor_and_checkpoint(&self) -> Result<(), ApplicationError> {
        let (epoch, _nonce) = self.state.get_database_epoch()?;
        let (live_seq, live_hash) = self.state.get_latest_audit_checkpoint()?;
        let anchor = state_store::ExternalAuditAnchor::for_db_path(&self.state.db_path());
        anchor
            .store(&state_store::AuditAnchor {
                sequence: live_seq,
                hash: live_hash,
                database_epoch: epoch,
                updated_at: time::OffsetDateTime::now_utc()
                    .format(&time::format_description::well_known::Rfc3339)
                    .unwrap_or_default(),
            })
            .map_err(|e| ApplicationError::AuditAnchor(e.to_string()))?;
        self.state.wal_checkpoint()?;
        Ok(())
    }

    pub fn trigger_graceful_shutdown(&self) {
        self.shutdown.trigger_shutdown();
        let mut attempts = 0;
        while (self.capacity.agent_active_count() > 0 || self.capacity.control_active_count() > 0)
            && attempts < 50
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
            attempts += 1;
        }
    }
}
