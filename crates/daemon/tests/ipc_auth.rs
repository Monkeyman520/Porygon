use daemon::ipc::auth::{
    AuthError, EndpointRole, SessionToken, verify_method_permission, verify_session_role,
};
use std::thread;
use daemon::DaemonCoordinator;
use domain::{BatchId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::sync::Arc;

#[test]
fn test_same_user_impersonation_rejection_ae9() {
    // 1. Agent token presented to Agent endpoint -> Success
    let agent_token = SessionToken::new("tok-agent", EndpointRole::Agent, "agent-tool", 3600);
    assert!(verify_session_role(EndpointRole::Agent, &agent_token).is_ok());

    // 2. Control token presented to Control endpoint -> Success
    let control_token = SessionToken::new("tok-ctl", EndpointRole::Control, "operator", 3600);
    assert!(verify_session_role(EndpointRole::Control, &control_token).is_ok());

    // 3. AE9: Even though running under the same user, an Agent token presented to the Control endpoint MUST FAIL!
    let err_agent_on_control =
        verify_session_role(EndpointRole::Control, &agent_token).unwrap_err();
    match err_agent_on_control {
        AuthError::AudienceMismatch { expected, actual } => {
            assert_eq!(expected, EndpointRole::Control);
            assert_eq!(actual, EndpointRole::Agent);
        }
        other => panic!("Expected AudienceMismatch, got {:?}", other),
    }

    // 4. A Control token presented to an Agent endpoint MUST also be rejected (no cross-role reuse)
    let err_control_on_agent =
        verify_session_role(EndpointRole::Agent, &control_token).unwrap_err();
    match err_control_on_agent {
        AuthError::AudienceMismatch { expected, actual } => {
            assert_eq!(expected, EndpointRole::Agent);
            assert_eq!(actual, EndpointRole::Control);
        }
        other => panic!("Expected AudienceMismatch, got {:?}", other),
    }

    // 5. Method permission checks: privileged control methods (register_project, approve_batch)
    // are rejected on Agent role even if client bypasses session role check
    assert!(verify_method_permission(EndpointRole::Agent, "read_file").is_ok());
    assert!(verify_method_permission(EndpointRole::Agent, "write_file").is_ok());
    assert!(matches!(
        verify_method_permission(EndpointRole::Agent, "approve_batch"),
        Err(AuthError::UnauthorizedMethod { .. })
    ));
    assert!(matches!(
        verify_method_permission(EndpointRole::Agent, "register_project"),
        Err(AuthError::UnauthorizedMethod { .. })
    ));

    // Control role can invoke privileged control methods
    assert!(verify_method_permission(EndpointRole::Control, "approve_batch").is_ok());
    assert!(verify_method_permission(EndpointRole::Control, "register_project").is_ok());
}

#[test]
fn test_agent_dispatcher_rejects_expired_and_control_tokens_on_query_methods() {
    let temp_dir = tempfile::tempdir().unwrap();
    let db_path = temp_dir.path().join("state.db");
    let blob_dir = temp_dir.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();

    let state_writer =
        std::sync::Arc::new(state_store::StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
    let coordinator = std::sync::Arc::new(daemon::DaemonCoordinator::new(
        state_writer,
        &blob_dir,
        10,
        10,
    ));
    let dispatcher = daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(coordinator);

    // 1. Expired token on get_operation_status
    let mut expired_token = SessionToken::new("tok-expired", EndpointRole::Agent, "operator", 0);
    expired_token.expires_at = time::OffsetDateTime::now_utc() - time::Duration::seconds(10);

    let req_expired = daemon::ipc::agent_protocol::AgentRpcRequest {
        id: "req-1".to_string(),
        token: expired_token,
        method: "get_operation_status".to_string(),
        project_id: domain::ProjectId::new_v7(),
        workspace_id: None,
        batch_id: None,
        client_request_id: domain::ClientRequestId::new("req-id-expired"),
        request_digest: "digest".to_string(),
        payload: serde_json::json!({}),
    };

    let resp_expired = dispatcher.handle_request(req_expired);
    assert!(!resp_expired.success);
    assert_eq!(resp_expired.error.as_ref().unwrap().code, "AUTH_FAILED");
    assert!(
        resp_expired
            .error
            .as_ref()
            .unwrap()
            .message
            .contains("expired")
    );

    // 2. Control role token presented to Agent query endpoint (get_batch_status)
    let control_token = SessionToken::new("tok-ctl", EndpointRole::Control, "operator", 3600);
    let req_control = daemon::ipc::agent_protocol::AgentRpcRequest {
        id: "req-2".to_string(),
        token: control_token,
        method: "get_batch_status".to_string(),
        project_id: domain::ProjectId::new_v7(),
        workspace_id: None,
        batch_id: Some(domain::BatchId::new_v7()),
        client_request_id: domain::ClientRequestId::new("req-id-ctl"),
        request_digest: "digest".to_string(),
        payload: serde_json::json!({}),
    };

    let resp_control = dispatcher.handle_request(req_control);
    assert!(!resp_control.success);
    assert_eq!(resp_control.error.as_ref().unwrap().code, "AUTH_FAILED");
    assert!(
        resp_control
            .error
            .as_ref()
            .unwrap()
            .message
            .contains("Audience mismatch")
    );
}

#[cfg(windows)]
#[test]
fn test_windows_named_pipe_duplex_framing_and_auth() {
    use daemon::ipc::endpoint_windows::{WindowsPipeServer, connect_named_pipe};
    use daemon::ipc::framing::{read_frame, write_frame};
    let pipe_name = format!(r"\\.\pipe\porygon_test_pipe_{}", uuid::Uuid::now_v7());
    let pipe_name_clone = pipe_name.clone();

    let (ready_tx, ready_rx) = std::sync::mpsc::channel();

    let server_thread = thread::spawn(move || {
        let server = WindowsPipeServer::new(&pipe_name_clone).unwrap();
        ready_tx.send(()).unwrap();
        let mut stream = server.accept().unwrap();
        assert!(stream.identity().pid > 0);
        assert!(stream.identity().is_same_user_logon);

        // Read framed request
        let payload = read_frame(&mut stream, 1024 * 1024).unwrap();
        assert_eq!(payload, b"HELLO_DAEMON_RPC");

        // Send framed response
        write_frame(&mut stream, b"ACK_RESPONSE").unwrap();
        stream.disconnect();
    });

    // Wait until pipe server is created and listening
    ready_rx.recv().unwrap();

    // Client connects
    let mut client_file = connect_named_pipe(&pipe_name).unwrap();
    write_frame(&mut client_file, b"HELLO_DAEMON_RPC").unwrap();
    let response = read_frame(&mut client_file, 1024 * 1024).unwrap();
    assert_eq!(response, b"ACK_RESPONSE");

    server_thread.join().unwrap();
}

#[test]
fn test_control_ipc_query_batch_trace_and_ownership_validation() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();

    let hmac_key = b"secret-test-hmac-key-12345678901".to_vec();
    let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());

    let proj_id = ProjectId::new_v7();
    state_writer.register_project(proj_id, "IPC Trace Project").unwrap();

    let ws_id = WorkspaceId::new_v7();
    state_writer
        .register_workspace(ws_id, proj_id, "/trace/workspace", "vol-1", "STRONG_WRITABLE")
        .unwrap();

    let batch_id = BatchId::new_v7();
    state_writer.create_batch(batch_id, ws_id, proj_id, None).unwrap();

    let coordinator = Arc::new(DaemonCoordinator::new(state_writer, &blob_dir, 10, 10));

    #[cfg(windows)]
    let ctl_pipe = format!(r"\\.\pipe\porygon_ctl_trace_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let ctl_pipe = format!("/tmp/porygon_ctl_trace_{}.sock", uuid::Uuid::now_v7());

    let mut listener = daemon::ipc::ControlEndpointListener::new(&ctl_pipe);
    listener.start(coordinator).unwrap();

    let client = daemon::ipc::ControlClient::new(&ctl_pipe, "control-operator");

    // 1. Valid query over Control IPC returns authentic trace
    let trace = client.query_batch_trace(proj_id, batch_id).unwrap();
    assert_eq!(trace.batch_id, batch_id);
    assert_eq!(trace.project_id, proj_id);

    // 2. Project mismatch returns error
    let other_proj_id = ProjectId::new_v7();
    let mismatch_res = client.query_batch_trace(other_proj_id, batch_id);
    assert!(mismatch_res.is_err());
    let err_str = mismatch_res.unwrap_err().to_string();
    assert!(err_str.contains("PROJECT_MISMATCH"));

    // 3. Nonexistent batch returns NOT_FOUND error
    let missing_batch = BatchId::new_v7();
    let not_found_res = client.query_batch_trace(proj_id, missing_batch);
    assert!(not_found_res.is_err());
    let not_found_str = not_found_res.unwrap_err().to_string();
    assert!(not_found_str.contains("NOT_FOUND"));

    // 4. Agent role token attempting query_batch_trace must fail with auth/method rejection
    let agent_token = SessionToken::new("tok-agent-illicit", EndpointRole::Agent, "agent-untrusted", 3600);
    assert!(verify_method_permission(EndpointRole::Agent, "query_batch_trace").is_err());
    assert!(verify_session_role(EndpointRole::Control, &agent_token).is_err());

    listener.stop();
}

#[test]
fn test_control_ipc_register_project() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();

    let repo_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();

    // Initialize git repo
    let status = std::process::Command::new("git")
        .arg("init")
        .current_dir(&repo_dir)
        .status()
        .expect("git init failed");
    assert!(status.success());
    std::fs::write(repo_dir.join("README.md"), b"# Test Project\n").unwrap();
    let runner = git_engine::ConstrainedGitRunner::default();
    runner.run_git(&repo_dir, &["add", "README.md"]).unwrap();
    runner
        .run_git(
            &repo_dir,
            &[
                "-c",
                "user.name=Author",
                "-c",
                "user.email=author@example.com",
                "commit",
                "-m",
                "Initial commit",
            ],
        )
        .unwrap();

    let hmac_key = b"secret-test-hmac-key-12345678901".to_vec();
    let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
    let coordinator = Arc::new(DaemonCoordinator::new(state_writer, &blob_dir, 10, 10));

    #[cfg(windows)]
    let ctl_pipe = format!(r"\\.\pipe\porygon_ctl_reg_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let ctl_pipe = format!("/tmp/porygon_ctl_reg_{}.sock", uuid::Uuid::now_v7());

    let mut listener = daemon::ipc::ControlEndpointListener::new(&ctl_pipe);
    listener.start(coordinator).unwrap();

    let client = daemon::ipc::ControlClient::new(&ctl_pipe, "control-operator");

    // 1. Valid registration over Control IPC
    let reg_result = client
        .register_project(Some("My IPC Project"), &repo_dir)
        .unwrap();
    assert!(!reg_result.project_id.to_string().is_empty());
    assert!(!reg_result.workspace_id.to_string().is_empty());
    assert_eq!(
        reg_result.canonical_root,
        repo_dir.canonicalize().unwrap()
    );
    assert!(!reg_result.volume_id.is_empty());
    assert!(!reg_result.git_head_commit.is_empty());

    // Assert persistent state store records in SQLite
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let proj_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM projects WHERE project_id = ?1",
            rusqlite::params![reg_result.project_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(proj_count, 1, "Project record must be persisted in state store");

    let ws_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM workspaces WHERE workspace_id = ?1 AND project_id = ?2",
            rusqlite::params![
                reg_result.workspace_id.to_string(),
                reg_result.project_id.to_string()
            ],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(ws_count, 1, "Workspace record must be persisted in state store");

    // 2. Non-git directory fails closed with error
    let non_git_dir = tmp.path().join("non_git");
    std::fs::create_dir_all(&non_git_dir).unwrap();
    let err_res = client.register_project(Some("Fail Project"), &non_git_dir);
    assert!(err_res.is_err());
    let err_str = err_res.unwrap_err().to_string();
    assert!(err_str.contains("REGISTRATION_FAILED"));

    listener.stop();
}
