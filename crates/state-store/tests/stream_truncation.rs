use domain::{AttemptId, OperationId};
use rusqlite::Connection;
use state_store::{ChunkStatus, MAX_STREAM_BYTES_PER_ATTEMPT, StreamKind, StreamStore};

#[test]
fn test_stream_append_and_10mib_truncation_bounding() {
    let mut conn = Connection::open_in_memory().unwrap();
    state_store::apply_migrations(&mut conn).unwrap();

    let op_id = OperationId::new_v7();
    let att_id = AttemptId::new_v7();

    // Register project, workspace, batch, and operation to satisfy foreign keys
    let proj_id = domain::ProjectId::new_v7();
    let ws_id = domain::WorkspaceId::new_v7();
    let batch_id = domain::BatchId::new_v7();

    conn.execute(
        "INSERT INTO projects (project_id, name, created_at) VALUES (?1, 'p', '2026-01-01')",
        rusqlite::params![proj_id.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO workspaces (workspace_id, project_id, canonical_root, volume_id, security_grade, created_at)
         VALUES (?1, ?2, '/r', 'v', 'STRONG_WRITABLE', '2026-01-01')",
        rusqlite::params![ws_id.to_string(), proj_id.to_string()],
    ).unwrap();
    conn.execute(
        "INSERT INTO batches (batch_id, workspace_id, project_id, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'OPEN', '2026-01-01', '2026-01-01')",
        rusqlite::params![batch_id.to_string(), ws_id.to_string(), proj_id.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO operations (operation_id, project_id, client_request_id, principal, capability_audience, request_digest, state, created_at, updated_at)
         VALUES (?1, ?2, 'cr-1', 'p', 'A', 'd', 'RUNNING', '2026-01-01', '2026-01-01')",
        rusqlite::params![op_id.to_string(), proj_id.to_string()],
    ).unwrap();

    // 1. Append normal chunks (Sequence 1 & 2)
    let chunk1 = StreamStore::append_chunk(
        &conn,
        op_id,
        att_id,
        StreamKind::Stdout,
        1,
        b"hello stdout line 1\n",
    )
    .unwrap();
    assert_eq!(chunk1.status, ChunkStatus::Complete);
    assert_eq!(chunk1.sequence, 1);

    let chunk2 = StreamStore::append_chunk(
        &conn,
        op_id,
        att_id,
        StreamKind::Stdout,
        2,
        b"hello stdout line 2\n",
    )
    .unwrap();
    assert_eq!(chunk2.status, ChunkStatus::Complete);
    assert_eq!(chunk2.sequence, 2);

    // 2. Append chunk that pushes cumulative bytes over 10 MiB limit
    // Create a payload larger than MAX_STREAM_BYTES_PER_ATTEMPT
    let large_payload = vec![b'x'; (MAX_STREAM_BYTES_PER_ATTEMPT + 1024) as usize];
    let chunk3 =
        StreamStore::append_chunk(&conn, op_id, att_id, StreamKind::Stdout, 3, &large_payload)
            .unwrap();

    assert_eq!(chunk3.status, ChunkStatus::Truncated);
    assert_eq!(chunk3.sequence, 3);
    assert!(chunk3.byte_count <= MAX_STREAM_BYTES_PER_ATTEMPT);

    // 3. Read stream back and verify chunks are ordered and prior chunks are not lost
    let stream = StreamStore::read_stream(&conn, att_id, StreamKind::Stdout).unwrap();
    assert_eq!(stream.len(), 3);
    assert_eq!(
        stream[0].payload_bytes.as_deref(),
        Some(&b"hello stdout line 1\n"[..])
    );
    assert_eq!(
        stream[1].payload_bytes.as_deref(),
        Some(&b"hello stdout line 2\n"[..])
    );
    assert_eq!(stream[2].status, ChunkStatus::Truncated);
}
