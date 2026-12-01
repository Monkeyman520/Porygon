use domain::{
    BatchId, ClaimGeneration, ClientRequestId, OperationId, OperationState, ProjectId, WorkspaceId,
};
use state_store::{AdmissionRequest, ApprovalRecord, StateStoreError, StateStoreWriter};
use tempfile::TempDir;

#[test]
fn test_migration_10_operation_payload_queue_claim_fencing_and_approvals() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let writer = StateStoreWriter::new(&db_path, vec![0x11; 32]).unwrap();
    let reader = writer.reader();

    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();
    writer.register_project(proj_id, "p0-test").unwrap();
    writer
        .register_workspace(ws_id, proj_id, "/tmp/ws", "vol-1", "STRONG_WRITABLE")
        .unwrap();
    writer.create_batch(batch_id, ws_id, proj_id, None).unwrap();

    // Admit RECEIVED op (must NOT be claimed by claim_next_queued_operation)
    let recv_op = OperationId::new_v7();
    writer
        .admit_operation(
            AdmissionRequest::new(
                recv_op,
                proj_id,
                ClientRequestId::new("req-recv"),
                "agent",
                "AGENT",
                "d-recv",
            )
            .with_method("read_file")
            .with_payload_json("{\"path\":\"a.txt\"}"),
        )
        .unwrap();
    assert!(writer.claim_next_queued_operation(30).unwrap().is_none());

    // Admit QUEUED op with method + payload_json
    let queued_op = OperationId::new_v7();
    let (id, state) = writer
        .admit_operation(
            AdmissionRequest::new(
                queued_op,
                proj_id,
                ClientRequestId::new("req-queued"),
                "agent",
                "AGENT",
                "d-queued",
            )
            .with_workspace(ws_id)
            .with_batch(batch_id)
            .with_method("write_file")
            .with_payload_json("{\"path\":\"hello.txt\",\"content\":\"hi\"}")
            .with_initial_state(OperationState::Queued),
        )
        .unwrap();
    assert_eq!(id, queued_op);
    assert_eq!(state, OperationState::Queued);

    // Claim atomically
    let (claimed, gen1) = writer
        .claim_next_queued_operation(30)
        .unwrap()
        .expect("must claim queued op");
    assert_eq!(claimed.operation_id, queued_op);
    assert_eq!(claimed.method.as_deref(), Some("write_file"));
    assert_eq!(
        claimed.payload_json.as_deref(),
        Some("{\"path\":\"hello.txt\",\"content\":\"hi\"}")
    );
    assert_eq!(claimed.state, OperationState::Claimed);
    assert_eq!(gen1.as_u64(), 1);

    // Second claim returns None (cannot double-claim)
    assert!(writer.claim_next_queued_operation(30).unwrap().is_none());

    // Append output stream chunk under valid generation; stale generation fails with FencingViolation
    let chunk_id = writer
        .append_output_stream_chunk(
            queued_op,
            gen1,
            "attempt-1",
            "STDOUT",
            1,
            b"ok\n".to_vec(),
            "COMPLETE",
        )
        .unwrap();
    assert!(chunk_id.starts_with("chk-"));
    let stale_err = writer.append_output_stream_chunk(
        queued_op,
        ClaimGeneration::new(0),
        "attempt-1",
        "STDOUT",
        2,
        b"stale\n".to_vec(),
        "COMPLETE",
    );
    assert!(matches!(
        stale_err,
        Err(StateStoreError::FencingViolation { .. })
    ));

    let chunks = reader.get_output_streams_for_operation(queued_op).unwrap();
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].payload_bytes, b"ok\n");

    // Record and query durable ApprovalRecord
    let approval = ApprovalRecord {
        approval_id: format!("appr-{}", uuid::Uuid::now_v7()),
        project_id: proj_id,
        workspace_id: ws_id,
        batch_id,
        manifest_digest: "man-digest-1".into(),
        review_artifact_digest: "art-digest-1".into(),
        approved_by: "operator".into(),
        user_presence_method: "cli_interactive".into(),
        acknowledged_truncation: false,
        expires_at: "2099-01-01T00:00:00Z".into(),
        revoked_at: None,
        created_at: "2026-12-01T00:00:00Z".into(),
    };
    writer.record_approval(approval.clone()).unwrap();
    let fetched = reader
        .get_latest_approval_for_batch(batch_id)
        .unwrap()
        .expect("approval persisted");
    assert_eq!(fetched.approval_id, approval.approval_id);
    assert_eq!(fetched.review_artifact_digest, "art-digest-1");

    // Workspace & WAL checkpoint verification
    let ws = reader.get_workspace_for_project(proj_id).unwrap().unwrap();
    assert_eq!(ws.canonical_root, "/tmp/ws");
    writer.wal_checkpoint().unwrap();
}
