use daemon::DaemonCoordinator;
use domain::{ClientRequestId, OperationId, ProjectId};
use state_store::{AdmissionRequest, StateStoreWriter};
use std::fs;
use std::sync::Arc;
use tempfile::TempDir;

#[test]
fn test_startup_reconciliation_reclaims_stale_leases_and_cleans_temporaries() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    let hmac_key = b"test-hmac-key-123456789012345678".to_vec();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
    let proj_id = ProjectId::new_v7();
    let ws_id = domain::WorkspaceId::new_v7();

    state_writer
        .register_project(proj_id, "test-reconciliation-proj")
        .unwrap();
    state_writer
        .register_workspace(ws_id, proj_id, "/root", "vol-1", "STRONG_WRITABLE")
        .unwrap();

    // 1. Plant an operation with an already expired worker lease
    let op_id = OperationId::new_v7();
    let req = AdmissionRequest::new(
        op_id,
        proj_id,
        ClientRequestId::new("req-stale-worker"),
        "agent",
        "AGENT",
        "digest-stale",
    );
    state_writer.admit_operation(req).unwrap();

    // Claim with lease for 0 seconds (expires immediately)
    let claim_gen = state_writer.claim_operation(op_id, 0).unwrap();
    assert_eq!(claim_gen.as_u64(), 1);

    // Sleep briefly so worker_lease_until < now
    std::thread::sleep(std::time::Duration::from_millis(100));

    // 2. Plant dangling temporary blobs in blob_dir/tmp
    let tmp_dir = blob_dir.join("tmp");
    fs::create_dir_all(&tmp_dir).unwrap();
    fs::write(
        tmp_dir.join("dangling_interrupted_write.tmp"),
        b"interrupted",
    )
    .unwrap();

    // 3. Initialize Coordinator and run startup reconciliation
    let coordinator = DaemonCoordinator::new(state_writer.clone(), &blob_dir, 10, 10);

    let summary = coordinator.startup().unwrap();

    // Assert stale worker lease was reclaimed
    assert_eq!(summary.stale_leases_reclaimed, 1);
    assert_eq!(summary.temporary_blobs_cleaned, 1);

    // Verify operation in database was bumped to RECOVERY_REQUIRED
    let reader = state_writer.open_reader().unwrap();
    let mut stmt = reader
        .prepare("SELECT state, error_json FROM operations WHERE operation_id = ?1")
        .unwrap();
    let (state_str, err_json): (String, Option<String>) = stmt
        .query_row(rusqlite::params![op_id.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(state_str, "RECOVERY_REQUIRED");
    assert!(err_json.unwrap().contains("Worker lease expired"));

    // 4. Test Idempotent Client Reconnect (AE1):
    // Resubmitting same client request returns existing state without duplicating
    let req_duplicate = AdmissionRequest::new(
        OperationId::new_v7(), // New proposed ID
        proj_id,
        ClientRequestId::new("req-stale-worker"), // SAME client request ID!
        "agent",
        "AGENT",
        "digest-stale",
    );
    let agent_token =
        daemon::SessionToken::new("agent-tok", daemon::EndpointRole::Agent, "agent", 3600);
    let (returned_id, returned_state) = coordinator
        .handle_admit_operation(
            daemon::EndpointRole::Agent,
            &agent_token,
            "read_file",
            req_duplicate,
        )
        .unwrap();

    // Must return the existing original operation ID and its current state!
    assert_eq!(returned_id, op_id);
    assert_eq!(returned_state, domain::OperationState::RecoveryRequired);
}
