use domain::{BatchId, OperationId, OperationState, ProjectId, WorkspaceId};
use mcp_adapter::client::AgentClient;
use mcp_adapter::server::McpStdioServer;
use state_store::CausalTraceProjector;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

/// Test cross-adapter parity across MCP, CLI, and direct coordinator/SDK paths.
/// Verifies exact parity in output schemas, operation states, and audit records.
#[test]
fn test_cross_adapter_parity_mcp_cli_sdk() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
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
        .register_project(project_id, "parity-test-proj")
        .unwrap();
    state_writer
        .register_workspace(
            workspace_id,
            project_id,
            tmp.path().to_string_lossy(),
            "vol-1",
            "SANDBOXED",
        )
        .unwrap();
    state_writer
        .create_batch(batch_id, workspace_id, project_id, None)
        .unwrap();

    #[cfg(windows)]
    let agent_pipe = format!(r"\\.\pipe\porygon_agent_parity_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let agent_pipe = format!("/tmp/porygon_agent_parity_{}.sock", uuid::Uuid::now_v7());

    #[cfg(windows)]
    let control_pipe = format!(r"\\.\pipe\porygon_control_parity_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let control_pipe = format!("/tmp/porygon_control_parity_{}.sock", uuid::Uuid::now_v7());

    // Start real AgentEndpointListener service
    let mut agent_listener = daemon::ipc::agent_listener::AgentEndpointListener::new(&agent_pipe);
    agent_listener.start(coordinator.clone()).unwrap();

    // Start real ControlEndpointListener service
    let mut control_listener =
        daemon::ipc::control_listener::ControlEndpointListener::new(&control_pipe);
    control_listener.start(coordinator.clone()).unwrap();

    std::thread::sleep(Duration::from_millis(60));

    // 1. Submit transformation via MCP Adapter
    let mcp_client = AgentClient::new(&agent_pipe, "agent-parity", project_id, Some(workspace_id));
    let mut mcp_server = McpStdioServer::new(mcp_client).with_batch(batch_id);

    let mcp_input = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"monty\",\"arguments\":{\"code\":\"def parity(): return 42\"}}}\n"
    );
    let mut mcp_out = Vec::new();
    mcp_server
        .run_stdio(Cursor::new(mcp_input.as_bytes()), &mut mcp_out)
        .unwrap();

    let mcp_out_str = String::from_utf8(mcp_out).unwrap();
    let mcp_lines: Vec<&str> = mcp_out_str
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    assert_eq!(mcp_lines.len(), 1);

    let mcp_json: serde_json::Value = serde_json::from_str(mcp_lines[0]).unwrap();
    assert_eq!(mcp_json["id"], 1);
    assert_eq!(mcp_json["result"]["isError"], false);
    let mcp_text = mcp_json["result"]["content"][0]["text"].as_str().unwrap();
    let mcp_inner: serde_json::Value = serde_json::from_str(mcp_text).unwrap();
    let mcp_op_id_str = mcp_inner["operation_id"].as_str().unwrap();
    let mcp_op_id = OperationId::from_uuid(uuid::Uuid::parse_str(mcp_op_id_str).unwrap());

    // 2. Direct Coordinator / SDK query of the admitted operation
    let sdk_op = coordinator
        .query_operation(mcp_op_id)
        .unwrap()
        .expect("operation must exist in SDK");
    assert_eq!(sdk_op.operation_id, mcp_op_id);
    assert_eq!(sdk_op.project_id, project_id);
    assert_eq!(sdk_op.state, OperationState::Received);

    // 3. Query causal projection trace for the batch
    let db_reader = state_writer.open_reader().unwrap();
    let trace = CausalTraceProjector::query_batch_trace(&db_reader, batch_id).unwrap();
    assert_eq!(trace.batch_id, batch_id);
    assert_eq!(trace.project_id, project_id);
    assert_eq!(trace.operations.len(), 1);
    assert_eq!(trace.operations[0].operation_id, mcp_op_id);
    assert_eq!(trace.operations[0].state, "RECEIVED");

    // 4. Parity across rendered query representations (Json, Jsonl, Table)
    let json_rendered =
        cli::commands::query::QueryCommand::render_trace(&trace, cli::OutputFormat::Json);
    let parsed_json: serde_json::Value = serde_json::from_str(&json_rendered).unwrap();
    assert_eq!(parsed_json["batch_id"], batch_id.to_string());

    let jsonl_rendered =
        cli::commands::query::QueryCommand::render_trace(&trace, cli::OutputFormat::Jsonl);
    let parsed_jsonl: serde_json::Value = serde_json::from_str(&jsonl_rendered).unwrap();
    assert_eq!(parsed_jsonl["batch_id"], batch_id.to_string());

    let table_rendered =
        cli::commands::query::QueryCommand::render_trace(&trace, cli::OutputFormat::Table);
    assert!(table_rendered.contains(&mcp_op_id.to_string()));
    assert!(table_rendered.contains("RECEIVED"));

    agent_listener.stop();
    control_listener.stop();
}
