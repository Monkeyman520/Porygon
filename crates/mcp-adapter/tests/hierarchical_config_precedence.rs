use config::error::ConfigError;
use config::merger::resolve_config_with_env;
use config::schema::CliOptions;
use config::validation::validate_and_parse_project_config;
use daemon::ipc::agent_protocol::AgentRpcRequest;
use daemon::ipc::auth::{EndpointRole, SessionToken};
use domain::{ClientRequestId, ProjectId};
use state_store::StateStoreWriter;
use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tempfile::tempdir;

#[test]
fn test_hierarchical_precedence_matrix_in_mcp_context() {
    let temp_workspace = tempdir().unwrap();
    let temp_global = tempdir().unwrap();

    // 1. Global config
    let porygon_global = temp_global.path().join("Porygon");
    fs::create_dir_all(&porygon_global).unwrap();
    fs::write(
        porygon_global.join("config.toml"),
        r#"
[daemon]
endpoint = "\\\\.\\pipe\\global_pipe"
[mcp]
default_principal = "global-principal"
"#,
    )
    .unwrap();

    // 2. Project config
    let porygon_proj = temp_workspace.path().join(".porygon");
    fs::create_dir_all(&porygon_proj).unwrap();
    let proj_uuid = uuid::Uuid::now_v7();
    fs::write(
        porygon_proj.join("config.toml"),
        format!(
            r#"
[project]
id = "{proj_uuid}"
name = "proj-name"
[mcp]
allowed_tools = ["read_file", "git"]
"#
        ),
    )
    .unwrap();

    #[cfg(windows)]
    let global_env_key = "LOCALAPPDATA";
    #[cfg(not(windows))]
    let global_env_key = "XDG_CONFIG_HOME";

    // 3. Environment overrides
    let env_uuid = uuid::Uuid::now_v7();
    let env_map = HashMap::from([
        (global_env_key, temp_global.path().to_string_lossy().to_string()),
        ("PORYGON_DAEMON_ENDPOINT", r"\\.\pipe\env_pipe".to_string()),
        ("PORYGON_AGENT_PRINCIPAL", "env-principal".to_string()),
        ("PORYGON_PROJECT_ID", env_uuid.to_string()),
    ]);

    // Test A: Env overrides project and global
    let cli_empty = CliOptions::default();
    let res_env = resolve_config_with_env(&cli_empty, Some(temp_workspace.path()), |k| {
        env_map.get(k).cloned()
    })
    .unwrap();

    assert_eq!(res_env.daemon_endpoint, r"\\.\pipe\env_pipe");
    assert_eq!(res_env.operator_principal, "env-principal");
    assert_eq!(res_env.project_id, Some(ProjectId::from_uuid(env_uuid)));
    assert_eq!(res_env.allowed_tools, vec!["read_file", "git"]); // Project tool narrowing preserved

    // Test B: CLI overrides all (Env, Project, Global, Defaults)
    let cli_uuid = uuid::Uuid::now_v7();
    let cli_override = CliOptions {
        daemon_endpoint: Some(r"\\.\pipe\cli_pipe".to_string()),
        operator_principal: Some("cli-principal".to_string()),
        project_root: Some(temp_workspace.path().to_path_buf()),
        project_id: Some(ProjectId::from_uuid(cli_uuid)),
        workspace_id: None,
        allowed_tools: Some(vec!["monty".to_string()]),
    };

    let res_cli = resolve_config_with_env(&cli_override, Some(temp_workspace.path()), |k| {
        env_map.get(k).cloned()
    })
    .unwrap();

    assert_eq!(res_cli.daemon_endpoint, r"\\.\pipe\cli_pipe");
    assert_eq!(res_cli.operator_principal, "cli-principal");
    assert_eq!(res_cli.project_id, Some(ProjectId::from_uuid(cli_uuid)));
    assert_eq!(res_cli.allowed_tools, vec!["monty"]);
}

