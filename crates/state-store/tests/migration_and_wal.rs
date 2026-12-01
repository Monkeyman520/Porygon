use domain::{
    BatchId, BatchState, ClaimGeneration, ClientRequestId, OperationId, OperationState, ProjectId,
    WorkspaceId,
};
use rusqlite::Connection;
use state_store::migrations::{MIGRATIONS, compute_checksum};
use state_store::{
    AdmissionRequest, ProjectRegistrationRequest, StateStoreError, StateStoreWriter,
};
use tempfile::NamedTempFile;

#[test]
fn test_migrations_fresh_and_incremental_v2_to_v3() {
    let tmp = NamedTempFile::new().unwrap();

    // 1. Manually apply up to migration 2 on a raw SQLite connection to simulate a pre-existing v2 database
    {
        let conn = Connection::open(tmp.path()).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;",
        )
        .unwrap();

        conn.execute(
            "CREATE TABLE IF NOT EXISTS _schema_migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                checksum TEXT NOT NULL,
                applied_at TEXT NOT NULL
            )",
            [],
        )
        .unwrap();

        for m in MIGRATIONS.iter().filter(|m| m.version <= 2) {
            let checksum = compute_checksum(m.sql);
            conn.execute_batch(m.sql).unwrap();
            let now = time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default();
            conn.execute(
                "INSERT INTO _schema_migrations (version, name, checksum, applied_at) VALUES (?1, ?2, ?3, ?4)",
                (&m.version, &m.name, &checksum, &now),
            )
            .unwrap();
        }

        // Verify version 2 is recorded and column git_commit_hash does NOT exist yet
        let mut stmt = conn
            .prepare("SELECT max(version) FROM _schema_migrations")
            .unwrap();
        let max_v: u32 = stmt.query_row([], |r| r.get(0)).unwrap();
        assert_eq!(max_v, 2);

        let col_check = conn.prepare("SELECT git_commit_hash FROM workspaces");
        assert!(col_check.is_err()); // Column doesn't exist yet!
    }

    // 2. Now open with StateStoreWriter: this triggers apply_migrations incrementally upgrading v2 -> v3
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();
    let writer = StateStoreWriter::new(tmp.path(), hmac_key).unwrap();

    // 3. Verify migration v3 and v4 were applied incrementally without checksum mismatch
    let reader = Connection::open(tmp.path()).unwrap();
    let mut stmt = reader
        .prepare("SELECT max(version) FROM _schema_migrations")
        .unwrap();
    let max_v: u32 = stmt.query_row([], |r| r.get(0)).unwrap();
    assert_eq!(max_v, 10);
    let op_payload_cols = reader.prepare("SELECT method, payload_json FROM operations");
    assert!(op_payload_cols.is_ok());
    let approvals_tbl = reader.prepare("SELECT approval_id, review_artifact_digest FROM approvals");
    assert!(approvals_tbl.is_ok());

    let batch_head_col = reader.prepare("SELECT head_revision FROM batches");
    assert!(batch_head_col.is_ok());
    let cb_lineage_cols = reader.prepare("SELECT parent_revision, attempt_id FROM change_blobs");
    assert!(cb_lineage_cols.is_ok());
    let wt_journal = reader.prepare("SELECT worktree_id, status FROM worktree_journal");
    assert!(wt_journal.is_ok());
    let host_calls =
        reader.prepare("SELECT host_call_id, suspension_sequence FROM monty_host_calls");
    assert!(host_calls.is_ok());
    let pub_journal =
        reader.prepare("SELECT journal_id, step, target_file_id FROM publish_journal");
    assert!(pub_journal.is_ok());
    let pub_barriers = reader.prepare("SELECT batch_id, barrier FROM publish_barriers");
    assert!(pub_barriers.is_ok());
    // 4. Verify atomic registration persistence with git_commit_hash succeeds on the migrated database
    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let git_sha = "a1b2c3d4e5f60123456789abcdef0123456789ab".to_string();

    let req = ProjectRegistrationRequest::new(
        proj_id,
        "Migrated Project",
        ws_id,
        "/migrated/path",
        "vol-1234",
        "STRONG_WRITABLE",
        Some(git_sha.clone()),
    );
    writer.register_project_and_workspace(req).unwrap();

    let mut stmt = reader
        .prepare("SELECT git_commit_hash FROM workspaces WHERE workspace_id = ?1")
        .unwrap();
    let stored_sha: String = stmt
        .query_row(rusqlite::params![ws_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(stored_sha, git_sha);
}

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

#[test]
fn test_create_batch_with_baseline_transaction_rollback_on_entry_failure() {
    let tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();
    let writer = StateStoreWriter::new(tmp.path(), hmac_key).unwrap();

    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let req = ProjectRegistrationRequest::new(
        proj_id,
        "Rollback Project",
        ws_id,
        "/test/rollback",
        "vol-rollback",
        "READ_ONLY_COMPAT",
        None,
    );
    writer.register_project_and_workspace(req).unwrap();

    let batch_id = domain::BatchId::new_v7();
    // Construct two entries with duplicate primary keys (batch_id, relative_path)
    // to trigger an explicit SQLite constraint failure on the second entry during the entries loop
    let entries = vec![
        (
            "path/one.txt".to_string(),
            "digest-one".to_string(),
            100,
            false,
            false,
        ),
        (
            "path/one.txt".to_string(),
            "digest-two".to_string(),
            200,
            true,
            false,
        ), // PRIMARY KEY violation!
    ];

    // Call create_batch_with_baseline - MUST fail when inserting second entry
    let res = writer.create_batch_with_baseline(
        batch_id,
        ws_id,
        proj_id,
        domain::BatchState::Open,
        Some("abc1234".to_string()),
        entries,
    );
    assert!(res.is_err());

    // Prove transaction atomicity: batch record (step 1) AND entry 1 (step 2a) MUST be completely rolled back!
    let reader = Connection::open(tmp.path()).unwrap();
    let mut stmt = reader
        .prepare("SELECT COUNT(*) FROM batches WHERE batch_id = ?1")
        .unwrap();
    let count_batches: i64 = stmt
        .query_row([batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(
        count_batches, 0,
        "Batch row must be rolled back on entry insertion failure!"
    );

    let mut entry_stmt = reader
        .prepare("SELECT COUNT(*) FROM baseline_entries WHERE batch_id = ?1")
        .unwrap();
    let count_entries: i64 = entry_stmt
        .query_row([batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(
        count_entries, 0,
        "First entry must be rolled back on second entry collision!"
    );
}

#[test]
fn test_admit_operation_on_unregistered_project_fails_with_project_not_found() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();
    let writer = StateStoreWriter::new(tmp.path(), hmac_key).unwrap();

    let unregistered_proj_id = ProjectId::new_v7();
    let admission_req = state_store::AdmissionRequest::new(
        domain::OperationId::new_v7(),
        unregistered_proj_id,
        domain::ClientRequestId::new("test-client-req-1"),
        "test-principal",
        "AGENT",
        "test-digest-sha256",
    );

    let res = writer.admit_operation(admission_req);
    assert!(res.is_err());
    match res.unwrap_err() {
        StateStoreError::ProjectNotFound(id) => {
            assert_eq!(id, unregistered_proj_id);
        }
        other => panic!("Expected StateStoreError::ProjectNotFound, got {other:?}"),
    }
}
