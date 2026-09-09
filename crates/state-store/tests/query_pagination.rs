use domain::{BatchId, OperationId, ProjectId, WorkspaceId};
use rusqlite::Connection;
use state_store::{CausalTraceProjector, CursorError, QuerySnapshotCursor};

#[test]
fn test_maced_cursor_verification_tampering_and_expiration() {
    let key = b"test-hmac-key-123456789012345678";

    // 1. Create valid cursor
    let cursor = QuerySnapshotCursor::new(
        key,
        "query-fp-1",
        "agent-scope",
        1,
        Some("op-123".to_string()),
        100, // watermark_sequence
        50,  // page_size
        3600,
    );

    // Initial verification succeeds
    assert!(cursor.verify(key, "query-fp-1", "agent-scope").is_ok());

    // 2. Tampering detection: changing query fingerprint fails
    assert!(matches!(
        cursor.verify(key, "tampered-query-fp", "agent-scope"),
        Err(CursorError::InvalidMac)
    ));

    // 3. Scope mismatch detection: presenting cursor with wrong auth scope fails
    assert!(matches!(
        cursor.verify(key, "query-fp-1", "control-scope"),
        Err(CursorError::ScopeMismatch { .. })
    ));

    // 4. Secret key mismatch detection
    let wrong_key = b"wrong-hmac-key-12345678901234567";
    assert!(matches!(
        cursor.verify(wrong_key, "query-fp-1", "agent-scope"),
        Err(CursorError::InvalidMac)
    ));

    // 5. Expiration detection
    let expired_cursor = QuerySnapshotCursor::new(
        key,
        "query-fp-1",
        "agent-scope",
        1,
        None,
        100,
        50,
        0, // 0 seconds lifetime -> expires immediately
    );
    // Sleep briefly to ensure time ticks past
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(matches!(
        expired_cursor.verify(key, "query-fp-1", "agent-scope"),
        Err(CursorError::Expired(_))
    ));
}

#[test]
fn test_unified_causal_trace_projection_ae12() {
    let mut conn = Connection::open_in_memory().unwrap();
    state_store::apply_migrations(&mut conn).unwrap();

    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();
    let op_id = OperationId::new_v7();

    // 1. Populate batch lifecycle across tables
    conn.execute(
        "INSERT INTO projects (project_id, name, created_at) VALUES (?1, 'test-proj', '2026-01-01')",
        rusqlite::params![proj_id.to_string()],
    ).unwrap();
    conn.execute(
        "INSERT INTO workspaces (workspace_id, project_id, canonical_root, volume_id, security_grade, created_at)
         VALUES (?1, ?2, '/r', 'v', 'STRONG_WRITABLE', '2026-01-01')",
        rusqlite::params![ws_id.to_string(), proj_id.to_string()],
    ).unwrap();
    conn.execute(
        "INSERT INTO batches (batch_id, workspace_id, project_id, state, base_commit_hash, head_revision, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'SEALED', 'commit-base-sha', 2, '2026-01-01', '2026-01-01')",
        rusqlite::params![batch_id.to_string(), ws_id.to_string(), proj_id.to_string()],
    ).unwrap();
    conn.execute(
        "INSERT INTO operations (operation_id, project_id, workspace_id, batch_id, client_request_id, principal, capability_audience, request_digest, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'cr-lifecycle', 'agent', 'AGENT', 'req-dig', 'SUCCEEDED', '2026-01-01', '2026-01-01')",
        rusqlite::params![op_id.to_string(), proj_id.to_string(), ws_id.to_string(), batch_id.to_string()],
    ).unwrap();

    // Insert 2 ChangeBlobs for this operation
    conn.execute(
        "INSERT INTO change_blobs (
            change_id, project_id, workspace_id, batch_id, operation_id, sequence,
            change_type, original_path, resolved_path, project_relative_path,
            before_blob, after_blob, patch_blob, format_decision_source, parent_revision, attempt_id, created_at
         ) VALUES ('cb-1', ?1, ?2, ?3, ?4, 1, 'Create', 'src/lib.rs', 'src/lib.rs', 'src/lib.rs', NULL, 'blob-after-1', NULL, 'editorconfig', 0, 'att-1', '2026-01-01')",
        rusqlite::params![proj_id.to_string(), ws_id.to_string(), batch_id.to_string(), op_id.to_string()],
    ).unwrap();

    conn.execute(
        "INSERT INTO change_blobs (
            change_id, project_id, workspace_id, batch_id, operation_id, sequence,
            change_type, original_path, resolved_path, project_relative_path,
            before_blob, after_blob, patch_blob, format_decision_source, parent_revision, attempt_id, created_at
         ) VALUES ('cb-2', ?1, ?2, ?3, ?4, 2, 'Replace', 'src/lib.rs', 'src/lib.rs', 'src/lib.rs', 'blob-after-1', 'blob-after-2', NULL, 'editorconfig', 1, 'att-1', '2026-01-01')",
        rusqlite::params![proj_id.to_string(), ws_id.to_string(), batch_id.to_string(), op_id.to_string()],
    ).unwrap();

    // 2. Query full unified causal trace in one single call (AE12)
    let trace = CausalTraceProjector::query_batch_trace(&conn, batch_id).unwrap();

    assert_eq!(trace.batch_id, batch_id);
    assert_eq!(trace.project_id, proj_id);
    assert_eq!(trace.workspace_id, ws_id);
    assert_eq!(trace.batch_state, "SEALED");
    assert_eq!(trace.base_commit_hash.as_deref(), Some("commit-base-sha"));
    assert_eq!(trace.head_revision, 2);

    assert_eq!(trace.operations.len(), 1);
    let op_trace = &trace.operations[0];
    assert_eq!(op_trace.operation_id, op_id);
    assert_eq!(op_trace.state, "SUCCEEDED");
    assert_eq!(op_trace.client_request_id, "cr-lifecycle");

    assert_eq!(op_trace.changes.len(), 2);
    assert_eq!(op_trace.changes[0].change_id, "cb-1");
    assert_eq!(op_trace.changes[0].sequence, 1);
    assert_eq!(op_trace.changes[0].change_type, "Create");
    assert_eq!(
        op_trace.changes[0].after_blob.as_deref(),
        Some("blob-after-1")
    );

    assert_eq!(op_trace.changes[1].change_id, "cb-2");
    assert_eq!(op_trace.changes[1].sequence, 2);
    assert_eq!(op_trace.changes[1].change_type, "Replace");
    assert_eq!(
        op_trace.changes[1].before_blob.as_deref(),
        Some("blob-after-1")
    );
    assert_eq!(
        op_trace.changes[1].after_blob.as_deref(),
        Some("blob-after-2")
    );
}
