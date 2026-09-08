use domain::{ClientRequestId, OperationState, ProjectId};
use scheduler::Scheduler;
use state_store::{AdmissionRequest, StateStoreWriter};
use tempfile::NamedTempFile;

#[test]
fn test_scheduler_deduplication_e2e() {
    let tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();
    let store = StateStoreWriter::new(tmp.path(), hmac_key).unwrap();

    let proj_id = ProjectId::new_v7();
    store.register_project(proj_id, "test-proj").unwrap();

    let scheduler = Scheduler::new(store);

    let client_req = ClientRequestId::new("req-dedup-e2e");
    let req1 = AdmissionRequest::new(
        domain::OperationId::new_v7(),
        proj_id,
        client_req.clone(),
        "agent",
        "AGENT",
        "digest-123",
    );
    let (op1, state1) = scheduler.submit_operation(req1).unwrap();
    assert_eq!(state1, OperationState::Received);

    // Re-submission returns op1
    let req2 = AdmissionRequest::new(
        domain::OperationId::new_v7(),
        proj_id,
        client_req.clone(),
        "agent",
        "AGENT",
        "digest-123",
    );
    let (op2, state2) = scheduler.submit_operation(req2).unwrap();
    assert_eq!(op1, op2);
    assert_eq!(state2, OperationState::Received);

    // Mismatched payload returns conflict
    let req3 = AdmissionRequest::new(
        domain::OperationId::new_v7(),
        proj_id,
        client_req,
        "agent",
        "AGENT",
        "digest-mismatch",
    );
    let conflict = scheduler.submit_operation(req3);
    assert!(conflict.is_err());
}

#[test]
fn test_scheduler_fencing_lifecycle() {
    let tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();
    let store = StateStoreWriter::new(tmp.path(), hmac_key).unwrap();

    let proj_id = ProjectId::new_v7();
    store.register_project(proj_id, "test-proj").unwrap();

    let scheduler = Scheduler::new(store);

    let req = AdmissionRequest::new(
        domain::OperationId::new_v7(),
        proj_id,
        ClientRequestId::new("req-claim"),
        "agent",
        "AGENT",
        "digest",
    );
    let (op_id, _) = scheduler.submit_operation(req).unwrap();

    let claim_gen = scheduler.claim_operation(op_id, 60).unwrap();
    assert_eq!(claim_gen.as_u64(), 1);

    let res = scheduler.update_operation(op_id, claim_gen, OperationState::Running, None, None);
    assert!(res.is_ok());
}
