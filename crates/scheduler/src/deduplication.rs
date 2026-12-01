use domain::{ClaimGeneration, OperationId, OperationState};
use state_store::{StateStoreError, StateStoreWriter};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SchedulerError {
    #[error("Store error: {0}")]
    Store(#[from] StateStoreError),
    #[error("Conflict: same client request submitted with different request payload")]
    Conflict,
    #[error("Fencing violation: worker generation mismatch")]
    FencingViolation,
}

/// Coordinates submission deduplication and worker generation fencing.
pub struct Scheduler {
    store: Arc<StateStoreWriter>,
}

impl Scheduler {
    pub fn new(store: StateStoreWriter) -> Self {
        Self {
            store: Arc::new(store),
        }
    }

    pub fn from_arc(store: Arc<StateStoreWriter>) -> Self {
        Self { store }
    }

    pub fn state_store(&self) -> &Arc<StateStoreWriter> {
        &self.store
    }
    /// Submits an operation using an AdmissionRequest. Returns the existing operation if deduplicated, or creates a new one.
    pub fn submit_operation(
        &self,
        request: state_store::AdmissionRequest,
    ) -> Result<(OperationId, OperationState), SchedulerError> {
        self.store.admit_operation(request).map_err(|e| match e {
            StateStoreError::DuplicateRequestConflict => SchedulerError::Conflict,
            other => SchedulerError::Store(other),
        })
    }

    /// Claims an operation for execution, advancing its monotonic claim generation.
    pub fn claim_operation(
        &self,
        operation_id: OperationId,
        lease_seconds: u64,
    ) -> Result<ClaimGeneration, SchedulerError> {
        self.store
            .claim_operation(operation_id, lease_seconds)
            .map_err(SchedulerError::Store)
    }

    /// Finishes or updates an operation conditionally on the active claim generation.
    pub fn update_operation(
        &self,
        operation_id: OperationId,
        expected_generation: ClaimGeneration,
        new_state: OperationState,
        result_json: Option<String>,
        error_json: Option<String>,
    ) -> Result<(), SchedulerError> {
        self.store
            .update_operation_state(
                operation_id,
                expected_generation,
                new_state,
                result_json,
                error_json,
            )
            .map_err(|e| match e {
                StateStoreError::FencingViolation { .. } => SchedulerError::FencingViolation,
                other => SchedulerError::Store(other),
            })
    }
}
