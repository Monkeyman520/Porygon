#![allow(unused)]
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

    // Verify operation in database was bumped to RECOVERY_REQUIRED via coordinator query
    let op_rec = coordinator.query_operation(op_id).unwrap().unwrap();
    assert_eq!(op_rec.state, domain::OperationState::RecoveryRequired);
    assert!(op_rec.error_json.unwrap().contains("Worker lease expired"));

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
    let peer = daemon::ipc::auth::PeerIdentity {
        pid: 1,
        user_identifier: "sid".into(),
        is_same_user_logon: true,
        fingerprint: "sid".into(),
        identity_verified: true,
    };
    let agent_ep = r"\\.\pipe\porygon_agent_recon";
    let agent_token = coordinator
        .issue_session(daemon::EndpointRole::Agent, "agent", &peer, agent_ep, 3600)
        .unwrap();
    let (returned_id, returned_state) = coordinator
        .handle_admit_operation(
            daemon::EndpointRole::Agent,
            &agent_token,
            &peer,
            agent_ep,
            "read_file",
            req_duplicate,
        )
        .unwrap();

    // Must return the existing original operation ID and its current state!
    assert_eq!(returned_id, op_id);
    assert_eq!(returned_state, domain::OperationState::RecoveryRequired);
}

#[test]
fn test_startup_reconciliation_resolves_real_workspace_root_distinct_from_blob_root() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("separate_blobs");
    let ws_root = tmp.path().join("real_workspace");
    fs::create_dir_all(&blob_dir).unwrap();
    fs::create_dir_all(&ws_root).unwrap();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, vec![0x77; 32]).unwrap());
    let proj_id = ProjectId::new_v7();
    let ws_id = domain::WorkspaceId::new_v7();
    let batch_id = domain::BatchId::new_v7();
    state_writer.register_project(proj_id, "ws-rec").unwrap();
    state_writer
        .register_workspace(
            ws_id,
            proj_id,
            ws_root.to_string_lossy().to_string(),
            "vol-1",
            "STRONG_WRITABLE",
        )
        .unwrap();
    state_writer
        .create_batch(batch_id, ws_id, proj_id, None)
        .unwrap();

    // Simulate a pre-COMMIT_DECIDED crash where live file was replaced in ws_root (NOT blob_dir)
    let live_file = ws_root.join("target.txt");
    let backup_file = ws_root.join(".target.txt.bak");
    fs::write(&backup_file, b"original preimage\n").unwrap();
    fs::write(&live_file, b"partially replaced\n").unwrap();

    let sha256 = |b: &[u8]| {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(b);
        hex::encode(h.finalize())
    };
    state_writer
        .record_publish_barrier(batch_id, "START_PUBLISH")
        .unwrap();
    let jid = state_writer
        .record_publish_file_prepared(
            batch_id,
            "target.txt",
            "Replace",
            None,
            None,
            Some(backup_file.to_string_lossy().to_string()),
            None,
            state_store::TargetIdentityEvidenceRow {
                target_volume_id: None,
                target_file_id: None,
                observed_before_hash: Some(sha256(b"original preimage\n")),
                intended_after_hash: Some(sha256(b"partially replaced\n")),
                target_existed: Some(true),
            },
        )
        .unwrap();
    state_writer
        .update_publish_file_step(&jid, "REPLACED")
        .unwrap();

    let coordinator = DaemonCoordinator::new(state_writer.clone(), &blob_dir, 4, 4);
    let summary = coordinator.startup().unwrap();
    assert_eq!(summary.pending_batches_inspected, 1);
    assert_eq!(summary.publish_recovery_triggered, 1);
    // Proves recovery ran against real ws_root (NOT blob_dir) and rolled back target.txt!
    assert_eq!(fs::read(&live_file).unwrap(), b"original preimage\n");
}
