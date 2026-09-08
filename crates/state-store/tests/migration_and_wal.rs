use domain::{
    BatchId, BatchState, ClaimGeneration, ClientRequestId, OperationId, OperationState, ProjectId,
    WorkspaceId,
};
use state_store::{AdmissionRequest, StateStoreError, StateStoreWriter};
use tempfile::NamedTempFile;

#[test]
fn test_migrations_and_initial_setup() {
    let tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();
    let writer = StateStoreWriter::new(tmp.path(), hmac_key).unwrap();

    let proj_id = ProjectId::new_v7();
    writer.register_project(proj_id, "test-project").unwrap();

    let ws_id = WorkspaceId::new_v7();
    writer
        .register_workspace(ws_id, proj_id, "/workspace", "vol-1", "STRONG_WRITABLE")
        .unwrap();

    let batch_id = BatchId::new_v7();
    writer.create_batch(batch_id, ws_id, proj_id, None).unwrap();
    writer
        .update_batch_state(batch_id, BatchState::Preparing)
        .unwrap();
}

#[test]
fn test_ae1_deduplication_and_conflict() {
    let tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();
    let writer = StateStoreWriter::new(tmp.path(), hmac_key).unwrap();

    let proj_id = ProjectId::new_v7();
    writer.register_project(proj_id, "test-project").unwrap();

    let op_id1 = OperationId::new_v7();
    let client_req_id = ClientRequestId::new("req-unique-001");

    let req1 = AdmissionRequest::new(
        op_id1,
        proj_id,
        client_req_id.clone(),
        "principal-agent",
        "AGENT",
        "sha256-payload-digest",
    );

    // First submission
    let (admitted_id1, state1) = writer.admit_operation(req1).unwrap();
    assert_eq!(admitted_id1, op_id1);
    assert_eq!(state1, OperationState::Received);

    // Duplicate submission with same payload digest returns existing op
    let op_id2 = OperationId::new_v7();
    let req2 = AdmissionRequest::new(
        op_id2,
        proj_id,
        client_req_id.clone(),
        "principal-agent",
        "AGENT",
        "sha256-payload-digest",
    );
    let (admitted_id2, state2) = writer.admit_operation(req2).unwrap();
    assert_eq!(admitted_id2, op_id1); // Returns original op_id1!
    assert_eq!(state2, OperationState::Received);

    // Duplicate submission with DIFFERENT payload digest returns Conflict
    let op_id3 = OperationId::new_v7();
    let req3 = AdmissionRequest::new(
        op_id3,
        proj_id,
        client_req_id,
        "principal-agent",
        "AGENT",
        "sha256-different-digest",
    );
    let conflict_err = writer.admit_operation(req3);
    assert!(matches!(
        conflict_err,
        Err(StateStoreError::DuplicateRequestConflict)
    ));
}

#[test]
fn test_worker_lease_fencing() {
    let tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();
    let writer = StateStoreWriter::new(tmp.path(), hmac_key).unwrap();

    let proj_id = ProjectId::new_v7();
    writer.register_project(proj_id, "test-project").unwrap();

    let op_id = OperationId::new_v7();
    let req_fence = AdmissionRequest::new(
        op_id,
        proj_id,
        ClientRequestId::new("req-fence"),
        "agent",
        "AGENT",
        "digest",
    );
    writer.admit_operation(req_fence).unwrap();

    // Worker 1 claims operation -> gen 1
    let gen1 = writer.claim_operation(op_id, 30).unwrap();
    assert_eq!(gen1, ClaimGeneration::new(1));

    // Worker 2 claims operation (e.g. Worker 1 timed out) -> gen 2
    let gen2 = writer.claim_operation(op_id, 30).unwrap();
    assert_eq!(gen2, ClaimGeneration::new(2));

    // Worker 1 attempts to finish operation with stale gen1 -> Must fail with FencingViolation!
    let stale_commit = writer.update_operation_state(
        op_id,
        gen1,
        OperationState::Succeeded,
        Some(r#"{"result":"done"}"#.to_string()),
        None,
    );
    assert!(matches!(
        stale_commit,
        Err(StateStoreError::FencingViolation {
            current_gen: 2,
            attempted_gen: 1
        })
    ));

    // Worker 2 finishes operation with valid gen2 -> Succeeds!
    let valid_commit = writer.update_operation_state(
        op_id,
        gen2,
        OperationState::Succeeded,
        Some(r#"{"result":"done"}"#.to_string()),
        None,
    );
    assert!(valid_commit.is_ok());
}

#[test]
fn test_audit_event_hash_chaining_and_integrity_verification() {
    let tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();
    let writer = StateStoreWriter::new(tmp.path(), hmac_key).unwrap();

    let proj_id = ProjectId::new_v7();
    writer.register_project(proj_id, "test-project").unwrap();

    let op_id = OperationId::new_v7();
    let req_audit = AdmissionRequest::new(
        op_id,
        proj_id,
        ClientRequestId::new("audit-op"),
        "agent",
        "AGENT",
        "digest",
    );
    writer.admit_operation(req_audit).unwrap();

    writer
        .append_audit_event(Some(op_id), None, "OP_RECEIVED", r#"{"step":1}"#)
        .unwrap();
    writer
        .append_audit_event(Some(op_id), None, "OP_CLAIMED", r#"{"step":2}"#)
        .unwrap();
    writer
        .append_audit_event(Some(op_id), None, "OP_SUCCEEDED", r#"{"step":3}"#)
        .unwrap();

    let count = writer.verify_audit_integrity().unwrap();
    assert_eq!(count, 3);
}
