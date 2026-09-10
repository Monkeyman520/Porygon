use domain::{
    BatchState, IllegalTransitionError, OperationState, UnknownBatchStateError,
    UnknownOperationStateError,
};

#[test]
fn test_operation_state_transitions() {
    let mut op = OperationState::Received;

    // Normal happy path
    op = op.transition_to(OperationState::Validated).unwrap();
    assert_eq!(op, OperationState::Validated);

    op = op.transition_to(OperationState::Queued).unwrap();
    assert_eq!(op, OperationState::Queued);

    op = op.transition_to(OperationState::Claimed).unwrap();
    assert_eq!(op, OperationState::Claimed);

    op = op.transition_to(OperationState::Running).unwrap();
    assert_eq!(op, OperationState::Running);

    op = op.transition_to(OperationState::Verifying).unwrap();
    assert_eq!(op, OperationState::Verifying);

    op = op.transition_to(OperationState::Succeeded).unwrap();
    assert_eq!(op, OperationState::Succeeded);
    assert!(op.is_terminal());

    // From terminal state, any transition must fail
    let err = op.transition_to(OperationState::Running).unwrap_err();
    assert!(matches!(err, IllegalTransitionError { .. }));
}

#[test]
fn test_operation_illegal_transition_leaves_state_unchanged() {
    let op = OperationState::Received;
    // Illegal direct jump from Received to Running
    let res = op.transition_to(OperationState::Running);
    assert!(res.is_err());
    assert_eq!(op, OperationState::Received);
}

#[test]
fn test_batch_lifecycle_and_quota_abort() {
    let mut batch = BatchState::Open;

    batch = batch.transition_to(BatchState::Preparing).unwrap();
    assert_eq!(batch, BatchState::Preparing);

    // Quota rejection during preparing
    batch = batch.transition_to(BatchState::AbortingQuota).unwrap();
    assert_eq!(batch, BatchState::AbortingQuota);

    batch = batch.transition_to(BatchState::AbortedQuota).unwrap();
    assert_eq!(batch, BatchState::AbortedQuota);
    assert!(batch.is_terminal());

    // Cannot transition out of terminal AbortedQuota
    assert!(batch.transition_to(BatchState::Open).is_err());
}

#[test]
fn test_batch_conflict_resolution() {
    let mut batch = BatchState::Open;
    batch = batch.transition_to(BatchState::Preparing).unwrap();
    batch = batch.transition_to(BatchState::Sealed).unwrap();

    // Conflict discovered after sealing
    batch = batch.transition_to(BatchState::Conflicted).unwrap();
    assert_eq!(batch, BatchState::Conflicted);
    assert!(batch.is_terminal());
}

#[test]
fn test_operation_state_from_db_str_roundtrip_and_unknown_error() {
    let all_states = [
        OperationState::Received,
        OperationState::Validated,
        OperationState::WaitingApproval,
        OperationState::Queued,
        OperationState::Claimed,
        OperationState::Running,
        OperationState::Verifying,
        OperationState::Succeeded,
        OperationState::Failed,
        OperationState::CancelRequested,
        OperationState::Cancelled,
        OperationState::Unknown,
        OperationState::RecoveryRequired,
    ];

    for state in all_states {
        let db_str = state.as_db_str();
        let parsed: OperationState = db_str.parse().unwrap();
        assert_eq!(parsed, state);
        assert_eq!(OperationState::from_db_str(db_str).unwrap(), state);
    }

    let err: UnknownOperationStateError =
        OperationState::from_db_str("INVALID_OPERATION_STATE").unwrap_err();
    assert_eq!(
        err,
        UnknownOperationStateError("INVALID_OPERATION_STATE".to_string())
    );
    assert!(err.to_string().contains("INVALID_OPERATION_STATE"));
}

#[test]
fn test_batch_state_from_db_str_roundtrip_and_unknown_error() {
    let all_states = [
        BatchState::Open,
        BatchState::Preparing,
        BatchState::Sealed,
        BatchState::Validating,
        BatchState::WaitingApproval,
        BatchState::Publishing,
        BatchState::Published,
        BatchState::AbortingQuota,
        BatchState::AbortedQuota,
        BatchState::Conflicted,
        BatchState::RecoveryRequired,
    ];

    for state in all_states {
        let db_str = state.as_db_str();
        let parsed: BatchState = db_str.parse().unwrap();
        assert_eq!(parsed, state);
        assert_eq!(BatchState::from_db_str(db_str).unwrap(), state);
    }

    let err: UnknownBatchStateError =
        BatchState::from_db_str("INVALID_BATCH_STATE").unwrap_err();
    assert_eq!(
        err,
        UnknownBatchStateError("INVALID_BATCH_STATE".to_string())
    );
    assert!(err.to_string().contains("INVALID_BATCH_STATE"));
}
