use protocol::ErrorCategory;

/// Decision on whether an operation failure can be safely retried according to Spec §8.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryDecision {
    /// Safe to retry automatically with backoff.
    Retryable,
    /// Permanent failure; retry prohibited.
    NonRetryable,
    /// Uncertain outcome; enters manual or guided recovery.
    RequiresRecovery,
}

pub fn classify_retry(
    category: &ErrorCategory,
    is_read_only: bool,
    target_state_proven_unchanged: bool,
) -> RetryDecision {
    match category {
        // Permission denied, invalid input, conflicts, or quota rejections are NEVER retryable
        ErrorCategory::PermissionDenied
        | ErrorCategory::InvalidInput
        | ErrorCategory::Conflict
        | ErrorCategory::QuotaExceeded
        | ErrorCategory::PermanentFailure => RetryDecision::NonRetryable,

        ErrorCategory::ApprovalRequired => RetryDecision::NonRetryable,

        ErrorCategory::RecoveryRequired => RetryDecision::RequiresRecovery,

        ErrorCategory::TransientFailure => {
            if is_read_only || target_state_proven_unchanged {
                RetryDecision::Retryable
            } else {
                RetryDecision::RequiresRecovery
            }
        }

        ErrorCategory::Internal => RetryDecision::RequiresRecovery,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_retry_classification() {
        assert_eq!(
            classify_retry(&ErrorCategory::PermissionDenied, true, true),
            RetryDecision::NonRetryable
        );
        assert_eq!(
            classify_retry(&ErrorCategory::QuotaExceeded, false, false),
            RetryDecision::NonRetryable
        );
        assert_eq!(
            classify_retry(&ErrorCategory::TransientFailure, true, false),
            RetryDecision::Retryable
        );
        assert_eq!(
            classify_retry(&ErrorCategory::TransientFailure, false, true),
            RetryDecision::Retryable
        );
        assert_eq!(
            classify_retry(&ErrorCategory::TransientFailure, false, false),
            RetryDecision::RequiresRecovery
        );
    }
}
