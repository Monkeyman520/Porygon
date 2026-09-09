use content_store::{BlobStore, QuotaConfig, QuotaManager};
use domain::{BatchId, BatchState, OperationId, ProjectId, WorkspaceId};
use monty_adapter::{
    HostCallJournal, MontyHostDispatcher, MontyHostRequest, MontyHostResponse, ReplayError,
};
use rusqlite::Connection;
use state_store::StateStoreWriter;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;
use workspace_engine::{BatchHeadCommitter, BatchVfs};

fn setup_monty_fixture() -> (
    TempDir,
    Arc<StateStoreWriter>,
    Arc<BlobStore>,
    Vec<u8>,
    ProjectId,
    WorkspaceId,
    BatchId,
    OperationId,
    domain::BlobDigest,
) {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    let hmac_key = b"test-hmac-key-123456789012345678".to_vec();
    let enc_key = b"test-aes-key-1234567890123456789".to_vec();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
    let mut quota_config = QuotaConfig::default();
    quota_config.total_quota_bytes = 10 * 1024 * 1024;
    quota_config.min_recovery_reserve_bytes = 1024 * 1024; // 1 MiB reserve for test tempdir
    let quota = Arc::new(QuotaManager::new(quota_config));
    let blob_store = Arc::new(BlobStore::new(&blob_dir, quota).unwrap());

    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();
    let op_id = OperationId::new_v7();

    state_writer
        .register_project(proj_id, "test-monty-project")
        .unwrap();
    state_writer
        .register_workspace(
            ws_id,
            proj_id,
            "/canonical/root",
            "vol-1",
            "STRONG_WRITABLE",
        )
        .unwrap();
    let batch_id = BatchId::new_v7();
    let op_id = OperationId::new_v7();

    // Setup initial baseline file in batch VFS
    let c1 = b"original file content\n";
    let d1 = blob_store.put_blob(proj_id, &enc_key, c1).unwrap();
    state_writer
        .record_blob_reference(proj_id, &d1, c1.len() as u64)
        .unwrap();

    let entries = vec![(
        "src/app.py".to_string(),
        d1.as_str().to_string(),
        c1.len() as u64,
        false,
        false,
    )];
    state_writer
        .create_batch_with_baseline(
            batch_id,
            ws_id,
            proj_id,
            BatchState::Open,
            Some("commit-init".to_string()),
            entries,
        )
        .unwrap();

    let req = state_store::AdmissionRequest::new(
        op_id,
        proj_id,
        domain::ClientRequestId::new("req-monty"),
        "agent",
        "AGENT",
        "digest-monty",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req).unwrap();

    (
        tmp,
        state_writer,
        blob_store,
        enc_key,
        proj_id,
        ws_id,
        batch_id,
        op_id,
        d1,
    )
}

#[test]
fn test_host_call_replay_without_duplicate_mutation_ae7() {
    let (_tmp, state_writer, blob_store, enc_key, proj_id, _ws_id, batch_id, op_id, d1) =
        setup_monty_fixture();

    let db_conn = Connection::open_in_memory().unwrap();
    HostCallJournal::init(&db_conn).unwrap();
    let reader = state_writer.open_reader().unwrap();
    let mut vfs = BatchVfs::load_from_db(&reader, batch_id).unwrap();

    let committer = Arc::new(BatchHeadCommitter::new(
        blob_store.clone(),
        state_writer.clone(),
        enc_key.clone(),
    ));

    let dispatcher = MontyHostDispatcher::new(committer);

    let code_digest = "python-code-sha256-abc123";

    // Sequence 1: Worker requests host call WriteFile
    let write_req = MontyHostRequest::WriteFile {
        path: PathBuf::from("src/app.py"),
        expected_token: d1.as_str().to_string(),
        content: b"updated by monty\n".to_vec(),
    };

    let resp1 = dispatcher
        .dispatch(
            &db_conn,
            &mut vfs,
            &op_id,
            code_digest,
            1, // suspension_sequence 1
            write_req.clone(),
        )
        .unwrap();

    assert!(matches!(resp1, MontyHostResponse::Ok(_)));
    assert_eq!(vfs.current_head_sequence(), 1);

    // Verify exactly 1 ChangeBlob exists in state store
    let mut stmt = reader
        .prepare("SELECT count(*) FROM change_blobs WHERE batch_id = ?1")
        .unwrap();
    let cb_count_before: i64 = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(cb_count_before, 1);

    // SIMULATE WORKER CRASH & RESTART (AE7):
    // Worker restarts and re-executes sequence 1 with exact same code and call digest.
    // The host dispatcher MUST return the memoized result WITHOUT executing another write!
    let resp_replay = dispatcher
        .dispatch(
            &db_conn,
            &mut vfs,
            &op_id,
            code_digest,
            1, // same suspension_sequence
            write_req,
        )
        .unwrap();

    assert_eq!(resp1, resp_replay);

    // Crucial check: NO duplicate mutation occurred! ChangeBlob count is STILL 1 and head_sequence is STILL 1
    let cb_count_after: i64 = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(
        cb_count_after, 1,
        "Host call replay must not duplicate mutations!"
    );
    assert_eq!(vfs.current_head_sequence(), 1);

    // SIMULATE DIGEST MISMATCH:
    // If worker code or call parameters mutated midway at sequence 1, must abort with DigestMismatch!
    let tampered_req = MontyHostRequest::WriteFile {
        path: PathBuf::from("src/app.py"),
        expected_token: d1.as_str().to_string(),
        content: b"tampered content\n".to_vec(),
    };

    let err_mismatch = dispatcher
        .dispatch(
            &db_conn,
            &mut vfs,
            &op_id,
            code_digest,
            1, // same sequence, but different call digest
            tampered_req,
        )
        .unwrap_err();

    match err_mismatch {
        monty_adapter::HostCallError::Replay(ReplayError::DigestMismatch { sequence, .. }) => {
            assert_eq!(sequence, 1);
        }
        other => panic!("Expected DigestMismatch, got {:?}", other),
    }
}
