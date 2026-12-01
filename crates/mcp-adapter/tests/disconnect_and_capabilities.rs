#![allow(unused)]
use domain::{BatchId, ClientRequestId, ProjectId, WorkspaceId};
use mcp_adapter::capabilities::CapabilityRegistry;
use mcp_adapter::client::AgentClient;
use mcp_adapter::server::McpStdioServer;
use std::io::Cursor;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[test]
fn test_capability_filtering_acceptance() {
    // Acceptance criterion 3:
    // MCP `tools/list` returns only `read_file`, `write_file`, `git`, `monty`, and batch tools;
    // `shell`, `approve`, `reveal`, and `register_project` are absent.
    let tools = CapabilityRegistry::list_tools();
    let tool_names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();

    assert_eq!(
        tool_names,
        vec!["read_file", "write_file", "git", "monty", "batch"]
    );

    assert!(!CapabilityRegistry::is_tool_permitted("shell"));
    assert!(!CapabilityRegistry::is_tool_permitted("exec"));
    assert!(!CapabilityRegistry::is_tool_permitted("approve"));
    assert!(!CapabilityRegistry::is_tool_permitted("reveal"));
    assert!(!CapabilityRegistry::is_tool_permitted("register_project"));
    assert!(!CapabilityRegistry::is_tool_permitted("run_gc"));
}

#[test]
fn test_disconnect_survival_and_eof() {
    let temp_dir = tempfile::tempdir().unwrap();
    let db_path = temp_dir.path().join("state.db");
    let blob_dir = temp_dir.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();

    let state_writer =
        Arc::new(state_store::StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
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
        .register_project(project_id, "test-disconnect-proj")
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
    let endpoint_name = format!(r"\\.\pipe\porygon_agent_test_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let endpoint_name = format!("/tmp/porygon_agent_test_{}.sock", uuid::Uuid::now_v7());

    let endpoint_clone = endpoint_name.clone();
    let dispatcher = Arc::new(daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
        coordinator.clone(),
        endpoint_clone.clone(),
    ));
    let dispatcher_clone = dispatcher.clone();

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

    // 1. Adapter 1 starts, submits a Monty transformation operation, and exits on EOF
    let client1 = AgentClient::new(
        &endpoint_name,
        "agent-worker-1",
        project_id,
        Some(workspace_id),
    );
    let mut adapter1 = McpStdioServer::new(client1).with_batch(batch_id);

    let input1 = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"monty\",\"arguments\":{\"code\":\"def transform(): pass\"}}}\n"
    );
    let mut out1 = Vec::new();
    adapter1
        .run_stdio(Cursor::new(input1.as_bytes()), &mut out1)
        .unwrap();

    let out_str1 = String::from_utf8(out1).unwrap();
    let lines1: Vec<&str> = out_str1.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines1.len(), 2);
    let monty_resp: serde_json::Value = serde_json::from_str(lines1[1]).unwrap();
    assert_eq!(monty_resp["id"], 2);
    assert_eq!(monty_resp["result"]["isError"], false);
    let content_text = monty_resp["result"]["content"][0]["text"].as_str().unwrap();
    let inner_json: serde_json::Value = serde_json::from_str(content_text).unwrap();
    let op_id_str = inner_json["operation_id"].as_str().unwrap();
    let op_id = domain::OperationId::from_uuid(uuid::Uuid::parse_str(op_id_str).unwrap());

    // 2. Simulate worker completing operation in background
    let claim_gen = state_writer.claim_operation(op_id, 30).unwrap();
    state_writer
        .update_operation_state(
            op_id,
            claim_gen,
            domain::OperationState::Succeeded,
            Some(r#"{"transformed_files":["foo.py"],"status":"OK"}"#.to_string()),
            None,
        )
        .unwrap();

    // 3. Adapter 2 spawns, connects, and queries batch and operation status
    let client2 = AgentClient::new(
        &endpoint_name,
        "agent-worker-1",
        project_id,
        Some(workspace_id),
    );
    let mut adapter2 = McpStdioServer::new(client2).with_batch(batch_id);

    let input2 = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{\"name\":\"batch\",\"arguments\":{\"action\":\"status\"}}}\n"
    );
    let mut out2 = Vec::new();
    adapter2
        .run_stdio(Cursor::new(input2.as_bytes()), &mut out2)
        .unwrap();

    let out_str2 = String::from_utf8(out2).unwrap();
    let lines2: Vec<&str> = out_str2.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines2.len(), 1);
    let status_resp: serde_json::Value = serde_json::from_str(lines2[0]).unwrap();
    assert_eq!(status_resp["id"], 10);
    assert_eq!(status_resp["result"]["isError"], false);

    let op_record = coordinator.query_operation(op_id).unwrap().unwrap();
    assert_eq!(op_record.state, domain::OperationState::Succeeded);
    assert!(op_record.result_json.unwrap().contains("transformed_files"));

    let _ = server_handle.join();
}

