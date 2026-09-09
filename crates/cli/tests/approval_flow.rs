use cli::{ApprovalCommand, ControlClient, OutputFormat, RevealCommand, RevealError};
use daemon::DaemonCoordinator;
use domain::{BatchId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::sync::Arc;
use tempfile::TempDir;

#[test]
fn test_cli_approval_flow_and_user_presence_enforcement() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    let hmac_key = b"test-hmac-key-123456789012345678".to_vec();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();

    state_writer
        .register_project(proj_id, "test-cli-proj")
        .unwrap();
    state_writer
        .register_workspace(ws_id, proj_id, "/root", "vol-1", "STRONG_WRITABLE")
        .unwrap();
    state_writer
        .create_batch(batch_id, ws_id, proj_id, None)
        .unwrap();

    let coordinator = DaemonCoordinator::new(state_writer.clone(), &blob_dir, 5, 5);
    let client = ControlClient::new(r"\\.\pipe\porygon_control", "operator@example.com");

    let artifact_digest = "art-sha256-11112222";
    let manifest_digest = "man-sha256-33334444";

    // 1. Without user presence confirmation -> fails immediately with UserPresenceDenied
    let err_no_presence = ApprovalCommand::grant_approval(
        &client,
        &coordinator,
        proj_id,
        batch_id,
        artifact_digest,
        manifest_digest,
        false,
        false, // NOT confirmed!
    ).unwrap_err();

    assert!(matches!(err_no_presence, cli::commands::approval::CommandError::UserPresenceDenied));

    // 2. With user presence confirmation -> succeeds and durably admits operation in state store
    let (approval, op_id) = ApprovalCommand::grant_approval(
        &client,
        &coordinator,
        proj_id,
        batch_id,
        artifact_digest,
        manifest_digest,
        false,
        true, // Confirmed!
    ).unwrap();

    assert_eq!(approval.batch_id, batch_id.to_string());
    assert_eq!(approval.canonical_artifact_digest, artifact_digest);
    assert_eq!(approval.user_principal, "operator@example.com");

    // Verify operation was durably admitted in the database
    let reader = state_writer.open_reader().unwrap();
    let mut stmt = reader
        .prepare("SELECT state FROM operations WHERE operation_id = ?1")
        .unwrap();
    let state_in_db: String = stmt
        .query_row(rusqlite::params![op_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(state_in_db, "RECEIVED");

    // 3. Render approval in Table format
    let rendered = ApprovalCommand::render_approval(&approval, OutputFormat::Table);
    assert!(rendered.contains(&batch_id.to_string()));
    assert!(rendered.contains("operator@example.com"));
    assert!(rendered.contains("art-sha256-11112222"));
}

#[test]
fn test_cli_audited_secret_reveal() {
    let client = ControlClient::new(r"\\.\pipe\porygon_control", "security_officer");
    let secret_bytes = b"SUPER_CONFIDENTIAL_API_KEY_9999";

    // 1. Attempt reveal without user presence -> fails
    let mut sink = Vec::new();
    let err = RevealCommand::reveal_to_sink(
        &client,
        "api_key_prod",
        secret_bytes,
        "stdout",
        false, // NOT confirmed!
        &mut sink,
    ).unwrap_err();

    assert!(matches!(err, RevealError::UserPresenceRequired));
    assert!(sink.is_empty());

    // 2. Confirmed user presence -> streams directly to sink and generates audit event
    let audit_event = RevealCommand::reveal_to_sink(
        &client,
        "api_key_prod",
        secret_bytes,
        "stdout",
        true, // Confirmed!
        &mut sink,
    ).unwrap();

    // Verify secret bytes were streamed to sink
    assert_eq!(sink, secret_bytes);

    // CRITICAL SECURITY INVARIANT: The audit event does NOT contain raw secret bytes!
    let serialized_audit = serde_json::to_string(&audit_event).unwrap();
    assert!(!serialized_audit.contains("SUPER_CONFIDENTIAL_API_KEY_9999"));
    assert_eq!(audit_event.operator_principal, "security_officer");
    assert_eq!(audit_event.secret_identifier, "api_key_prod");
    assert!(!audit_event.secret_sha256.is_empty());
}
