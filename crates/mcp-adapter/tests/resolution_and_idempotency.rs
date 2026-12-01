#![allow(unused)]
use domain::{BatchId, ProjectId, WorkspaceId};
use mcp_adapter::client::AgentClient;
use mcp_adapter::protocol::JsonRpcRequest;
use mcp_adapter::server::McpStdioServer;
use state_store::StateStoreWriter;
use std::fs;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tempfile::tempdir;

#[test]
fn test_mcp_unregistered_project_returns_project_not_found_meta() {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("state.db");
    let blob_dir = temp_dir.path().join("blobs");
    fs::create_dir_all(&blob_dir).unwrap();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
    let coordinator = Arc::new(daemon::DaemonCoordinator::new(
        state_writer.clone(),
        &blob_dir,
        10,
        10,
    ));

    // Register valid project A
    let registered_proj = ProjectId::new_v7();
    state_writer
        .register_project(registered_proj, "proj-a")
        .unwrap();

    // Create unregistered project B
    let unregistered_proj = ProjectId::new_v7();

    #[cfg(windows)]
    let endpoint_name = format!(r"\\.\pipe\porygon_agent_reg_test_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let endpoint_name = format!("/tmp/porygon_agent_reg_test_{}.sock", uuid::Uuid::now_v7());

    let endpoint_clone = endpoint_name.clone();
    let dispatcher = Arc::new(daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
        coordinator.clone(),
        endpoint_clone.clone(),
    ));

    let coordinator_for_server = coordinator.clone();
    let server_handle = thread::spawn(move || {
        let coordinator = coordinator_for_server;
        #[cfg(windows)]
        {
            use daemon::ipc::endpoint_windows::WindowsPipeServer;
            let pipe_server = WindowsPipeServer::new(&endpoint_clone).unwrap();
            if let Ok(mut stream) = pipe_server.accept() {
                let d = daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
                    coordinator.clone(),
                    endpoint_clone.clone(),
                )
                .with_peer_identity(stream.identity().clone());
                d.serve_connection(&mut stream);
                stream.disconnect();
            }
        }
        #[cfg(unix)]
        {
            use daemon::ipc::endpoint_linux::LinuxUnixServer;
            let unix_server = LinuxUnixServer::new(&endpoint_clone).unwrap();
            if let Ok((stream, identity)) = unix_server.accept() {
                let d = daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
                    coordinator.clone(),
                    endpoint_clone.clone(),
                )
                .with_peer_identity(identity);
                d.serve_connection(stream);
            }
        }
    });

    thread::sleep(Duration::from_millis(50));

    let client = AgentClient::new(
        &endpoint_name,
        "mcp-agent-test",
        unregistered_proj, // Target is unregistered!
        None,
    );

    let mut server = McpStdioServer::new(client);

    let call_req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Some(serde_json::json!(1)),
        method: "tools/call".to_string(),
        params: Some(serde_json::json!({
            "name": "read_file",
            "arguments": {
                "path": "test.txt",
                "client_request_id": "test-unregistered-req-1"
            }
        })),
    };

    let resp = server
        .handle_request(call_req)
        .expect("Response must be returned");
    assert!(
        resp.error.is_none(),
        "Tool failures must return JSON-RPC success with isError=true"
    );

    let result = resp.result.expect("Result must be present");
    assert_eq!(result["isError"], true);
    assert_eq!(result["_meta"]["error_code"], "PROJECT_NOT_FOUND");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("not registered"));

    let _ = server_handle.join();
}

