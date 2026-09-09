use content_store::{BlobStore, QuotaConfig, QuotaManager};
use domain::{BatchId, BatchState, OperationId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;
use workspace_engine::{
    BatchHeadCommitter, BatchVfs, ConflictManager, VersionToken, WriteAction, WriteFileItem,
};

fn setup_lifecycle_env() -> (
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
        .register_project(proj_id, "test-lifecycle-project")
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
fn test_batch_lifecycle_and_conflict_derivation() {
    let (_tmp, state_writer, blob_store, enc_key, proj_id, ws_id, batch_id) = setup_lifecycle_env();

    // 1. Initial batch in OPEN state with baseline
    let content = b"initial code\n";
    let digest = blob_store.put_blob(proj_id, &enc_key, content).unwrap();
    state_writer
        .record_blob_reference(proj_id, &digest, content.len() as u64)
        .unwrap();

    let entries = vec![(
        "app.py".to_string(),
        digest.as_str().to_string(),
        content.len() as u64,
        false,
        false,
    )];

    state_writer
        .create_batch_with_baseline(
            batch_id,
            ws_id,
            proj_id,
            BatchState::Open,
            Some("commit-aaa".to_string()),
            entries,
        )
        .unwrap();

    let reader = state_writer.open_reader().unwrap();
    let mut vfs = BatchVfs::load_from_db(&reader, batch_id).unwrap();
    let committer =
        BatchHeadCommitter::new(blob_store.clone(), state_writer.clone(), enc_key.clone());

    // 2. Open -> Preparing
    state_writer
        .update_batch_state(batch_id, BatchState::Preparing)
        .unwrap();

    // Perform mutation while in Preparing
    let op_id = OperationId::new_v7();
    let req = state_store::AdmissionRequest::new(
        op_id,
        proj_id,
        domain::ClientRequestId::new("req-life-1"),
        "agent",
        "AGENT",
        "digest-life-1",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req).unwrap();
    let item = WriteFileItem::new(
        "app.py",
        VersionToken::from_digest(&digest),
        WriteAction::Replace {
            content: b"updated code\n".to_vec(),
        },
    );
    committer
        .commit_batch_writes(&mut vfs, op_id, Some(domain::AttemptId::new_v7()), &[item])
        .unwrap();

    // 3. Preparing -> Sealed
    state_writer
        .update_batch_state(batch_id, BatchState::Sealed)
        .unwrap();

    // Verify DB reflects Sealed
    let mut stmt = reader
        .prepare("SELECT state FROM batches WHERE batch_id = ?1")
        .unwrap();
    let state_str: String = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(state_str, "SEALED");

    // 4. Sealed -> Conflicted & Derive new batch
    let conflict_mgr = ConflictManager::new(state_writer.clone());
    let derived = conflict_mgr
        .derive_batch(&vfs, Some("commit-bbb".to_string()))
        .unwrap();

    assert_eq!(derived.parent_batch_id, batch_id);
    assert_eq!(derived.baseline_entry_count, 1);

    // Verify parent batch state is now CONFLICTED
    let parent_state: String = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(parent_state, "CONFLICTED");

    // Verify derived batch state is OPEN in SQLite with baseline carried over
    let derived_state: String = stmt
        .query_row(
            rusqlite::params![derived.derived_batch_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(derived_state, "OPEN");

    // Verify derived VFS loads correctly and has the updated content from parent
    let derived_vfs = BatchVfs::load_from_db(&reader, derived.derived_batch_id).unwrap();
    assert_eq!(derived_vfs.list_files().len(), 1);
    let app_entry = derived_vfs
        .get_file(std::path::Path::new("app.py"))
        .unwrap();

    let derived_content = blob_store
        .get_blob(proj_id, &enc_key, &app_entry.blob_digest)
        .unwrap();
    assert_eq!(derived_content, b"updated code\n");
}

#[test]
fn test_rename_case_only_and_multi_file_patch() {
    let (_tmp, state_writer, blob_store, enc_key, proj_id, ws_id, batch_id) = setup_lifecycle_env();

    let c1 = b"file one\n";
    let d1 = blob_store.put_blob(proj_id, &enc_key, c1).unwrap();
    state_writer
        .record_blob_reference(proj_id, &d1, c1.len() as u64)
        .unwrap();

    let entries = vec![(
        "foo.txt".to_string(),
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
            Some("commit-1".to_string()),
            entries,
        )
        .unwrap();

    let reader = state_writer.open_reader().unwrap();
    let mut vfs = BatchVfs::load_from_db(&reader, batch_id).unwrap();
    let committer =
        BatchHeadCommitter::new(blob_store.clone(), state_writer.clone(), enc_key.clone());

    // 1. Rename foo.txt -> Foo.txt (case-only rename)
    let op_id = OperationId::new_v7();
    let req_rename = state_store::AdmissionRequest::new(
        op_id,
        proj_id,
        domain::ClientRequestId::new("req-rename"),
        "agent",
        "AGENT",
        "digest-rename",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req_rename).unwrap();
    let rename_item = WriteFileItem::new(
        "foo.txt",
        VersionToken::from_digest(&d1),
        WriteAction::Rename {
            new_path: PathBuf::from("Foo.txt"),
            expected_target_token: VersionToken::nonexistent(),
        },
    );

    committer
        .commit_batch_writes(
            &mut vfs,
            op_id,
            Some(domain::AttemptId::new_v7()),
            &[rename_item],
        )
        .unwrap();

    // Verify VFS has Foo.txt
    assert!(vfs.get_file(std::path::Path::new("Foo.txt")).is_some());

    // 2. Atomic multi-file write: Create bar.txt AND delete Foo.txt in one batch head commit
    let op_id2 = OperationId::new_v7();
    let req_multi = state_store::AdmissionRequest::new(
        op_id2,
        proj_id,
        domain::ClientRequestId::new("req-multi-2"),
        "agent",
        "AGENT",
        "digest-multi-2",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req_multi).unwrap();
    let items = vec![
        WriteFileItem::new(
            "bar.txt",
            VersionToken::nonexistent(),
            WriteAction::Create {
                content: b"bar content\n".to_vec(),
                mode: Some(0o644),
            },
        ),
        WriteFileItem::new(
            "Foo.txt",
            VersionToken::from_digest(&d1),
            WriteAction::Delete,
        ),
    ];

    committer
        .commit_batch_writes(&mut vfs, op_id2, Some(domain::AttemptId::new_v7()), &items)
        .unwrap();

    assert!(vfs.get_file(std::path::Path::new("Foo.txt")).is_none());
    assert!(vfs.get_file(std::path::Path::new("bar.txt")).is_some());

    // Reload from SQLite to verify atomic persistence of both changes
    let reloaded = BatchVfs::load_from_db(&reader, batch_id).unwrap();
    assert!(reloaded.get_file(std::path::Path::new("Foo.txt")).is_none());
    assert!(reloaded.get_file(std::path::Path::new("bar.txt")).is_some());
    assert_eq!(reloaded.current_head_sequence(), 3);
}
