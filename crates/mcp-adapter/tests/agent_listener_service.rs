#![allow(unused)]
use domain::{BatchId, ClientRequestId, ProjectId, WorkspaceId};
use mcp_adapter::client::AgentClient;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn test_agent_endpoint_listener_lifecycle() {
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
        .register_project(project_id, "listener-test-proj")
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
    let endpoint_path = format!(r"\\.\pipe\porygon_agent_listener_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let endpoint_path = format!("/tmp/porygon_agent_listener_{}.sock", uuid::Uuid::now_v7());

    // 1. Create and start AgentEndpointListener
    let mut listener = daemon::ipc::agent_listener::AgentEndpointListener::new(&endpoint_path);
    assert!(!listener.is_running());

    listener.start(coordinator.clone()).unwrap();
    assert!(listener.is_running());

    std::thread::sleep(Duration::from_millis(50));

    // 2. Client connects and performs operations against the real running listener service
    let client = AgentClient::new(
        &endpoint_path,
        "test-operator",
        project_id,
        Some(workspace_id),
    );

    let resp = client
        .call(
            "read_file",
            Some(batch_id),
            ClientRequestId::new("req-listener-1"),
            serde_json::json!({
                "path": "test.txt",
            }),
        )
        .unwrap();
    assert!(resp.success);

    // Second connection to verify listener accepts sequential connections cleanly
    let resp2 = client
        .call(
            "git",
            Some(batch_id),
            ClientRequestId::new("req-listener-2"),
            serde_json::json!({
                "action": "status",
            }),
        )
        .unwrap();
    assert!(resp2.success);

    // 3. Stop listener
    listener.stop();
    assert!(!listener.is_running());
}