#[test]
fn test_mcp_client_request_id_preservation_and_deduplication() {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("state.db");
    let blob_dir = temp_dir.path().join("blobs");
    fs::create_dir_all(&blob_dir).unwrap();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
    let coordinator = Arc::new(daemon::DaemonCoordinator::new(
        state_writer.clone(),
        &blob_dir,
        10,
        10,
    ));

    let project_id = ProjectId::new_v7();
    let workspace_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();

    state_writer
        .register_project(project_id, "dedup-proj")
        .unwrap();
    state_writer
        .register_workspace(
            workspace_id,
            project_id,
            temp_dir.path().to_string_lossy(),
            "vol-1",
            "SANDBOXED",
        )
        .unwrap();
    state_writer
        .create_batch(batch_id, workspace_id, project_id, None)
        .unwrap();

    #[cfg(windows)]
    let endpoint_name = format!(
        r"\\.\pipe\porygon_agent_dedup_test_{}",
        uuid::Uuid::now_v7()
    );
    #[cfg(unix)]
    let endpoint_name = format!(
        "/tmp/porygon_agent_dedup_test_{}.sock",
        uuid::Uuid::now_v7()
    );

    let endpoint_clone = endpoint_name.clone();
    let dispatcher = Arc::new(daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
        coordinator.clone(),
        endpoint_clone.clone(),
    ));

    let coordinator_for_server = coordinator.clone();
    let server_handle = thread::spawn(move || {
        let coordinator = coordinator_for_server;
        #[cfg(windows)]
        {
            use daemon::ipc::endpoint_windows::WindowsPipeServer;
            let pipe_server = WindowsPipeServer::new(&endpoint_clone).unwrap();
            for _ in 0..2 {
                if let Ok(mut stream) = pipe_server.accept() {
                    let d = daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
                        coordinator.clone(),
                        endpoint_clone.clone(),
                    )
                    .with_peer_identity(stream.identity().clone());
                    d.serve_connection(&mut stream);
                    stream.disconnect();
                }
            }
        }
        #[cfg(unix)]
        {
            use daemon::ipc::endpoint_linux::LinuxUnixServer;
            let unix_server = LinuxUnixServer::new(&endpoint_clone).unwrap();
            for _ in 0..2 {
                if let Ok((stream, identity)) = unix_server.accept() {
                    let d = daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
                        coordinator.clone(),
                        endpoint_clone.clone(),
                    )
                    .with_peer_identity(identity);
                    d.serve_connection(stream);
                }
            }
        }
    });

    thread::sleep(Duration::from_millis(50));

    let client = AgentClient::new(
        &endpoint_name,
        "mcp-agent-test",
        project_id,
        Some(workspace_id),
    );

    let mut server = McpStdioServer::new(client).with_batch(batch_id);

    let fixed_request_id = "caller-dedup-token-7777";

    // 1. First invocation
    let call_req1 = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Some(serde_json::json!(1)),
        method: "tools/call".to_string(),
        params: Some(serde_json::json!({
            "name": "write_file",
            "arguments": {
                "path": "hello.txt",
                "expected_before_token": "nonexistent",
                "content": "first content",
                "client_request_id": fixed_request_id
            }
        })),
    };

    let resp1 = server
        .handle_request(call_req1)
        .expect("Response 1 returned");
    assert_eq!(resp1.result.as_ref().unwrap()["isError"], false);

    // 2. Second invocation with identical client_request_id (retry)
    let call_req2 = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Some(serde_json::json!(2)),
        method: "tools/call".to_string(),
        params: Some(serde_json::json!({
            "name": "write_file",
            "arguments": {
                "path": "hello.txt",
                "expected_before_token": "nonexistent",
                "content": "first content",
                "client_request_id": fixed_request_id
            }
        })),
    };

    let resp2 = server
        .handle_request(call_req2)
        .expect("Response 2 returned");
    assert_eq!(resp2.result.as_ref().unwrap()["isError"], false);

    // Assert that the daemon dispatcher deduplicated and returned the same operation
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let op_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM operations WHERE client_request_id = ?1",
            rusqlite::params![fixed_request_id],
            |row| row.get(0),
        )
        .unwrap();

    assert_eq!(
        op_count, 1,
        "Exactly one operation must be admitted for fixed client_request_id"
    );

    let _ = server_handle.join();
}

#[test]
fn test_mcp_adapter_binary_fail_fast_in_unconfigured_dir() {
    let empty_temp = tempdir().unwrap();

    // Spawn mcp-adapter binary in an unconfigured directory
    let cargo_bin = env!("CARGO_BIN_EXE_mcp-adapter");
    let output = Command::new(cargo_bin)
        .current_dir(empty_temp.path())
        .env_remove("PROJECT_ID")
        .env_remove("PORYGON_PROJECT_ID")
        .output()
        .expect("Failed to execute mcp-adapter");

    // Exit code must be non-zero (status 1)
    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(1));

    // Stdout must be strictly 0 bytes (stdout purity)
    assert!(
        output.stdout.is_empty(),
        "Stdout must be completely empty on startup failure"
    );

    // Stderr must contain actionable diagnostic pointing to porygon project register
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("porygon project register"),
        "Stderr must guide user to register: {stderr}"
    );
}
