use domain::{BatchState, IllegalTransitionError, OperationState};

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
