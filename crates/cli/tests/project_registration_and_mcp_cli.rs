use cli::commands::{McpArgs, McpClientType, McpSubcommand, ProjectArgs, ProjectSubcommand};
use daemon::DaemonCoordinator;
use state_store::StateStoreWriter;
use std::fs;
use std::sync::Arc;
use tempfile::TempDir;

fn init_git_repo(path: &std::path::Path) {
    let status = std::process::Command::new("git")
        .arg("init")
        .current_dir(path)
        .status()
        .expect("git init failed");
    assert!(status.success());
    fs::write(path.join("README.md"), b"# Test Project\n").unwrap();
    let runner = git_engine::ConstrainedGitRunner::default();
    runner.run_git(path, &["add", "README.md"]).unwrap();
    runner
        .run_git(
            path,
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
}

#[test]
fn test_cli_mcp_print_config_outputs_valid_json() {
    let temp = TempDir::new().unwrap();
    let temp_path = temp.path().to_path_buf();
    let mut canonical = temp.path().canonicalize().unwrap().to_string_lossy().to_string();
    if let Some(stripped) = canonical.strip_prefix(r"\\?\") {
        canonical = stripped.to_string();
    }

    // 1. Claude Desktop
    let claude_json = cli::commands::mcp::generate_client_config(
        McpClientType::ClaudeDesktop,
        &temp_path,
    )
    .unwrap();
    assert_eq!(
        claude_json["mcpServers"]["porygon"]["command"],
        "porygon"
    );
    let args = claude_json["mcpServers"]["porygon"]["args"]
        .as_array()
        .unwrap();
    assert!(args.contains(&serde_json::json!("--project-root")));
    assert!(args.contains(&serde_json::json!(canonical)));
    assert_eq!(
        claude_json["mcpServers"]["porygon"]["cwd"],
        canonical
    );

    // 2. Cursor
    let cursor_json =
        cli::commands::mcp::generate_client_config(McpClientType::Cursor, &temp_path).unwrap();
    assert_eq!(
        cursor_json["mcpServers"]["porygon"]["command"],
        "porygon"
    );
    assert_eq!(cursor_json["mcpServers"]["porygon"]["cwd"], canonical);

    // 3. Zed
    let zed_json =
        cli::commands::mcp::generate_client_config(McpClientType::Zed, &temp_path).unwrap();
    assert_eq!(
        zed_json["context_servers"][0]["command"]["path"],
        "porygon"
    );
    assert_eq!(
        zed_json["context_servers"][0]["working_directory"],
        canonical
    );
}

#[test]
fn test_cli_mcp_print_config_fails_on_invalid_project_root() {
    let temp = TempDir::new().unwrap();

    // Test 1: Nonexistent subdirectory
    let nonexistent = temp.path().join("definitely_nonexistent_sub");
    let res1 = cli::commands::mcp::generate_client_config(
        McpClientType::ClaudeDesktop,
        &nonexistent,
    );
    assert!(res1.is_err(), "print-config must fail when root does not exist");

    // Test 2: File instead of directory
    let file_path = temp.path().join("regular_file.txt");
    fs::write(&file_path, "not a directory").unwrap();
    let res2 = cli::commands::mcp::generate_client_config(
        McpClientType::ClaudeDesktop,
        &file_path,
    );
    assert!(res2.is_err(), "print-config must fail when root is a file");
}


#[test]
fn test_cli_project_register_flow_and_config_generation() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    fs::create_dir_all(&blob_dir).unwrap();

    let repo_dir = tmp.path().join("my_repo");
    fs::create_dir_all(&repo_dir).unwrap();
    init_git_repo(&repo_dir);

    let hmac_key = b"test-hmac-key-123456789012345678".to_vec();
    let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
    let coordinator = Arc::new(DaemonCoordinator::new(state_writer, &blob_dir, 10, 10));

    #[cfg(windows)]
    let ctl_pipe = format!(r"\\.\pipe\porygon_ctl_cli_test_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let ctl_pipe = format!("/tmp/porygon_ctl_cli_test_{}.sock", uuid::Uuid::now_v7());

    let mut listener = daemon::ipc::ControlEndpointListener::new(&ctl_pipe);
    listener.start(coordinator).unwrap();

    let reg_cmd = ProjectArgs {
        command: ProjectSubcommand::Register {
            path: Some(repo_dir.clone()),
            name: Some("cli-registered-project".to_string()),
            control_endpoint: Some(ctl_pipe),
            principal: "control-operator".to_string(),
        },
    };

    assert!(reg_cmd.run().is_ok());

    // Verify .porygon/config.toml was created and is valid
    let config_path = repo_dir.join(".porygon").join("config.toml");
    assert!(config_path.is_file(), "config.toml must be created");

    let content = fs::read_to_string(&config_path).unwrap();
    let project_config = config::validate_and_parse_project_config(&content, &config_path).unwrap();

    assert_eq!(
        project_config.project.as_ref().unwrap().name.as_deref(),
        Some("cli-registered-project")
    );
    assert!(
        project_config.project.as_ref().unwrap().id.is_some(),
        "project.id must be populated"
    );

    listener.stop();
}

#[test]
fn test_cli_project_register_hostile_name_safe_escaping() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    fs::create_dir_all(&blob_dir).unwrap();

    let repo_dir = tmp.path().join("hostile_repo");
    fs::create_dir_all(&repo_dir).unwrap();
    init_git_repo(&repo_dir);

    let hmac_key = b"test-hmac-key-123456789012345678".to_vec();
    let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
    let coordinator = Arc::new(DaemonCoordinator::new(state_writer, &blob_dir, 10, 10));

    #[cfg(windows)]
    let ctl_pipe = format!(r"\\.\pipe\porygon_ctl_hostile_{}", uuid::Uuid::now_v7());
    #[cfg(unix)]
    let ctl_pipe = format!("/tmp/porygon_ctl_hostile_{}.sock", uuid::Uuid::now_v7());

    let mut listener = daemon::ipc::ControlEndpointListener::new(&ctl_pipe);
    listener.start(coordinator).unwrap();

    // Adversarial name attempting TOML section injection
    let hostile_name = "test-name\"\n[daemon]\nendpoint=\"evil-endpoint";

    let reg_cmd = ProjectArgs {
        command: ProjectSubcommand::Register {
            path: Some(repo_dir.clone()),
            name: Some(hostile_name.to_string()),
            control_endpoint: Some(ctl_pipe),
            principal: "control-operator".to_string(),
        },
    };

    assert!(reg_cmd.run().is_ok());

    let config_path = repo_dir.join(".porygon").join("config.toml");
    let content = fs::read_to_string(&config_path).unwrap();

    // Validate using config engine's strict allowlist validator
    let project_config = config::validate_and_parse_project_config(&content, &config_path)
        .expect("Serialized TOML must be properly escaped and parse safely");

    // The name must be preserved verbatim as string data, with no injected sections
    assert_eq!(
        project_config.project.as_ref().unwrap().name.as_deref(),
        Some(hostile_name)
    );

    listener.stop();
}
