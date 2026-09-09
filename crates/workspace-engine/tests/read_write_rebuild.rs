use content_store::{BlobStore, QuotaConfig, QuotaManager};
use domain::{BatchId, BatchState, OperationId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;
use workspace_engine::{
    BatchHeadCommitter, BatchVfs, ReadFileRequest, ShadowWorkspace, VersionToken, WriteAction,
    WriteFileItem,
};

fn setup_test_env() -> (
    TempDir,
    Arc<StateStoreWriter>,
    Arc<BlobStore>,
    Vec<u8>,
    ProjectId,
    WorkspaceId,
    BatchId,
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

    state_writer
        .register_project(proj_id, "test-rebuild-project")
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

    (
        tmp,
        state_writer,
        blob_store,
        enc_key,
        proj_id,
        ws_id,
        batch_id,
    )
}

#[test]
fn test_read_write_rebuild_lifecycle() {
    let (tmp, state_writer, blob_store, enc_key, proj_id, ws_id, batch_id) = setup_test_env();

    // 1. Create batch with initial baseline
    let base_content = b"hello baseline world\nline 2\nline 3\n";
    let base_digest = blob_store
        .put_blob(proj_id, &enc_key, base_content)
        .unwrap();
    state_writer
        .record_blob_reference(proj_id, &base_digest, base_content.len() as u64)
        .unwrap();

    let entries = vec![(
        "src/main.rs".to_string(),
        base_digest.as_str().to_string(),
        base_content.len() as u64,
        false,
        false,
    )];

    state_writer
        .create_batch_with_baseline(
            batch_id,
            ws_id,
            proj_id,
            BatchState::Open,
            Some("commit-1234".to_string()),
            entries,
        )
        .unwrap();

    // 2. Load VFS from SQLite
    let reader = state_writer.open_reader().unwrap();
    let mut vfs = BatchVfs::load_from_db(&reader, batch_id).unwrap();
    assert_eq!(vfs.list_files().len(), 1);

    let committer =
        BatchHeadCommitter::new(blob_store.clone(), state_writer.clone(), enc_key.clone());

    // 3. Read file with pagination / lines / byte range
    let read_req = ReadFileRequest::new("src/main.rs");
    let resp = committer.read_file(&vfs, read_req).unwrap();
    assert_eq!(resp.content, base_content);
    assert_eq!(resp.version_token.as_str(), base_digest.as_str());
    assert_eq!(resp.total_lines, Some(3));

    // Line range read
    let line_read = ReadFileRequest::new("src/main.rs").with_line_range(2, 3);
    let line_resp = committer.read_file(&vfs, line_read).unwrap();
    assert_eq!(line_resp.content, b"line 2\nline 3\n");

    // Byte range read
    let byte_read = ReadFileRequest::new("src/main.rs").with_byte_range(0, 5);
    let byte_resp = committer.read_file(&vfs, byte_read).unwrap();
    assert_eq!(byte_resp.content, b"hello");

    // 4. Optimistic write: Create a second file
    let op_id_1 = OperationId::new_v7();
    let req1 = state_store::AdmissionRequest::new(
        op_id_1,
        proj_id,
        domain::ClientRequestId::new("req-1"),
        "agent",
        "AGENT",
        "digest-1",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req1).unwrap();

    let new_file_item = WriteFileItem::new(
        "docs/readme.txt",
        VersionToken::nonexistent(),
        WriteAction::Create {
            content: b"Documentation content".to_vec(),
            mode: Some(0o644),
        },
    );

    let att_id_1 = domain::AttemptId::new_v7();
    committer
        .commit_batch_writes(&mut vfs, op_id_1, Some(att_id_1), &[new_file_item])
        .unwrap();

    // Verify in-memory VFS updated immediately
    assert_eq!(vfs.list_files().len(), 2);
    assert_eq!(vfs.current_head_sequence(), 1);

    // 5. Sequential write: Patch the first file and verify token chaining
    let op_id_2 = OperationId::new_v7();
    let req2 = state_store::AdmissionRequest::new(
        op_id_2,
        proj_id,
        domain::ClientRequestId::new("req-2"),
        "agent",
        "AGENT",
        "digest-2",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req2).unwrap();

    let patch_item = WriteFileItem::new(
        "src/main.rs",
        VersionToken::from_digest(&base_digest),
        WriteAction::Patch {
            search_content: b"baseline".to_vec(),
            replacement: b"modified".to_vec(),
        },
    );

    let att_id_2 = domain::AttemptId::new_v7();
    committer
        .commit_batch_writes(&mut vfs, op_id_2, Some(att_id_2), &[patch_item])
        .unwrap();
    assert_eq!(vfs.current_head_sequence(), 2);

    // Read back patched content
    let patched_resp = committer
        .read_file(&vfs, ReadFileRequest::new("src/main.rs"))
        .unwrap();
    assert_eq!(
        patched_resp.content,
        b"hello modified world\nline 2\nline 3\n"
    );

    // 6. Test Optimistic Concurrency Failure: using old stale token
    let stale_op = OperationId::new_v7();
    let req_stale = state_store::AdmissionRequest::new(
        stale_op,
        proj_id,
        domain::ClientRequestId::new("req-stale"),
        "agent",
        "AGENT",
        "digest-stale",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req_stale).unwrap();

    let stale_item = WriteFileItem::new(
        "src/main.rs",
        VersionToken::from_digest(&base_digest), // Stale token!
        WriteAction::Replace {
            content: b"stale overwrite".to_vec(),
        },
    );
    let att_stale = domain::AttemptId::new_v7();
    let err = committer
        .commit_batch_writes(&mut vfs, stale_op, Some(att_stale), &[stale_item])
        .unwrap_err();
    match err {
        workspace_engine::VfsError::OptimisticConcurrencyError { .. } => {}
        other => panic!("Expected OptimisticConcurrencyError, got: {:?}", other),
    }

    // 7. Materialize Shadow Workspace
    let shadow_dir = tmp.path().join("shadow_workspace");
    let shadow = ShadowWorkspace::new(&shadow_dir, blob_store.clone(), enc_key.clone());
    shadow.materialize_from_vfs(&vfs).unwrap();

    // Verify integrity of shadow directory
    assert!(shadow.verify_integrity(&vfs).unwrap());
    assert_eq!(
        std::fs::read(shadow_dir.join("src/main.rs")).unwrap(),
        b"hello modified world\nline 2\nline 3\n"
    );
    assert_eq!(
        std::fs::read(shadow_dir.join("docs/readme.txt")).unwrap(),
        b"Documentation content"
    );

    // 8. Reconstructibility (AE2): Delete the shadow workspace completely!
    shadow.purge().unwrap();
    assert!(!shadow_dir.exists());

    // Reload BatchVfs fresh from SQLite!
    let reader2 = state_writer.open_reader().unwrap();
    let reloaded_vfs = BatchVfs::load_from_db(&reader2, batch_id).unwrap();

    assert_eq!(reloaded_vfs.list_files().len(), 2);
    assert_eq!(reloaded_vfs.current_head_sequence(), 2);

    // Materialize into shadow workspace again from reloaded VFS
    shadow.materialize_from_vfs(&reloaded_vfs).unwrap();
    assert!(shadow.verify_integrity(&reloaded_vfs).unwrap());

    assert_eq!(
        std::fs::read(shadow_dir.join("src/main.rs")).unwrap(),
        b"hello modified world\nline 2\nline 3\n"
    );
    assert_eq!(
        std::fs::read(shadow_dir.join("docs/readme.txt")).unwrap(),
        b"Documentation content"
    );
}
