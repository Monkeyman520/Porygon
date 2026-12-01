#![allow(unused)]
use domain::{BatchId, ProjectId, WorkspaceId};
use mcp_adapter::client::AgentClient;
use mcp_adapter::protocol::JsonRpcResponse;
use mcp_adapter::server::McpStdioServer;
use state_store::StateStoreWriter;
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tempfile::tempdir;

#[test]
fn test_true_stdio_path_idempotent_retry_deduplication() {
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
        .register_project(project_id, "stdio-dedup-proj")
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
    let endpoint_name = format!(r"\\.\pipe\porygon_stdio_dedup_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let endpoint_name = format!("/tmp/porygon_stdio_dedup_{}.sock", uuid::Uuid::now_v7());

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
        "mcp-stdio-agent",
        project_id,
        Some(workspace_id),
    );

    let mut server = McpStdioServer::new(client).with_batch(batch_id);

    let fixed_request_id = "stdio-retry-token-8888";

    // Prepare line-delimited JSON-RPC stdio input with two consecutive duplicate tool calls
    let req1 = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "write_file",
            "arguments": {
                "path": "test.txt",
                "expected_before_token": "nonexistent",
                "content": "hello world",
                "client_request_id": fixed_request_id
            }
        }
    });

    let req2 = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "write_file",
            "arguments": {
                "path": "test.txt",
                "expected_before_token": "nonexistent",
                "content": "hello world",
                "client_request_id": fixed_request_id
            }
        }
    });

    let input_bytes = format!("{}\n{}\n", req1, req2);
    let mut output_bytes = Vec::new();

    // Execute the real stdio server loop over memory streams
    server
        .run_stdio(input_bytes.as_bytes(), &mut output_bytes)
        .unwrap();

    let output_str = String::from_utf8(output_bytes).unwrap();
    let lines: Vec<&str> = output_str
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        2,
        "Server must emit exactly two JSON-RPC response lines"
    );

    // Verify response 1
    let resp1: JsonRpcResponse =
        serde_json::from_str(lines[0]).expect("Line 1 must be valid JSON-RPC");
    assert_eq!(resp1.id, serde_json::json!(1));
    assert_eq!(resp1.result.as_ref().unwrap()["isError"], false);

    // Verify response 2
    let resp2: JsonRpcResponse =
        serde_json::from_str(lines[1]).expect("Line 2 must be valid JSON-RPC");
    assert_eq!(resp2.id, serde_json::json!(2));
    assert_eq!(resp2.result.as_ref().unwrap()["isError"], false);

    // Assert that the daemon state store admitted exactly one operation for the shared client_request_id
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM operations WHERE client_request_id = ?1",
            rusqlite::params![fixed_request_id],
            |row| row.get(0),
        )
        .unwrap();

    assert_eq!(
        count, 1,
        "State store must contain exactly one admitted operation for duplicated stdio token"
    );

    let _ = server_handle.join();
}

#[test]
fn test_stdio_path_unregistered_project_wire_shape() {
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

    let unregistered_project = ProjectId::new_v7();

    #[cfg(windows)]
    let endpoint_name = format!(r"\\.\pipe\porygon_stdio_wire_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let endpoint_name = format!("/tmp/porygon_stdio_wire_{}.sock", uuid::Uuid::now_v7());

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
        "mcp-stdio-agent",
        unregistered_project,
        None,
    );

    let mut server = McpStdioServer::new(client);

    let call_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 42,
        "method": "tools/call",
        "params": {
            "name": "read_file",
            "arguments": {
                "path": "test.txt",
                "client_request_id": "stdio-unreg-test"
            }
        }
    });

    let input_bytes = format!("{}\n", call_req);
    let mut output_bytes = Vec::new();

    server
        .run_stdio(input_bytes.as_bytes(), &mut output_bytes)
        .unwrap();

    let output_str = String::from_utf8(output_bytes).unwrap();
    let resp: JsonRpcResponse =
        serde_json::from_str(output_str.trim()).expect("Must be valid JSON-RPC");

    // Wire Shape Verification for MCP Stdio:
    assert_eq!(resp.id, serde_json::json!(42));
    assert!(resp.error.is_none());
    let result = resp.result.unwrap();
    assert_eq!(result["isError"], true);
    assert_eq!(result["_meta"]["error_code"], "PROJECT_NOT_FOUND");
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not registered")
    );

    let _ = server_handle.join();
}
