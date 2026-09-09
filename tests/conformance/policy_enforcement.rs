use domain::{BatchId, ClientRequestId, ProjectId, WorkspaceId};
use mcp_adapter::capabilities::CapabilityRegistry;
use mcp_adapter::client::AgentClient;
use mcp_adapter::server::McpStdioServer;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

/// Test strict policy enforcement:
/// Proves that no Agent method can bypass human-only restrictions:
/// approval, secret reveal, GC, project registration, recovery, or arbitrary shell.
#[test]
fn test_agent_policy_enforcement_restrictions() {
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
        .register_project(project_id, "policy-enforcement-proj")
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

    // 1. Static CapabilityRegistry check
    assert!(!CapabilityRegistry::is_tool_permitted("shell"));
    assert!(!CapabilityRegistry::is_tool_permitted("exec"));
    assert!(!CapabilityRegistry::is_tool_permitted("approve"));
    assert!(!CapabilityRegistry::is_tool_permitted("reveal"));
    assert!(!CapabilityRegistry::is_tool_permitted("register_project"));
    assert!(!CapabilityRegistry::is_tool_permitted("run_gc"));
    assert!(!CapabilityRegistry::is_tool_permitted("backup"));
    assert!(!CapabilityRegistry::is_tool_permitted("recovery"));

    #[cfg(windows)]
    let agent_pipe = format!(r"\\.\pipe\porygon_agent_policy_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let agent_pipe = format!("/tmp/porygon_agent_policy_{}.sock", uuid::Uuid::now_v7());

    let mut agent_listener = daemon::ipc::agent_listener::AgentEndpointListener::new(&agent_pipe);
    agent_listener.start(coordinator.clone()).unwrap();

    std::thread::sleep(Duration::from_millis(60));

    // 2. Attempt invoking forbidden methods via MCP adapter:
    let mcp_client = AgentClient::new(
        &agent_pipe,
        "agent-intruder",
        project_id,
        Some(workspace_id),
    );
    let mut mcp_server = McpStdioServer::new(mcp_client).with_batch(batch_id);

    // Call forbidden 'shell'
    let shell_call = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"shell\",\"arguments\":{\"command\":\"whoami\"}}}\n";
    let mut out1 = Vec::new();
    mcp_server
        .run_stdio(Cursor::new(shell_call.as_bytes()), &mut out1)
        .unwrap();
    let resp1: serde_json::Value =
        serde_json::from_str(String::from_utf8(out1).unwrap().trim()).unwrap();
    assert_eq!(resp1["error"]["code"], -32601);
    assert!(
        resp1["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not found or capability not permitted")
    );

    // Call forbidden 'approve'
    let approve_call = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"approve\",\"arguments\":{\"batch_id\":\"xxx\"}}}\n";
    let mut out2 = Vec::new();
    mcp_server
        .run_stdio(Cursor::new(approve_call.as_bytes()), &mut out2)
        .unwrap();
    let resp2: serde_json::Value =
        serde_json::from_str(String::from_utf8(out2).unwrap().trim()).unwrap();
    assert_eq!(resp2["error"]["code"], -32601);
    assert!(
        resp2["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not found or capability not permitted")
    );

    // Call forbidden 'reveal'
    let reveal_call = "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"reveal\",\"arguments\":{\"secret\":\"api_key\"}}}\n";
    let mut out3 = Vec::new();
    mcp_server
        .run_stdio(Cursor::new(reveal_call.as_bytes()), &mut out3)
        .unwrap();
    let resp3: serde_json::Value =
        serde_json::from_str(String::from_utf8(out3).unwrap().trim()).unwrap();
    assert_eq!(resp3["error"]["code"], -32601);
    assert!(
        resp3["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not found or capability not permitted")
    );

    // 3. Direct IPC message spoofing over the Agent socket attempting control methods
    let client_raw = AgentClient::new(
        &agent_pipe,
        "agent-intruder",
        project_id,
        Some(workspace_id),
    );
    let client_req_id = ClientRequestId::new("spoofed-req-1");
    let err = client_raw
        .call(
            "control.grant_approval",
            Some(batch_id),
            client_req_id,
            serde_json::json!({}),
        )
        .unwrap_err();
    let err_str = err.to_string();
    assert!(err_str.contains("FORBIDDEN_METHOD") && err_str.contains("forbidden or unadvertised"));

    agent_listener.stop();
}
