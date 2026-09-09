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
    /// Canonical database string representation matching SQLite CHECK constraints (Spec §8).
    pub const fn as_db_str(&self) -> &'static str {
        match self {
            Self::Received => "RECEIVED",
            Self::Validated => "VALIDATED",
            Self::WaitingApproval => "WAITING_APPROVAL",
            Self::Queued => "QUEUED",
            Self::Claimed => "CLAIMED",
            Self::Running => "RUNNING",
            Self::Verifying => "VERIFYING",
            Self::Succeeded => "SUCCEEDED",
            Self::Failed => "FAILED",
            Self::CancelRequested => "CANCEL_REQUESTED",
            Self::Cancelled => "CANCELLED",
            Self::Unknown => "UNKNOWN",
            Self::RecoveryRequired => "RECOVERY_REQUIRED",
        }
    }

    /// Returns true if this state is terminal (no further transitions permitted).
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    /// Transitions to the target state if valid according to the normative state diagram.
    pub fn transition_to(&self, target: Self) -> Result<Self, IllegalTransitionError> {
        let valid = matches!(
            (self, target),
            (Self::Received, Self::Validated)
                | (Self::Validated, Self::WaitingApproval)
                | (Self::Validated, Self::Queued)
                | (Self::WaitingApproval, Self::Queued)
                | (Self::Queued, Self::Claimed)
                | (Self::Queued, Self::Cancelled)
                | (Self::Claimed, Self::Running)
                | (Self::Claimed, Self::RecoveryRequired)
                | (Self::Claimed, Self::Failed)
                | (Self::Running, Self::Verifying)
                | (Self::Running, Self::RecoveryRequired)
                | (Self::Running, Self::Succeeded)
                | (Self::Running, Self::Failed)
                | (Self::Running, Self::CancelRequested)
                | (Self::CancelRequested, Self::Verifying)
                | (Self::Verifying, Self::Succeeded)
                | (Self::Verifying, Self::Failed)
                | (Self::Verifying, Self::Unknown)
                | (Self::Unknown, Self::RecoveryRequired)
                | (Self::RecoveryRequired, Self::Succeeded)
                | (Self::RecoveryRequired, Self::Failed)
        );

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
    /// Canonical database string representation matching SQLite CHECK constraints (Spec §10.1).
    pub const fn as_db_str(&self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::Preparing => "PREPARING",
            Self::Sealed => "SEALED",
            Self::Validating => "VALIDATING",
            Self::WaitingApproval => "WAITING_APPROVAL",
            Self::Publishing => "PUBLISHING",
            Self::Published => "PUBLISHED",
            Self::AbortingQuota => "ABORTING_QUOTA",
            Self::AbortedQuota => "ABORTED_QUOTA",
            Self::Conflicted => "CONFLICTED",
            Self::RecoveryRequired => "RECOVERY_REQUIRED",
        }
    }

    /// Returns true if this batch state is terminal.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Published | Self::AbortedQuota | Self::Conflicted
        )
    }

    /// Transitions to the target state if valid according to the normative state diagram.
    pub fn transition_to(&self, target: Self) -> Result<Self, IllegalTransitionError> {
        let valid = matches!(
            (self, target),
            (Self::Open, Self::Preparing)
                | (Self::Preparing, Self::Open)
                | (Self::Preparing, Self::Sealed)
                | (Self::Sealed, Self::Validating)
                | (Self::Validating, Self::WaitingApproval)
                | (Self::WaitingApproval, Self::Publishing)
                | (Self::Publishing, Self::Published)
                | (Self::Open, Self::AbortingQuota)
                | (Self::Preparing, Self::AbortingQuota)
                | (Self::Validating, Self::AbortingQuota)
                | (Self::Sealed, Self::AbortingQuota)
                | (Self::WaitingApproval, Self::AbortingQuota)
                | (Self::AbortingQuota, Self::AbortedQuota)
                | (Self::Sealed, Self::Conflicted)
                | (Self::WaitingApproval, Self::Conflicted)
                | (Self::Publishing, Self::RecoveryRequired)
        );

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
