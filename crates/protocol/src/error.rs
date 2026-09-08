use serde::{Deserialize, Serialize};
use thiserror::Error;

/// High-level categories for protocol errors according to Spec §21.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCategory {
    /// Validation error (bad arguments, illegal format).
    InvalidInput,
    /// Permission denied or missing capability token.
    PermissionDenied,
    /// Operation requires human approval before proceeding.
    ApprovalRequired,
    /// Optimistic concurrency or manifest conflict.
    Conflict,
    /// Quota exceeded (hard limit hit).
    QuotaExceeded,
    /// Transient platform or I/O failure (retryable).
    TransientFailure,
    /// Non-retryable platform or runtime failure.
    PermanentFailure,
    /// Inconsistent state requiring manual or guided recovery.
    RecoveryRequired,
    /// Internal unexpected error.
    Internal,
}

/// Structured error payload in the result envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("[{code}] {message}")]
pub struct ProtocolError {
    pub code: String,
    pub category: ErrorCategory,
    pub message: String,
    pub retryable: bool,
    pub state_changed: bool,
    pub approval_required: bool,
    pub recovery_hint: Option<String>,
    pub causal_operation_id: Option<String>,
}

impl ProtocolError {
    pub fn new(
        code: impl Into<String>,
        category: ErrorCategory,
        message: impl Into<String>,
    ) -> Self {
        let retryable = matches!(category, ErrorCategory::TransientFailure);
        let approval_required = matches!(category, ErrorCategory::ApprovalRequired);
        Self {
            code: code.into(),
            category,
            message: message.into(),
            retryable,
            state_changed: false,
            approval_required,
            recovery_hint: None,
            causal_operation_id: None,
        }
    }

    pub fn with_state_changed(mut self, changed: bool) -> Self {
        self.state_changed = changed;
        self
    }

    pub fn with_recovery_hint(mut self, hint: impl Into<String>) -> Self {
        self.recovery_hint = Some(hint.into());
        self
    }
}
