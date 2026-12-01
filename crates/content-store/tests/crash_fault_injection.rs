use content_store::{
    BlobStore, CrossStoreCoordinator, FaultInjectionPoint, PreparedMutation, QuotaConfig,
    QuotaManager, Reconciler,
};
use domain::{BatchId, ChangeBlob, ChangeBlobId, ChangeType, OperationId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use tempfile::{NamedTempFile, TempDir};

fn test_quota_manager(total: u64, reserve: u64) -> Arc<QuotaManager> {
    Arc::new(QuotaManager::new(QuotaConfig::for_test(total, reserve)))
}

// Subprocess entrypoint for real crash injection inside CrossStoreCoordinator
#[test]
fn test_subprocess_coordinator_crash_before_sqlite_commit() {
    if std::env::var("CRASH_COORDINATOR_SUBPROCESS").is_ok() {
        let root_dir = std::env::var("CRASH_TEST_DIR").unwrap();
        let db_path = std::env::var("CRASH_DB_PATH").unwrap();
        let proj_id_str = std::env::var("CRASH_PROJ_ID").unwrap();
        let ws_id_str = std::env::var("CRASH_WS_ID").unwrap();
        let batch_id_str = std::env::var("CRASH_BATCH_ID").unwrap();
        let op_id_str = std::env::var("CRASH_OP_ID").unwrap();

        let proj_id = ProjectId::from_uuid(uuid::Uuid::parse_str(&proj_id_str).unwrap());
        let ws_id = WorkspaceId::from_uuid(uuid::Uuid::parse_str(&ws_id_str).unwrap());
        let batch_id = BatchId::from_uuid(uuid::Uuid::parse_str(&batch_id_str).unwrap());
        let op_id = OperationId::from_uuid(uuid::Uuid::parse_str(&op_id_str).unwrap());

        let hmac_key = b"secret-audit-key-123456789012345".to_vec();
        let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
        let quota_manager = test_quota_manager(10 * 1024 * 1024, 64 * 1024);
        let blob_store = Arc::new(BlobStore::new(&root_dir, quota_manager).unwrap());

        let coordinator = CrossStoreCoordinator::new(blob_store, state_writer)
            .with_fault_injection(FaultInjectionPoint::CrashBeforeSqliteCommit);

        let key = b"my-key-for-linearization-32bytes";
        let before_data = b"Crash test before";
        let after_data = b"Crash test after";

        let (_before_env, before_digest) =
            content_store::EncryptedEnvelope::encrypt(key, proj_id, before_data, "file").unwrap();
        let (_after_env, after_digest) =
            content_store::EncryptedEnvelope::encrypt(key, proj_id, after_data, "file").unwrap();

        let change = ChangeBlob {
            change_id: ChangeBlobId::new_v7(),
            project_id: proj_id,
            workspace_id: ws_id,
            batch_id,
            operation_id: op_id,
            attempt_id: Some(domain::AttemptId::new_v7()),
            parent_revision: 0,
            sequence: 1,
            change_type: ChangeType::Replace,
            original_path: PathBuf::from("src/crashed.rs"),
            resolved_path: PathBuf::from("/root/src/crashed.rs"),
            project_relative_path: PathBuf::from("src/crashed.rs"),
            before_blob: Some(before_digest),
            after_blob: Some(after_digest),
            patch_blob: None,
            before_metadata: None,
            after_metadata: None,
            format_decision_source: None,
            created_at: time::OffsetDateTime::now_utc(),
        };

        let mutation = PreparedMutation {
            change,
            key: key.to_vec(),
            before_bytes: Some(before_data.to_vec()),
            after_bytes: Some(after_data.to_vec()),
            patch_bytes: None,
        };

        let _ = coordinator.commit_prepared_mutations(batch_id, op_id, Some(0), &[mutation]);
    }
}

#[test]
fn test_real_process_kill_fault_injection_and_reconciliation() {
    let blob_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key.clone()).unwrap());
    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();
    let op_id = OperationId::new_v7();

    state_writer
        .register_project(proj_id, "process-kill-proj")
        .unwrap();
    state_writer
        .register_workspace(ws_id, proj_id, "/root", "vol-1", "STRONG_WRITABLE")
        .unwrap();
    state_writer
        .create_batch(batch_id, ws_id, proj_id, None)
        .unwrap();

    let req = state_store::AdmissionRequest::new(
        op_id,
        proj_id,
        domain::ClientRequestId::new("req-crash"),
        "agent",
        "AGENT",
        "digest",
    );
    state_writer.admit_operation(req).unwrap();

    // Spawn child process with shared project ID, DB path, and directory
    let current_exe = std::env::current_exe().unwrap();
    let status = Command::new(current_exe)
        .arg("--exact")
        .arg("test_subprocess_coordinator_crash_before_sqlite_commit")
        .env("CRASH_COORDINATOR_SUBPROCESS", "1")
        .env("CRASH_TEST_DIR", blob_tmp.path().to_str().unwrap())
        .env("CRASH_DB_PATH", db_tmp.path().to_str().unwrap())
        .env("CRASH_PROJ_ID", proj_id.to_string())
        .env("CRASH_WS_ID", ws_id.to_string())
        .env("CRASH_BATCH_ID", batch_id.to_string())
        .env("CRASH_OP_ID", op_id.to_string())
        .status()
        .expect("Failed to execute subprocess");

    // Assert child process was killed right at FaultInjectionPoint::CrashBeforeSqliteCommit with exit code 99
    assert_eq!(status.code(), Some(99));

    // Completely drop prior writer handle and reboot fresh StateStore instance against same db file
    drop(state_writer);
    let _rebooted_state = StateStoreWriter::new(db_tmp.path(), hmac_key).unwrap();
    let reader = rusqlite::Connection::open(db_tmp.path()).unwrap();

    // A fresh store instance boots up (reboot/recovery scenario)
    let quota_manager = test_quota_manager(10 * 1024 * 1024, 64 * 1024);
    let recovered_store = BlobStore::new(blob_tmp.path(), quota_manager).unwrap();

    // Verify SQLite contains ZERO committed blob references
    let mut stmt = reader
        .prepare("SELECT count(*) FROM blobs WHERE project_id = ?1")
        .unwrap();
    let ref_count: i64 = stmt
        .query_row(rusqlite::params![proj_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(ref_count, 0);

    // Verify change_blobs has ZERO committed rows
    let mut stmt = reader
        .prepare("SELECT count(*) FROM change_blobs WHERE batch_id = ?1")
        .unwrap();
    let change_count: i64 = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(change_count, 0);

    // Verify intent in SQLite remained in 'PREPARING' state and was NEVER marked 'COMMITTED'
    let mut stmt = reader
        .prepare("SELECT state FROM mutation_intents WHERE batch_id = ?1")
        .unwrap();
    let intent_state: String = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(intent_state, "PREPARING");

    // Reconciler detects exactly the 2 unreferenced physical blobs (before & after) and quarantines them
    let report = Reconciler::verify_referenced_blobs(&recovered_store, proj_id, &[]).unwrap();
    assert_eq!(report.unreferenced_orphans_count, 2);
    assert_eq!(report.verified_blobs_count, 0);
}
