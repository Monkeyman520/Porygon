#![allow(unused)]
use daemon::DaemonCoordinator;
use daemon::ipc::auth::{
    AuthError, EndpointRole, PeerIdentity, SessionIssuer, verify_method_permission,
};
use domain::ProjectId;
use state_store::StateStoreWriter;
use std::sync::Arc;
use std::thread;

fn verified_peer(fingerprint: &str) -> PeerIdentity {
    PeerIdentity {
        pid: 4242,
        user_identifier: fingerprint.to_string(),
        is_same_user_logon: true,
        fingerprint: fingerprint.to_string(),
        identity_verified: true,
    }
}

#[test]
fn test_agent_role_rejected_for_p0_control_methods() {
    for method in [
        "publish_batch",
        "reveal_secret",
        "backup_create",
        "backup_verify",
        "run_gc",
        "get_review_artifact",
        "list_batches",
        "storage_status",
    ] {
        assert!(
            matches!(
                verify_method_permission(EndpointRole::Agent, method),
                Err(AuthError::UnauthorizedMethod { .. })
            ),
            "Agent role must be rejected for control method '{method}'"
        );
        assert!(
            verify_method_permission(EndpointRole::Control, method).is_ok(),
            "Control role must be permitted for '{method}'"
        );
    }
}

#[test]
fn test_client_forged_control_token_rejected_ae9() {
    let issuer = SessionIssuer::new(b"daemon-secret-32-bytes-padded!!!!".to_vec());
    let peer = verified_peer("sid-operator");

    // Client-minted token with claimed Control role and empty/wrong MAC is rejected.
    let forged = daemon::ipc::auth::SessionToken {
        token_id: "forged-ctl".into(),
        role: EndpointRole::Control,
        principal: "attacker".into(),
        expires_at: time::OffsetDateTime::now_utc() + time::Duration::hours(1),
        peer_fingerprint: peer.fingerprint.clone(),
        endpoint_path: r"\\.\pipe\control".into(),
        mac: "deadbeef".repeat(8),
    };
    let err = issuer
        .verify(EndpointRole::Control, r"\\.\pipe\control", &peer, &forged)
        .unwrap_err();
    assert!(matches!(
        err,
        AuthError::InvalidSessionMac | AuthError::UnknownSession(_)
    ));
}

#[test]
fn test_issued_session_role_and_peer_binding() {
    let issuer = SessionIssuer::new(b"daemon-secret-32-bytes-padded!!!!".to_vec());
    let peer = verified_peer("sid-agent");

    let agent_token = issuer
        .issue(
            EndpointRole::Agent,
            "agent-tool",
            &peer,
            r"\\.\pipe\agent",
            3600,
        )
        .unwrap();

    // Valid on Agent endpoint + matching peer
    assert!(
        issuer
            .verify(EndpointRole::Agent, r"\\.\pipe\agent", &peer, &agent_token)
            .is_ok()
    );

    // Cross-endpoint reuse rejected
    let err = issuer
        .verify(
            EndpointRole::Control,
            r"\\.\pipe\control",
            &peer,
            &agent_token,
        )
        .unwrap_err();
    assert!(matches!(err, AuthError::AudienceMismatch { .. }));

    // Different peer rejected
    let other = verified_peer("sid-other");
    let err = issuer
        .verify(EndpointRole::Agent, r"\\.\pipe\agent", &other, &agent_token)
        .unwrap_err();
    assert!(matches!(err, AuthError::PeerBindingMismatch));
}

#[test]
fn test_control_session_requires_verified_peer() {
    let issuer = SessionIssuer::new(b"daemon-secret-32-bytes-padded!!!!".to_vec());
    let unverified = PeerIdentity::unverified(99);
    let err = issuer
        .issue(
            EndpointRole::Control,
            "operator",
            &unverified,
            r"\\.\pipe\control",
            3600,
        )
        .unwrap_err();
    assert!(matches!(err, AuthError::RoleSeparationUnproven));
}

#[test]
fn test_method_permission_control_methods() {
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
    assert!(verify_method_permission(EndpointRole::Control, "approve_batch").is_ok());
    assert!(verify_method_permission(EndpointRole::Control, "register_project").is_ok());
}

