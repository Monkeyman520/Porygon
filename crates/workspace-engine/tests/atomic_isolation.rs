use content_store::{BlobStore, FaultInjectionPoint, QuotaConfig, QuotaManager};
use domain::{BatchId, BatchState, OperationId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;
use workspace_engine::{
    BatchHeadCommitter, BatchVfs, VersionToken, VfsError, WriteAction, WriteFileItem,
};

fn setup_env() -> (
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
        .register_project(proj_id, "test-atomic-project")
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
fn test_stale_token_preserves_batch_head_and_no_partial_advance() {
    let (_tmp, state_writer, blob_store, enc_key, proj_id, ws_id, batch_id) = setup_env();

    let c1 = b"initial f1\n";
    let d1 = blob_store
        .put_blob(proj_id, domain::BatchId::new_v7(), &enc_key, c1)
        .unwrap();
    state_writer
        .record_blob_reference(proj_id, &d1, c1.len() as u64)
        .unwrap();

    let entries = vec![(
        "f1.txt".to_string(),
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

    let mut vfs = BatchVfs::load_from_reader(&state_writer.reader(), batch_id).unwrap();
    let committer =
        BatchHeadCommitter::new(blob_store.clone(), state_writer.clone(), enc_key.clone());

    // Successful first edit
    let op1 = OperationId::new_v7();
    let req1 = state_store::AdmissionRequest::new(
        op1,
        proj_id,
        domain::ClientRequestId::new("req-iso-1"),
        "agent",
        "AGENT",
        "digest-iso-1",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req1).unwrap();
    let item1 = WriteFileItem::new(
        "f1.txt",
        VersionToken::from_digest(&d1),
        WriteAction::Replace {
            content: b"updated f1\n".to_vec(),
        },
    );
    committer
        .commit_batch_writes(&mut vfs, op1, Some(domain::AttemptId::new_v7()), &[item1])
        .unwrap();

    // Multi-file write where second item has stale token (d1 instead of updated token)
    let op2 = OperationId::new_v7();
    let req2 = state_store::AdmissionRequest::new(
        op2,
        proj_id,
        domain::ClientRequestId::new("req-iso-2"),
        "agent",
        "AGENT",
        "digest-iso-2",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req2).unwrap();
    let items = vec![
        WriteFileItem::new(
            "f2.txt",
            VersionToken::nonexistent(),
            WriteAction::Create {
                content: b"created f2\n".to_vec(),
                mode: Some(0o644),
            },
        ),
        WriteFileItem::new(
            "f1.txt",
            VersionToken::from_digest(&d1), // STALE TOKEN!
            WriteAction::Replace {
                content: b"second update\n".to_vec(),
            },
        ),
    ];
    let res =
        committer.commit_batch_writes(&mut vfs, op2, Some(domain::AttemptId::new_v7()), &items);
    assert!(matches!(
        res,
        Err(VfsError::OptimisticConcurrencyError { .. })
    ));
    assert_eq!(vfs.current_head_sequence(), 1);
    assert!(vfs.get_file(std::path::Path::new("f2.txt")).is_none());

    // Verify batch head sequence in SQLite is STILL 1 and f2 was NOT committed
    let reloaded = BatchVfs::load_from_reader(&state_writer.reader(), batch_id).unwrap();
    assert_eq!(reloaded.current_head_sequence(), 1);
    assert!(reloaded.get_file(std::path::Path::new("f2.txt")).is_none());
}

#[test]
fn test_symlink_and_mode_change_lifecycle() {
    let (_tmp, state_writer, blob_store, enc_key, proj_id, ws_id, batch_id) = setup_env();

    let c1 = b"executable script\n";
    let d1 = blob_store
        .put_blob(proj_id, domain::BatchId::new_v7(), &enc_key, c1)
        .unwrap();
    state_writer
        .record_blob_reference(proj_id, &d1, c1.len() as u64)
        .unwrap();

    let entries = vec![(
        "script.sh".to_string(),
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

    let mut vfs = BatchVfs::load_from_reader(&state_writer.reader(), batch_id).unwrap();
    let committer =
        BatchHeadCommitter::new(blob_store.clone(), state_writer.clone(), enc_key.clone());

    // 1. Change mode to 0o755
    let op1 = OperationId::new_v7();
    let req_mode = state_store::AdmissionRequest::new(
        op1,
        proj_id,
        domain::ClientRequestId::new("req-mode"),
        "agent",
        "AGENT",
        "digest-mode",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req_mode).unwrap();
    let mode_item = WriteFileItem::new(
        "script.sh",
        VersionToken::from_digest(&d1),
        WriteAction::ChangeMode { new_mode: 0o755 },
    );
    committer
        .commit_batch_writes(
            &mut vfs,
            op1,
            Some(domain::AttemptId::new_v7()),
            &[mode_item],
        )
        .unwrap();

    // 2. Change symlink
    let op2 = OperationId::new_v7();
    let req_sym = state_store::AdmissionRequest::new(
        op2,
        proj_id,
        domain::ClientRequestId::new("req-sym"),
        "agent",
        "AGENT",
        "digest-sym",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req_sym).unwrap();
    let sym_item = WriteFileItem::new(
        "script.sh",
        VersionToken::from_digest(&d1),
        WriteAction::ChangeSymlink {
            new_target: "target/bin/script".to_string(),
        },
    );
    committer
        .commit_batch_writes(
            &mut vfs,
            op2,
            Some(domain::AttemptId::new_v7()),
            &[sym_item],
        )
        .unwrap();
    let sym_entry = vfs.get_file(std::path::Path::new("script.sh")).unwrap();
    assert!(sym_entry.is_symlink());
    assert_eq!(sym_entry.symlink_target(), Some("target/bin/script"));

    // Read symlink target bytes from blob store directly
    let target_bytes = blob_store
        .get_blob(proj_id, &enc_key, sym_entry.blob_digest())
        .unwrap();
    assert_eq!(target_bytes, b"target/bin/script");

    // Reconstruct VFS from DB
    let reloaded = BatchVfs::load_from_reader(&state_writer.reader(), batch_id).unwrap();
    let reloaded_entry = reloaded
        .get_file(std::path::Path::new("script.sh"))
        .unwrap();
    assert!(reloaded_entry.is_symlink());
    assert_eq!(reloaded_entry.symlink_target(), Some("target/bin/script"));
}

#[test]
fn test_multi_file_patch_crash_isolation_ae10() {
    // Subprocess fault-injection test proving atomicity across crash boundaries (AE10)
    if std::env::var("CRASH_TEST_SUBPROCESS").is_ok() {
        let db_path = std::env::var("CRASH_DB_PATH").unwrap();
        let blob_dir = std::env::var("CRASH_BLOB_DIR").unwrap();
        let proj_id = ProjectId::from_uuid(
            uuid::Uuid::parse_str(&std::env::var("CRASH_PROJ_ID").unwrap()).unwrap(),
        );
        let ws_id = WorkspaceId::from_uuid(
            uuid::Uuid::parse_str(&std::env::var("CRASH_WS_ID").unwrap()).unwrap(),
        );
        let batch_id = BatchId::from_uuid(
            uuid::Uuid::parse_str(&std::env::var("CRASH_BATCH_ID").unwrap()).unwrap(),
        );

        let hmac_key = b"test-hmac-key-123456789012345678".to_vec();
        let enc_key = b"test-aes-key-1234567890123456789".to_vec();
        let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
        let mut quota_config = QuotaConfig::default();
        quota_config.total_quota_bytes = 10 * 1024 * 1024;
        quota_config.min_recovery_reserve_bytes = 1024 * 1024; // 1 MiB reserve for test tempdir
        let quota = Arc::new(QuotaManager::new(quota_config));
        let blob_store = Arc::new(BlobStore::new(&blob_dir, quota).unwrap());
        let coordinator =
            content_store::CrossStoreCoordinator::new(blob_store.clone(), state_writer.clone())
                .with_fault_injection(FaultInjectionPoint::CrashBeforeSqliteCommit);

        let op_id = OperationId::from_uuid(
            uuid::Uuid::parse_str(&std::env::var("CRASH_OP_ID").unwrap()).unwrap(),
        );
        let change = domain::ChangeBlob {
            change_id: domain::ChangeBlobId::new_v7(),
            project_id: proj_id,
            workspace_id: ws_id,
            batch_id,
            operation_id: op_id,
            attempt_id: Some(domain::AttemptId::new_v7()),
            parent_revision: 0,
            sequence: 1,
            change_type: domain::ChangeType::Create,
            original_path: PathBuf::from("crashed_file.txt"),
            resolved_path: PathBuf::from("crashed_file.txt"),
            project_relative_path: PathBuf::from("crashed_file.txt"),
            before_blob: None,
            after_blob: None,
            patch_blob: None,
            before_metadata: None,
            after_metadata: None,
            format_decision_source: None,
            created_at: time::OffsetDateTime::now_utc(),
        };

        let mutation = content_store::PreparedMutation {
            change,
            key: enc_key,
            before_bytes: None,
            after_bytes: Some(b"crashed content".to_vec()),
            patch_bytes: None,
        };

        // This should crash with exit code 99
        let _ = coordinator.commit_prepared_mutations(batch_id, op_id, Some(0), &[mutation]);
        return;
    }

    let (tmp, state_writer, _blob_store, _enc_key, proj_id, ws_id, batch_id) = setup_env();
    state_writer
        .create_batch(batch_id, ws_id, proj_id, None)
        .unwrap();
    let op_id = OperationId::new_v7();
    let req_crash = state_store::AdmissionRequest::new(
        op_id,
        proj_id,
        domain::ClientRequestId::new("req-crash"),
        "agent",
        "AGENT",
        "digest-crash",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req_crash).unwrap();

    let exe = std::env::current_exe().expect("Failed to get current test exe");
    let status = std::process::Command::new(exe)
        .arg("test_multi_file_patch_crash_isolation_ae10")
        .arg("--")
        .arg("--exact")
        .arg("--nocapture")
        .env("CRASH_TEST_SUBPROCESS", "1")
        .env("CRASH_DB_PATH", tmp.path().join("state.db"))
        .env("CRASH_BLOB_DIR", tmp.path().join("blobs"))
        .env("CRASH_PROJ_ID", proj_id.to_string())
        .env("CRASH_WS_ID", ws_id.to_string())
        .env("CRASH_BATCH_ID", batch_id.to_string())
        .env("CRASH_OP_ID", op_id.to_string())
        .status()
        .expect("Failed to run subprocess");

    assert_eq!(
        status.code(),
        Some(99),
        "Subprocess should have crashed before SQLite commit"
    );

    // Reopen SQLite reader and verify no ChangeBlobs exist and intent is in PREPARING
    // Reopen SQLite connection on test db path to verify no ChangeBlobs exist and intent is in PREPARING
    let db_path = tmp.path().join("state.db");
    let reader = rusqlite::Connection::open(&db_path).unwrap();
    let mut stmt = reader
        .prepare("SELECT count(*) FROM change_blobs WHERE batch_id = ?1")
        .unwrap();
    let count: i64 = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(
        count, 0,
        "No partial ChangeBlobs may be visible after crash!"
    );
    let mut intent_stmt = reader
        .prepare("SELECT state FROM mutation_intents WHERE batch_id = ?1")
        .unwrap();
    let state: String = intent_stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(
        state, "PREPARING",
        "Mutation intent must remain in PREPARING!"
    );
}