#[test]
fn test_disconnect_while_long_running_worker_executes_acceptance() {
    // Acceptance criterion 1:
    // Killing / closing the MCP adapter while a long-running Monty transformation is running
    // does not interrupt daemon execution; a newly spawned adapter can discover the completed operation.
    let temp_dir = tempfile::tempdir().unwrap();
    let db_path = temp_dir.path().join("state.db");
    let blob_dir = temp_dir.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();

    let state_writer =
        Arc::new(state_store::StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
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
        .register_project(project_id, "test-long-worker-proj")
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
    let endpoint_name = format!(r"\\.\pipe\porygon_agent_test_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let endpoint_name = format!("/tmp/porygon_agent_test_{}.sock", uuid::Uuid::now_v7());

    let endpoint_clone = endpoint_name.clone();
    let dispatcher = Arc::new(daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
        coordinator.clone(),
        endpoint_clone.clone(),
    ));
    let dispatcher_clone = dispatcher.clone();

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

    let (op_admitted_tx, op_admitted_rx) = std::sync::mpsc::channel::<domain::OperationId>();
    let (worker_finished_tx, worker_finished_rx) = std::sync::mpsc::channel::<()>();

    // Spawn an autonomous background worker thread simulating a long-running execution
    let state_writer_worker = state_writer.clone();
    let worker_handle = thread::spawn(move || {
        let op_id = op_admitted_rx.recv().unwrap();
        let claim_gen = state_writer_worker.claim_operation(op_id, 30).unwrap();
        state_writer_worker
            .update_operation_state(
                op_id,
                claim_gen,
                domain::OperationState::Running,
                None,
                None,
            )
            .unwrap();

        // Simulate working on transformation during and past adapter disconnect
        thread::sleep(Duration::from_millis(300));

        state_writer_worker
            .update_operation_state(
                op_id,
                claim_gen,
                domain::OperationState::Succeeded,
                Some(r#"{"result":"monty_transformed_ast","status":"OK"}"#.to_string()),
                None,
            )
            .unwrap();
        worker_finished_tx.send(()).unwrap();
    });

    // 1. Adapter 1 connects, submits transformation request, then immediately closes stdin (EOF/kill)
    let client1 = AgentClient::new(
        &endpoint_name,
        "agent-worker-long",
        project_id,
        Some(workspace_id),
    );
    let mut adapter1 = McpStdioServer::new(client1).with_batch(batch_id);

    let input1 = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"monty\",\"arguments\":{\"code\":\"def heavy_transform(): pass\"}}}\n"
    );
    let mut out1 = Vec::new();
    adapter1
        .run_stdio(Cursor::new(input1.as_bytes()), &mut out1)
        .unwrap();

    let out_str1 = String::from_utf8(out1).unwrap();
    let lines1: Vec<&str> = out_str1.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines1.len(), 1);
    let resp1: serde_json::Value = serde_json::from_str(lines1[0]).unwrap();
    let text = resp1["result"]["content"][0]["text"].as_str().unwrap();
    let inner: serde_json::Value = serde_json::from_str(text).unwrap();
    let op_id_str = inner["operation_id"].as_str().unwrap();
    let op_id = domain::OperationId::from_uuid(uuid::Uuid::parse_str(op_id_str).unwrap());

    // Signal worker to run and finish its work while adapter1 is DEAD
    drop(adapter1);
    op_admitted_tx.send(op_id).unwrap();

    // Wait until background worker completes execution
    worker_finished_rx.recv().unwrap();
    worker_handle.join().unwrap();

    // 2. Adapter 2 spawns (reconnect / discovery), queries status, and discovers completed result
    let client2 = AgentClient::new(
        &endpoint_name,
        "agent-worker-long",
        project_id,
        Some(workspace_id),
    );
    let mut adapter2 = McpStdioServer::new(client2).with_batch(batch_id);

    let input2 = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"batch\",\"arguments\":{\"action\":\"status\"}}}\n"
    );
    let mut out2 = Vec::new();
    adapter2
        .run_stdio(Cursor::new(input2.as_bytes()), &mut out2)
        .unwrap();

    let out_str2 = String::from_utf8(out2).unwrap();
    let lines2: Vec<&str> = out_str2.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines2.len(), 1);

    let op_record = coordinator.query_operation(op_id).unwrap().unwrap();
    assert_eq!(op_record.state, domain::OperationState::Succeeded);
    assert!(
        op_record
            .result_json
            .unwrap()
            .contains("monty_transformed_ast")
    );

    let _ = server_handle.join();
}