#[test]
fn test_agent_dispatcher_rejects_forged_token() {
    let temp_dir = tempfile::tempdir().unwrap();
    let db_path = temp_dir.path().join("state.db");
    let blob_dir = temp_dir.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
    let coordinator = Arc::new(DaemonCoordinator::new(state_writer, &blob_dir, 10, 10));
    let peer = verified_peer("sid-agent-live");
    let endpoint = r"\\.\pipe\porygon_agent_test";
    let dispatcher =
        daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(coordinator.clone(), endpoint)
            .with_peer_identity(peer.clone());

    // Issue a real agent session, then try to use a forged control-looking token.
    let issued = coordinator
        .issue_session(EndpointRole::Agent, "agent-tool", &peer, endpoint, 3600)
        .unwrap();

    let forged = daemon::ipc::auth::SessionToken {
        token_id: issued.token_id.clone(),
        role: EndpointRole::Control, // claim control
        principal: issued.principal.clone(),
        expires_at: issued.expires_at,
        peer_fingerprint: issued.peer_fingerprint.clone(),
        endpoint_path: issued.endpoint_path.clone(),
        mac: issued.mac.clone(), // MAC is over Control claim -> invalid or mismatch
    };

    let req = daemon::ipc::agent_protocol::AgentRpcRequest {
        id: "req-forged".into(),
        token: forged,
        method: "get_operation_status".into(),
        project_id: ProjectId::new_v7(),
        workspace_id: None,
        batch_id: None,
        client_request_id: domain::ClientRequestId::new("req-forged-1"),
        request_digest: "digest".into(),
        payload: serde_json::json!({}),
    };
    let resp = dispatcher.handle_request(req);
    assert!(!resp.success);
    let code = resp.error.as_ref().unwrap().code.as_str();
    assert!(code == "AUTH_FAILED" || code == "ROLE_SEPARATION_UNPROVEN");

    // Valid issued session works for get_operation_status (NOT_FOUND is fine)
    let ok_req = daemon::ipc::agent_protocol::AgentRpcRequest {
        id: "req-ok".into(),
        token: issued,
        method: "get_operation_status".into(),
        project_id: ProjectId::new_v7(),
        workspace_id: None,
        batch_id: None,
        client_request_id: domain::ClientRequestId::new("req-ok-1"),
        request_digest: "digest".into(),
        payload: serde_json::json!({}),
    };
    let ok_resp = dispatcher.handle_request(ok_req);
    // Either NOT_FOUND (success=false) or AUTH failure - must not be AUTH_FAILED if token good
    if !ok_resp.success {
        let code = ok_resp.error.as_ref().unwrap().code.as_str();
        assert_eq!(code, "NOT_FOUND", "expected NOT_FOUND, got {code}");
    }
}

#[cfg(windows)]
#[test]
fn test_windows_named_pipe_has_verified_identity() {
    use daemon::ipc::endpoint_windows::{WindowsPipeServer, connect_named_pipe};
    use daemon::ipc::framing::{read_frame, write_frame};
    let pipe_name = format!(r"\\.\pipe\porygon_test_pipe_{}", uuid::Uuid::now_v7());
    let pipe_name_clone = pipe_name.clone();

    let (ready_tx, ready_rx) = std::sync::mpsc::channel();

    let server_thread = thread::spawn(move || {
        let server = WindowsPipeServer::new(&pipe_name_clone).unwrap();
        ready_tx.send(()).unwrap();
        let mut stream = server.accept().unwrap();
        let id = stream.identity();
        assert!(id.pid > 0);
        // Identity must come from the client token, not a hardcoded same-user claim.
        assert!(
            id.identity_verified,
            "client token SID must be verified; got {:?}",
            id
        );
        assert!(!id.user_identifier.is_empty() && id.user_identifier != "current_user_session");

        let payload = read_frame(&mut stream, 1024 * 1024).unwrap();
        assert_eq!(payload, b"HELLO_DAEMON_RPC");
        write_frame(&mut stream, b"ACK_RESPONSE").unwrap();
        stream.disconnect();
    });

    ready_rx.recv().unwrap();
    let mut client_file = connect_named_pipe(&pipe_name).unwrap();
    write_frame(&mut client_file, b"HELLO_DAEMON_RPC").unwrap();
    let response = read_frame(&mut client_file, 1024 * 1024).unwrap();
    assert_eq!(response, b"ACK_RESPONSE");
    server_thread.join().unwrap();
}

#[test]
fn test_control_ipc_session_open_and_register() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();

    let repo_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();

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

    let reg_result = client
        .register_project(Some("My IPC Project"), &repo_dir)
        .unwrap();
    assert!(!reg_result.project_id.to_string().is_empty());
    assert!(!reg_result.workspace_id.to_string().is_empty());
    assert_eq!(reg_result.canonical_root, repo_dir.canonicalize().unwrap());
    assert!(!reg_result.volume_id.is_empty());
    assert!(!reg_result.git_head_commit.is_empty());

    // Session must have been daemon-issued (has non-empty MAC).
    let token = client
        .session_token()
        .expect("session issued after register");
    assert!(!token.mac.is_empty());
    assert_eq!(token.role, EndpointRole::Control);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let proj_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM projects WHERE project_id = ?1",
            rusqlite::params![reg_result.project_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(proj_count, 1);

    let non_git_dir = tmp.path().join("non_git");
    std::fs::create_dir_all(&non_git_dir).unwrap();
    let err_res = client.register_project(Some("Fail Project"), &non_git_dir);
    assert!(err_res.is_err());
    let err_str = err_res.unwrap_err().to_string();
    assert!(err_str.contains("REGISTRATION_FAILED"));

    listener.stop();
}
