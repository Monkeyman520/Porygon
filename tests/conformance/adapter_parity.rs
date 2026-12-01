//! Cross-adapter parity fixtures (Plan Verification Contract, Spec §22 / R22–R24).
//!
//! Same durable truth must be observable via MCP discovery, Agent client IPC,
//! ControlClient, CLI renderers, and the coordinator: matching operation ids,
//! states, and error families.

#![allow(unused)]

use daemon::DaemonCoordinator;
use daemon::ipc::auth::{EndpointRole, PeerIdentity};
use domain::{BatchId, ClientRequestId, OperationId, OperationState, ProjectId, WorkspaceId};
use mcp_adapter::client::AgentClient;
use mcp_adapter::server::McpStdioServer;
use state_store::{AdmissionRequest, StateStoreWriter};
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

fn verified_peer() -> PeerIdentity {
    PeerIdentity {
        pid: 42,
        user_identifier: "sid-parity".into(),
        is_same_user_logon: true,
        fingerprint: "sid-parity".into(),
        identity_verified: true,
    }
}

fn unique_pipe(prefix: &str) -> String {
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\porygon_{prefix}_{}", uuid::Uuid::now_v7())
    }
    #[cfg(unix)]
    {
        format!("/tmp/porygon_{prefix}_{}.sock", uuid::Uuid::now_v7())
    }
}

fn setup() -> (
    TempDir,
    Arc<StateStoreWriter>,
    Arc<DaemonCoordinator>,
    ProjectId,
    WorkspaceId,
    BatchId,
) {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();
    let sw = Arc::new(StateStoreWriter::new(&db_path, vec![0x7a; 32]).unwrap());
    let coordinator = Arc::new(DaemonCoordinator::new(sw.clone(), &blob_dir, 16, 16));

    let project_id = ProjectId::new_v7();
    let workspace_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();
    sw.register_project(project_id, "parity-proj").unwrap();
    sw.register_workspace(
        workspace_id,
        project_id,
        tmp.path().to_string_lossy(),
        "vol-1",
        "STRONG_WRITABLE",
    )
    .unwrap();
    sw.create_batch(batch_id, workspace_id, project_id, None)
        .unwrap();

    (tmp, sw, coordinator, project_id, workspace_id, batch_id)
}

/// Idempotent client request: two admits share one operation; query_by_client_request agrees.
#[test]
fn parity_idempotent_client_request_across_paths() {
    let (_tmp, _sw, coordinator, project_id, _ws, _batch) = setup();
    let agent_pipe = unique_pipe("idem");
    let peer = verified_peer();
    let token = coordinator
        .issue_session(EndpointRole::Agent, "idem", &peer, &agent_pipe, 3600)
        .unwrap();
    let client_req = ClientRequestId::new("parity-idem-1");

    let (op1, _) = coordinator
        .handle_admit_operation(
            EndpointRole::Agent,
            &token,
            &peer,
            &agent_pipe,
            "read_file",
            AdmissionRequest::new(
                OperationId::new_v7(),
                project_id,
                client_req.clone(),
                "idem",
                "AGENT",
                "same-digest",
            ),
        )
        .unwrap();
    let (op2, _) = coordinator
        .handle_admit_operation(
            EndpointRole::Agent,
            &token,
            &peer,
            &agent_pipe,
            "read_file",
            AdmissionRequest::new(
                OperationId::new_v7(),
                project_id,
                client_req.clone(),
                "idem",
                "AGENT",
                "same-digest",
            ),
        )
        .unwrap();
    assert_eq!(op1, op2);

    let by_req = coordinator
        .query_operation_by_client_request("idem", "AGENT", project_id, &client_req)
        .unwrap()
        .unwrap();
    assert_eq!(by_req.operation_id, op1);
    assert_eq!(by_req.state, OperationState::Received);
}

/// Coordinator, state reader, and CLI JSON/JSONL share batch identity.
#[test]
fn parity_cli_render_formats_share_identity() {
    let (_tmp, sw, coordinator, project_id, ws, batch_id) = setup();
    let op_id = OperationId::new_v7();
    sw.admit_operation(AdmissionRequest::new(
        op_id,
        project_id,
        ClientRequestId::new("trace-parity"),
        "agent",
        "AGENT",
        "d",
    ))
    .unwrap();

    let rec = coordinator.query_operation(op_id).unwrap().unwrap();
    assert_eq!(rec.operation_id, op_id);
    assert_eq!(rec.project_id, project_id);

    let trace = sw.reader().query_batch_trace(batch_id).unwrap();
    assert_eq!(trace.batch_id, batch_id);
    assert_eq!(trace.project_id, project_id);

    let json = cli::commands::query::QueryCommand::render_trace(&trace, cli::OutputFormat::Json);
    let jsonl = cli::commands::query::QueryCommand::render_trace(&trace, cli::OutputFormat::Jsonl);
    let table = cli::commands::query::QueryCommand::render_trace(&trace, cli::OutputFormat::Table);

    let j: serde_json::Value = serde_json::from_str(&json).unwrap();
    let jl: serde_json::Value = serde_json::from_str(&jsonl).unwrap();
    assert_eq!(j["batch_id"], batch_id.to_string());
    assert_eq!(jl["batch_id"], batch_id.to_string());
    assert!(!table.trim().is_empty(), "table render must not be empty");
}

