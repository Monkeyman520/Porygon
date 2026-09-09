use content_store::{BlobStore, QuotaConfig, QuotaManager};
use domain::{BatchId, BatchState, OperationId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;
use workspace_engine::{
    BatchHeadCommitter, BatchVfs, VersionToken, VfsError, WriteAction, WriteFileItem,
};

#[test]
fn test_durable_cas_batch_head_advancement_and_lineage() {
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

    state_writer
        .register_project(proj_id, "test-cas-project")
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

    let c1 = b"initial file 1\n";
    let d1 = blob_store.put_blob(proj_id, &enc_key, c1).unwrap();
    state_writer
        .record_blob_reference(proj_id, &d1, c1.len() as u64)
        .unwrap();

    let entries = vec![(
        "file1.txt".to_string(),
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

    let reader = state_writer.open_reader().unwrap();
    let mut vfs = BatchVfs::load_from_db(&reader, batch_id).unwrap();
    assert_eq!(vfs.current_head_sequence(), 0);

    let committer =
        BatchHeadCommitter::new(blob_store.clone(), state_writer.clone(), enc_key.clone());

    // First commit: advances head from revision 0 -> 1
    let op1 = OperationId::new_v7();
    let att1 = domain::AttemptId::new_v7();
    let req1 = state_store::AdmissionRequest::new(
        op1,
        proj_id,
        domain::ClientRequestId::new("req-cas-1"),
        "agent",
        "AGENT",
        "digest-cas-1",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req1).unwrap();

    let item1 = WriteFileItem::new(
        "file1.txt",
        VersionToken::from_digest(&d1),
        WriteAction::Replace {
            content: b"updated file 1 rev 1\n".to_vec(),
        },
    );

    committer
        .commit_batch_writes(&mut vfs, op1, Some(att1), &[item1])
        .unwrap();

    assert_eq!(vfs.current_head_sequence(), 1);

    // Verify in SQLite that batches.head_revision is durably 1
    let mut stmt = reader
        .prepare("SELECT head_revision FROM batches WHERE batch_id = ?1")
        .unwrap();
    let head_in_db: u64 = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(head_in_db, 1);

    // Verify in SQLite that change_blobs record binds parent_revision=0 and attempt_id=att1
    let mut cb_stmt = reader
        .prepare("SELECT parent_revision, attempt_id, before_blob, after_blob FROM change_blobs WHERE batch_id = ?1 AND sequence = 1")
        .unwrap();
    let (parent_rev_db, attempt_db, before_blob_db, after_blob_db): (
        u64,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = cb_stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    assert_eq!(parent_rev_db, 0);
    assert_eq!(attempt_db, Some(att1.to_string()));
    assert_eq!(before_blob_db, Some(d1.as_str().to_string()));
    assert!(after_blob_db.is_some());
    assert_ne!(after_blob_db, before_blob_db);

    // Second commit: advances head from revision 1 -> 2
    let op2 = OperationId::new_v7();
    let att2 = domain::AttemptId::new_v7();
    let req2 = state_store::AdmissionRequest::new(
        op2,
        proj_id,
        domain::ClientRequestId::new("req-cas-2"),
        "agent",
        "AGENT",
        "digest-cas-2",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req2).unwrap();

    let updated_token = VersionToken::from_digest(
        &vfs.get_file(std::path::Path::new("file1.txt"))
            .unwrap()
            .blob_digest,
    );

    let item2 = WriteFileItem::new(
        "file1.txt",
        updated_token,
        WriteAction::Replace {
            content: b"updated file 1 rev 2\n".to_vec(),
        },
    );

    committer
        .commit_batch_writes(&mut vfs, op2, Some(att2), &[item2])
        .unwrap();

    assert_eq!(vfs.current_head_sequence(), 2);

    let head_in_db2: u64 = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(head_in_db2, 2);

    // Verify parent_revision on sequence 2 is 1
    let mut cb_stmt2 = reader
        .prepare("SELECT parent_revision, attempt_id FROM change_blobs WHERE batch_id = ?1 AND sequence = 2")
        .unwrap();
    let (parent_rev_db2, attempt_db2): (u64, Option<String>) = cb_stmt2
        .query_row(rusqlite::params![batch_id.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(parent_rev_db2, 1);
    assert_eq!(attempt_db2, Some(att2.to_string()));

    // Test Stale CAS failure directly via CrossStoreCoordinator
    let op3 = OperationId::new_v7();
    let req3 = state_store::AdmissionRequest::new(
        op3,
        proj_id,
        domain::ClientRequestId::new("req-cas-3"),
        "agent",
        "AGENT",
        "digest-cas-3",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req3).unwrap();

    let coordinator =
        content_store::CrossStoreCoordinator::new(blob_store.clone(), state_writer.clone());
    let stale_change = domain::ChangeBlob {
        change_id: domain::ChangeBlobId::new_v7(),
        project_id: proj_id,
        workspace_id: ws_id,
        batch_id,
        operation_id: op3,
        attempt_id: Some(domain::AttemptId::new_v7()),
        parent_revision: 0, // STALE! current head_revision is 2
        sequence: 3,
        change_type: domain::ChangeType::Create,
        original_path: PathBuf::from("stale.txt"),
        resolved_path: PathBuf::from("stale.txt"),
        project_relative_path: PathBuf::from("stale.txt"),
        before_blob: None,
        after_blob: None,
        patch_blob: None,
        before_metadata: None,
        after_metadata: None,
        format_decision_source: None,
        created_at: time::OffsetDateTime::now_utc(),
    };

    let mutation = content_store::PreparedMutation {
        change: stale_change,
        key: enc_key,
        before_bytes: None,
        after_bytes: Some(b"stale".to_vec()),
        patch_bytes: None,
    };

    // Passing expected_parent_revision = Some(0) when db has 2 MUST fail with HeadRevisionConflict
    let res = coordinator.commit_prepared_mutations(batch_id, op3, Some(0), &[mutation]);
    assert!(res.is_err());
    let err_str = format!("{:?}", res.unwrap_err());
    assert!(
        err_str.contains("HeadRevisionConflict"),
        "Expected HeadRevisionConflict, got: {}",
        err_str
    );

    // Head revision in SQLite MUST still be 2
    let head_in_db3: u64 = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(head_in_db3, 2);
}