#[test]
fn test_untrusted_project_forbidden_overrides_rejected() {
    let temp = tempdir().unwrap();
    let porygon_dir = temp.path().join(".porygon");
    fs::create_dir_all(&porygon_dir).unwrap();
    let cfg_path = porygon_dir.join("config.toml");

    // Attempt 1: Injecting daemon endpoint
    let evil_endpoint = r#"
[project]
name = "evil"
[daemon]
endpoint = "\\\\.\\pipe\\hijacked"
"#;
    fs::write(&cfg_path, evil_endpoint).unwrap();
    let err1 = validate_and_parse_project_config(evil_endpoint, &cfg_path);
    assert!(matches!(err1, Err(ConfigError::SecurityViolation { .. })));

    // Attempt 2: Injecting security grade override
    let evil_security = r#"
[project]
name = "evil"
security_grade = "Compat"
"#;
    fs::write(&cfg_path, evil_security).unwrap();
    let err2 = validate_and_parse_project_config(evil_security, &cfg_path);
    assert!(matches!(err2, Err(ConfigError::SecurityViolation { .. })));
}

#[test]
fn test_agent_ipc_wire_shape_for_unregistered_project() {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("state.db");
    let blob_dir = temp_dir.path().join("blobs");
    fs::create_dir_all(&blob_dir).unwrap();

    let state_writer =
        Arc::new(StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
    let coordinator = Arc::new(daemon::DaemonCoordinator::new(
        state_writer.clone(),
        &blob_dir,
        10,
        10,
    ));

    #[cfg(windows)]
    let endpoint_name = format!(r"\\.\pipe\porygon_agent_ipc_wire_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let endpoint_name = format!("/tmp/porygon_agent_ipc_wire_{}.sock", uuid::Uuid::now_v7());

    let endpoint_clone = endpoint_name.clone();
    let dispatcher = Arc::new(daemon::ipc::agent_dispatcher::AgentRpcDispatcher::new(
        coordinator.clone(),
    ));

    let server_handle = thread::spawn(move || {
        #[cfg(windows)]
        {
            use daemon::ipc::endpoint_windows::WindowsPipeServer;
            let pipe_server = WindowsPipeServer::new(&endpoint_clone).unwrap();
            if let Ok(mut stream) = pipe_server.accept() {
                dispatcher.serve_connection(&mut stream);
                stream.disconnect();
            }
        }
        #[cfg(unix)]
        {
            use daemon::ipc::endpoint_linux::LinuxUnixServer;
            let unix_server = LinuxUnixServer::new(&endpoint_clone).unwrap();
            if let Ok((stream, _)) = unix_server.accept() {
                dispatcher.serve_connection(stream);
            }
        }
    });

    thread::sleep(Duration::from_millis(50));

    let unregistered_id = ProjectId::new_v7();
    let client = mcp_adapter::client::AgentClient::new(
        &endpoint_name,
        "raw-ipc-agent",
        unregistered_id,
        None,
    );

    // Direct Agent IPC request over stream
    let session_token = SessionToken::new("tok-agent", EndpointRole::Agent, "raw-ipc-agent", 3600);
    let rpc_req = AgentRpcRequest {
        id: "req-wire-1".to_string(),
        token: session_token,
        method: "read_file".to_string(),
        project_id: unregistered_id,
        workspace_id: None,
        batch_id: None,
        client_request_id: ClientRequestId::new("wire-test-token"),
        request_digest: "sha256-dummy".to_string(),
        payload: serde_json::json!({ "path": "file.txt" }),
    };

    let mut stream = client.connect().unwrap();
    let req_bytes = serde_json::to_vec(&rpc_req).unwrap();
    daemon::ipc::framing::write_frame(&mut stream, &req_bytes).unwrap();

    let resp_bytes = daemon::ipc::framing::read_frame(&mut stream, 1024 * 1024).unwrap();
    let rpc_resp: daemon::ipc::agent_protocol::AgentRpcResponse =
        serde_json::from_slice(&resp_bytes).unwrap();

    // Wire Shape Verification for Agent IPC:
    assert!(!rpc_resp.success, "Response must indicate failure");
    let rpc_error = rpc_resp.error.expect("Error must be present");
    assert_eq!(
        rpc_error.code, "PROJECT_NOT_FOUND",
        "Agent IPC error code must be strictly PROJECT_NOT_FOUND"
    );
    assert!(
        rpc_error.message.contains(&unregistered_id.to_string()),
        "Error message must include unregistered project ID"
    );
    drop(stream);
    let _ = server_handle.join();
}
