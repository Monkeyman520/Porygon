use cli::ControlClient;
use control_ui::ControlUiServer;
use daemon::DaemonCoordinator;
use domain::{BatchId, ProjectId, WorkspaceId};
use publisher::{CanonicalReviewArtifact, CanonicalReviewItem};
use state_store::StateStoreWriter;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn test_real_time_event_updates_within_500ms_acceptance() {
    // Acceptance criterion 3:
    // When an Agent seals a batch, the UI displays the pending approval within 500ms without manual page refresh.
    // Verified via the Server-Sent Events (SSE) `/api/events` push stream!
    let temp_dir = tempfile::tempdir().unwrap();
    let db_path = temp_dir.path().join("state.db");
    let blob_dir = temp_dir.path().join("blobs");
    std::fs::create_dir_all(&blob_dir).unwrap();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
    let coordinator = Arc::new(DaemonCoordinator::new(
        state_writer.clone(),
        &blob_dir,
        10,
        10,
    ));

    let project_id = ProjectId::new_v7();
    let workspace_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();

    state_writer
        .register_project(project_id, "test-realtime-proj")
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

    // Start Trusted Control endpoint listener
    #[cfg(windows)]
    let ctl_pipe = format!(r"\\.\pipe\porygon_ctl_realtime_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let ctl_pipe = format!("/tmp/porygon_ctl_realtime_{}.sock", uuid::Uuid::now_v7());

    let mut ctl_listener = daemon::ipc::control_listener::ControlEndpointListener::new(&ctl_pipe);
    ctl_listener.start(coordinator.clone()).unwrap();

    let control_client = Arc::new(ControlClient::new(&ctl_pipe, "ui-operator"));

    // Start ControlUiServer
    let mut ui_server =
        ControlUiServer::new(control_client, coordinator.clone(), "session-tok-realtime").unwrap();
    ui_server.start().unwrap();
    let ui_port = ui_server.port();

    // Connect to the real-time SSE stream `/api/events` (as the browser frontend does)
    let mut sse_stream = TcpStream::connect(format!("127.0.0.1:{}", ui_port)).unwrap();
    let sse_req = format!(
        "GET /api/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nX-Session-Token: session-tok-realtime\r\n\r\n",
        ui_port, ui_port
    );
    sse_stream.write_all(sse_req.as_bytes()).unwrap();
    sse_stream.flush().unwrap();

    let mut reader = BufReader::new(sse_stream);

    // Read SSE connection header line
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.contains("200 OK"));

    // Skip remainder of HTTP headers
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
    }

    // EVENT OCCURS: Agent seals the batch, generating canonical review artifact
    let seal_start = Instant::now();
    state_writer
        .update_batch_state(batch_id, domain::BatchState::Sealed)
        .unwrap();

    let artifact = CanonicalReviewArtifact::new(
        batch_id.to_string(),
        project_id.to_string(),
        workspace_id.to_string(),
        1,
        vec![CanonicalReviewItem {
            original_path: std::path::PathBuf::from("src/main.rs"),
            original_path_escaped: "src/main.rs".to_string(),
            resolved_path: std::path::PathBuf::from("src/main.rs"),
            change_type: domain::ChangeType::Replace,
            before_hash: Some("old".to_string()),
            after_hash: Some("new".to_string()),
            patch_hash: None,
            before_size: Some(10),
            after_size: Some(20),
            is_binary: false,
            is_symlink: false,
            symlink_target: None,
            mode: Some(0o644),
            format_decision_source: None,
            is_truncated: false,
        }],
    );

    // Register authentic review artifact for the sealed batch (triggers server push)
    ui_server.register_review_artifact(artifact);

    // The browser receives the event push over the live SSE connection without ANY polling / refresh
    let mut event_type_line = String::new();
    let mut data_line = String::new();

    reader.read_line(&mut event_type_line).unwrap();
    reader.read_line(&mut data_line).unwrap();

    let elapsed = seal_start.elapsed();

    assert!(event_type_line.contains("event: BATCH_SEALED"));
    assert!(data_line.contains(&batch_id.to_string()));
    assert!(
        elapsed < Duration::from_millis(500),
        "SLA violated: elapsed {:?} >= 500ms",
        elapsed
    );

    // Acceptance criterion 4: External Origin rejected with HTTP 403 on SSE endpoint
    let mut evil_stream = TcpStream::connect(format!("127.0.0.1:{}", ui_port)).unwrap();
    let evil_req = format!(
        "GET /api/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: https://evil.attacker.com\r\nX-Session-Token: session-tok-realtime\r\n\r\n",
        ui_port
    );
    evil_stream.write_all(evil_req.as_bytes()).unwrap();
    evil_stream.flush().unwrap();

    let mut evil_reader = BufReader::new(evil_stream);
    let mut status_line = String::new();
    evil_reader.read_line(&mut status_line).unwrap();
    assert!(
        status_line.contains("403 Forbidden"),
        "Expected 403 Forbidden for external origin, got: {}",
        status_line
    );

    ctl_listener.stop();
    ui_server.stop();
}