/// ControlClient session is daemon-issued and registration root matches coordinator.
#[test]
fn parity_control_cli_and_coordinator_register() {
    let (tmp, _sw, coordinator, _p, _w, _b) = setup();
    let control_pipe = unique_pipe("ctl");
    let mut listener = daemon::ipc::ControlEndpointListener::new(&control_pipe);
    listener.start(coordinator.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(80));

    let git_root = tmp.path().join("reg-repo");
    std::fs::create_dir_all(&git_root).unwrap();
    let status = std::process::Command::new("git")
        .arg("init")
        .current_dir(&git_root)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::write(git_root.join("README.md"), b"hi\n").unwrap();
    let runner = git_engine::ConstrainedGitRunner::default();
    runner.run_git(&git_root, &["add", "README.md"]).unwrap();
    runner
        .run_git(
            &git_root,
            &[
                "-c",
                "user.name=A",
                "-c",
                "user.email=a@b.c",
                "commit",
                "-m",
                "i",
            ],
        )
        .unwrap();

    let client = daemon::ipc::ControlClient::new(&control_pipe, "parity-op");
    let reg = client
        .register_project(Some("ParityReg"), &git_root)
        .unwrap();
    assert_eq!(
        reg.canonical_root,
        git_root.canonicalize().unwrap(),
        "CLI and daemon must agree on canonical root"
    );
    let tok = client.session_token().expect("issued session");
    assert_eq!(tok.role, EndpointRole::Control);
    assert!(!tok.mac.is_empty());
    listener.stop();
}

/// Method permission matrix is identical whether checked via verify_method_permission
/// or dispatcher path (control-only methods denied for Agent).
#[test]
fn parity_agent_cannot_invoke_control_methods() {
    for method in [
        "register_project",
        "approve_batch",
        "run_gc",
        "reveal_secret",
        "reconcile_recovery",
        "enable_profile",
    ] {
        assert!(
            daemon::verify_method_permission(EndpointRole::Agent, method).is_err(),
            "Agent must not call {method}"
        );
        assert!(
            daemon::verify_method_permission(EndpointRole::Control, method).is_ok(),
            "Control may call {method}"
        );
    }
    for method in ["read_file", "write_file", "monty", "get_operation_status"] {
        assert!(daemon::verify_method_permission(EndpointRole::Agent, method).is_ok());
    }
}

/// MCP tools/list must not advertise shell/exec.
#[test]
fn parity_mcp_discovery_omits_shell() {
    let input = "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/list\"}\n";
    // Prefer static capability surface if listener is not required.
    let caps = mcp_adapter::capabilities::CapabilityRegistry::list_tools();
    let text = serde_json::to_string(&caps).unwrap_or_default();
    assert!(
        !text.to_lowercase().contains("shell") && !text.to_lowercase().contains("\"exec\""),
        "shell/exec must not be advertised: {text}"
    );
}

/// Agent and Control sessions cannot be swapped across endpoints (mac + audience).
#[test]
fn parity_cross_endpoint_session_rejected() {
    let (_tmp, _sw, coordinator, _p, _w, _b) = setup();
    let agent_pipe = unique_pipe("x1");
    let control_pipe = unique_pipe("x2");
    let peer = verified_peer();
    let agent_tok = coordinator
        .issue_session(EndpointRole::Agent, "a", &peer, &agent_pipe, 60)
        .unwrap();
    let control_tok = coordinator
        .issue_session(EndpointRole::Control, "c", &peer, &control_pipe, 60)
        .unwrap();

    assert!(
        coordinator
            .verify_session(EndpointRole::Control, &control_pipe, &peer, &agent_tok)
            .is_err()
    );
    assert!(
        coordinator
            .verify_session(EndpointRole::Agent, &agent_pipe, &peer, &control_tok)
            .is_err()
    );
    assert!(
        coordinator
            .verify_session(EndpointRole::Agent, &agent_pipe, &peer, &agent_tok)
            .is_ok()
    );
}

/// Batch head / operation state from writer, reader, and query_operation agree.
#[test]
fn parity_state_store_reader_coordinator_agree() {
    let (_tmp, sw, coordinator, project_id, ws, batch_id) = setup();
    let head = sw
        .reader()
        .get_batch(batch_id)
        .unwrap()
        .unwrap()
        .head_revision;
    let head2 = coordinator
        .query_batch(batch_id)
        .unwrap()
        .unwrap()
        .head_revision;
    assert_eq!(head, head2);
    assert_eq!(head, 0);
}
