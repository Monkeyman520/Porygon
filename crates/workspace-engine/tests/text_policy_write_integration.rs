use content_store::{BlobStore, QuotaConfig, QuotaManager};
use domain::{BatchId, BatchState, OperationId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;
use text_policy::TextPolicyEngine;
use workspace_engine::{BatchHeadCommitter, BatchVfs, VersionToken, WriteAction, WriteFileItem};

#[test]
fn test_write_action_text_policy_integration_and_decision_source() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // 1. Write an EditorConfig demanding CRLF and final newline
    fs::write(
        root.join(".editorconfig"),
        "[*]\nend_of_line = crlf\ninsert_final_newline = true\n",
    )
    .unwrap();

    let db_path = root.join("state.db");
    let blob_dir = root.join("blobs");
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
        .register_project(proj_id, "test-policy-integration-project")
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

    let entries = vec![];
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

    // Initialize committer WITH the text policy engine!
    let policy_engine = Arc::new(TextPolicyEngine::new(root));
    let committer =
        BatchHeadCommitter::new(blob_store.clone(), state_writer.clone(), enc_key.clone())
            .with_text_policy(policy_engine);

    // 1. Create file with LF bytes: policy should normalize to CRLF and append final newline
    let op1 = OperationId::new_v7();
    let att1 = domain::AttemptId::new_v7();
    let req1 = state_store::AdmissionRequest::new(
        op1,
        proj_id,
        domain::ClientRequestId::new("req-policy-1"),
        "agent",
        "AGENT",
        "digest-policy-1",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req1).unwrap();

    let create_item = WriteFileItem::new(
        "src/hello.txt",
        VersionToken::nonexistent(),
        WriteAction::Create {
            content: b"hello\nworld".to_vec(),
            mode: Some(0o644),
        },
    );

    committer
        .commit_batch_writes(&mut vfs, op1, Some(att1), &[create_item])
        .unwrap();

    // Read back content to verify normalization occurred at write-time
    let file_resp = committer
        .read_file(
            &vfs,
            workspace_engine::ReadFileRequest::new("src/hello.txt"),
        )
        .unwrap();
    assert_eq!(file_resp.content, b"hello\r\nworld\r\n");

    // Verify format_decision_source in SQLite change_blobs
    let mut stmt = reader
        .prepare(
            "SELECT format_decision_source FROM change_blobs WHERE batch_id = ?1 AND sequence = 1",
        )
        .unwrap();
    let source: String = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(source, "editorconfig");

    // 2. Patch file: verify patch also records policy attribution and preserves formatting
    let op2 = OperationId::new_v7();
    let att2 = domain::AttemptId::new_v7();
    let req2 = state_store::AdmissionRequest::new(
        op2,
        proj_id,
        domain::ClientRequestId::new("req-policy-2"),
        "agent",
        "AGENT",
        "digest-policy-2",
    )
    .with_workspace(ws_id)
    .with_batch(batch_id);
    state_writer.admit_operation(req2).unwrap();

    let patch_item = WriteFileItem::new(
        "src/hello.txt",
        file_resp.version_token,
        WriteAction::Patch {
            search_content: b"world".to_vec(),
            replacement: b"porygon".to_vec(),
        },
    );

    committer
        .commit_batch_writes(&mut vfs, op2, Some(att2), &[patch_item])
        .unwrap();

    let patched_resp = committer
        .read_file(
            &vfs,
            workspace_engine::ReadFileRequest::new("src/hello.txt"),
        )
        .unwrap();
    assert_eq!(patched_resp.content, b"hello\r\nporygon\r\n");

    let mut stmt2 = reader
        .prepare(
            "SELECT format_decision_source FROM change_blobs WHERE batch_id = ?1 AND sequence = 2",
        )
        .unwrap();
    let source2: String = stmt2
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(source2, "editorconfig");
}
