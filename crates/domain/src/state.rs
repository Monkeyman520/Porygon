use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error returned when an illegal state transition is attempted.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[error("illegal state transition from {from} to {to}: {reason}")]
pub struct IllegalTransitionError {
    pub from: String,
    pub to: String,
    pub reason: String,
}

/// Durable operation lifecycle state machine according to Spec §8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OperationState {
    Received,
    Validated,
    WaitingApproval,
    Queued,
    Claimed,
    Running,
    Verifying,
    Succeeded,
    Failed,
    CancelRequested,
    Cancelled,
    Unknown,
    RecoveryRequired,
}

impl OperationState {
    /// Returns true if this state is terminal (no further transitions permitted).
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    /// Transitions to the target state if valid according to the normative state diagram.
    pub fn transition_to(&self, target: Self) -> Result<Self, IllegalTransitionError> {
        let valid = match (self, target) {
            (Self::Received, Self::Validated) => true,
            (Self::Validated, Self::WaitingApproval) => true,
            (Self::Validated, Self::Queued) => true,
            (Self::WaitingApproval, Self::Queued) => true,
            (Self::Queued, Self::Claimed) => true,
            (Self::Queued, Self::Cancelled) => true,
            (Self::Claimed, Self::Running) => true,
            (Self::Running, Self::Verifying) => true,
            (Self::Running, Self::Succeeded) => true,
            (Self::Running, Self::Failed) => true,
            (Self::Running, Self::CancelRequested) => true,
            (Self::CancelRequested, Self::Verifying) => true,
            (Self::Verifying, Self::Succeeded) => true,
            (Self::Verifying, Self::Failed) => true,
            (Self::Verifying, Self::Unknown) => true,
            (Self::Unknown, Self::RecoveryRequired) => true,
            (Self::RecoveryRequired, Self::Succeeded) => true,
            (Self::RecoveryRequired, Self::Failed) => true,
            // Invalid transition
            _ => false,
        };

        if valid {
            Ok(target)
        } else {
            Err(IllegalTransitionError {
                from: format!("{self:?}"),
                to: format!("{target:?}"),
                reason: "state transition not permitted by lifecycle model".to_string(),
            })
        }
    }
}

/// Batch lifecycle state machine according to Spec §10.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BatchState {
    Open,
    Preparing,
    Sealed,
    Validating,
    WaitingApproval,
    Publishing,
    Published,
    AbortingQuota,
    AbortedQuota,
    Conflicted,
    RecoveryRequired,
}

impl BatchState {
    /// Returns true if this batch state is terminal.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Published | Self::AbortedQuota | Self::Conflicted
        )
    }

    /// Transitions to the target state if valid according to the normative state diagram.
    pub fn transition_to(&self, target: Self) -> Result<Self, IllegalTransitionError> {
        let valid = match (self, target) {
            (Self::Open, Self::Preparing) => true,
            (Self::Preparing, Self::Open) => true,
            (Self::Preparing, Self::Sealed) => true,
            (Self::Sealed, Self::Validating) => true,
            (Self::Validating, Self::WaitingApproval) => true,
            (Self::WaitingApproval, Self::Publishing) => true,
            (Self::Publishing, Self::Published) => true,
            // Quota abort paths
            (Self::Open, Self::AbortingQuota) => true,
            (Self::Preparing, Self::AbortingQuota) => true,
            (Self::Validating, Self::AbortingQuota) => true,
            (Self::Sealed, Self::AbortingQuota) => true,
            (Self::WaitingApproval, Self::AbortingQuota) => true,
            (Self::AbortingQuota, Self::AbortedQuota) => true,
            // Conflict paths
            (Self::Sealed, Self::Conflicted) => true,
            (Self::WaitingApproval, Self::Conflicted) => true,
            // Recovery path
            (Self::Publishing, Self::RecoveryRequired) => true,
            _ => false,
        };

        if valid {
            Ok(target)
        } else {
            Err(IllegalTransitionError {
                from: format!("{self:?}"),
                to: format!("{target:?}"),
                reason: "batch transition not permitted by lifecycle model".to_string(),
            })
        }
    }
}

/// Evaluated security grade for workspace isolation (Spec §9.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SecurityGrade {
    /// Strong writable confinement: Linux openat2 / Windows 11 24H2+ local NTFS/ReFS.
    StrongWritable,
    /// Read-only / visibly weaker compatibility mode.
    ReadOnlyCompat,
}
