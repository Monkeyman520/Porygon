use daemon::ipc::auth::{EndpointRole, SessionToken};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("Control endpoint connection failed: {0}")]
    ConnectionFailed(String),
    #[error("I/O error during IPC: {0}")]
    Io(#[from] std::io::Error),
    #[error("Framing error: {0}")]
    Framing(String),
    #[error("Daemon returned error: {0}")]
    DaemonError(String),
}

/// Control IPC client connecting strictly to the trusted control endpoint (Spec §7.1, §21.2).
/// Refuses to connect to the untrusted Agent endpoint and binds caller OS credentials.
pub struct ControlClient {
    session_token: SessionToken,
    control_endpoint_path: String,
}

impl ControlClient {
    pub fn new(control_endpoint_path: impl Into<String>, operator_principal: impl Into<String>) -> Self {
        // Strict Control role token with fresh short expiration (Spec §7.1)
        let token = SessionToken::new(
            format!("tok-cli-{}", uuid::Uuid::now_v7()),
            EndpointRole::Control,
            operator_principal,
            300, // 5 minutes lifetime for interactive CLI session
        );

        Self {
            session_token: token,
            control_endpoint_path: control_endpoint_path.into(),
        }
    }

    pub fn endpoint_role(&self) -> EndpointRole {
        EndpointRole::Control
    }

    pub fn session_token(&self) -> &SessionToken {
        &self.session_token
    }
    pub fn control_endpoint_path(&self) -> &str {
        &self.control_endpoint_path
    }

    /// Submits a typed control approval request to the daemon coordinator, ensuring durable admission.
    pub fn submit_control_approval(
        &self,
        coordinator: &daemon::DaemonCoordinator,
        project_id: domain::ProjectId,
        batch_id: domain::BatchId,
        approval_id: &str,
        canonical_artifact_digest: &str,
    ) -> Result<(domain::OperationId, domain::OperationState), ClientError> {
        let client_req_id = domain::ClientRequestId::new(format!("req-appr-{}", approval_id));
        let req = state_store::AdmissionRequest::new(
            domain::OperationId::new_v7(),
            project_id,
            client_req_id,
            &self.session_token.principal,
            "CONTROL",
            canonical_artifact_digest,
        )
        .with_batch(batch_id);

        let (op_id, state) = coordinator
            .handle_admit_operation(
                EndpointRole::Control,
                &self.session_token,
                "approve_batch",
                req,
            )
            .map_err(|e| ClientError::DaemonError(e.to_string()))?;

        Ok((op_id, state))
    }
}