#[test]
fn test_idempotent_retry_with_same_client_request_id_acceptance() {
    // Acceptance criterion 4:
    // If the adapter retries a tool call with the same `client_request_id` following a transport glitch,
    // the daemon returns the original operation without duplicate execution.
    let temp_dir = tempfile::tempdir().unwrap();
    let db_path = temp_dir.path().join("state.db");
    let blob_dir = temp_dir.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();

    let state_writer =
        Arc::new(state_store::StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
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
        .register_project(project_id, "test-retry-proj")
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
    let endpoint_name = format!(r"\\.\pipe\porygon_agent_test_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let endpoint_name = format!("/tmp/porygon_agent_test_{}.sock", uuid::Uuid::now_v7());

    let endpoint_clone = endpoint_name.clone();
    let dispatcher = Arc::new(daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
        coordinator.clone(),
        endpoint_clone.clone(),
    ));
    let dispatcher_clone = dispatcher.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let coordinator_for_server = coordinator.clone();
    let server_handle = thread::spawn(move || {
        let coordinator = coordinator_for_server;
        #[cfg(windows)]
        {
            use daemon::ipc::endpoint_windows::WindowsPipeServer;
            let pipe_server = WindowsPipeServer::new(&endpoint_clone).unwrap();
            ready_tx.send(()).unwrap();
            if let Ok(mut stream) = pipe_server.accept() {
                let d = daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
                    coordinator.clone(),
                    endpoint_clone.clone(),
                )
                .with_peer_identity(stream.identity().clone());
                d.serve_connection(&mut stream);
                stream.disconnect();
            }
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
            ready_tx.send(()).unwrap();
            if let Ok((stream, identity)) = unix_server.accept() {
                let d = daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
                    coordinator.clone(),
                    endpoint_clone.clone(),
                )
                .with_peer_identity(identity);
                d.serve_connection(stream);
            }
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

    ready_rx.recv().unwrap();

    let client_req_id = ClientRequestId::new("fixed-req-id-12345");
    let payload = serde_json::json!({
        "path": "src/main.rs",
        "expected_before_token": "nonexistent",
        "content": "fn main() {}",
    });

    // 1. Adapter call attempt 1
    let client1 = AgentClient::new(
        &endpoint_name,
        "agent-operator-retry",
        project_id,
        Some(workspace_id),
    );

    let resp1 = client1
        .call(
            "write_file",
            Some(batch_id),
            client_req_id.clone(),
            payload.clone(),
        )
        .unwrap();
    assert!(resp1.success);
    let op_id1 = resp1.operation_id.unwrap();

    // Brief pause to allow the server side to see the client EOF, exit serve_connection, and call stream.disconnect()
    thread::sleep(Duration::from_millis(50));

    // 2. Adapter call attempt 2 (retry after transport glitch with the EXACT same client_request_id)
    let client2 = AgentClient::new(
        &endpoint_name,
        "agent-operator-retry",
        project_id,
        Some(workspace_id),
    );

    let resp2 = client2
        .call(
            "write_file",
            Some(batch_id),
            client_req_id.clone(),
            payload.clone(),
        )
        .unwrap();
    assert!(resp2.success);
    let op_id2 = resp2.operation_id.unwrap();

    // Verify both calls returned the identical operation ID without duplicate admission
    assert_eq!(op_id1, op_id2);

    let _ = server_handle.join();
}
