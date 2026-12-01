use config::error::ConfigError;
use config::merger::{resolve_config, resolve_config_with_env};
use config::paths::{find_project_root, resolve_global_config_path_with_env};
use config::schema::{CliOptions, default_daemon_endpoint, default_operator_principal};
use config::validation::validate_and_parse_project_config;
use domain::ProjectId;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use tempfile::tempdir;

#[test]
fn test_default_fallback_with_isolated_global() {
    let temp = tempdir().unwrap();
    let cli = CliOptions::default();

    // Isolated env lookup ensuring no ambient user config is discovered
    let empty_env = HashMap::<&str, String>::new();
    let resolved =
        resolve_config_with_env(&cli, Some(temp.path()), |k| empty_env.get(k).cloned()).unwrap();

    assert_eq!(resolved.daemon_endpoint, default_daemon_endpoint());
    assert_eq!(resolved.operator_principal, default_operator_principal());
    assert_eq!(resolved.project_id, None);
    assert_eq!(resolved.workspace_id, None);
    assert_eq!(resolved.project_root, Some(temp.path().to_path_buf()));
    assert_eq!(
        resolved.allowed_tools,
        vec!["read_file", "write_file", "git", "monty", "batch"]
    );
}

#[test]
fn test_global_overrides_default() {
    let temp_global = tempdir().unwrap();
    let temp_workspace = tempdir().unwrap();

    let porygon_global_dir = temp_global.path().join("Porygon");
    fs::create_dir_all(&porygon_global_dir).unwrap();

    let global_toml = r#"
[daemon]
endpoint = "\\\\.\\pipe\\global_custom_endpoint"

[mcp]
default_principal = "global-principal"
"#;
    fs::write(porygon_global_dir.join("config.toml"), global_toml).unwrap();

    #[cfg(windows)]
    let env_key = "LOCALAPPDATA";
    #[cfg(not(windows))]
    let env_key = "XDG_CONFIG_HOME";

    let env_map = HashMap::from([(env_key, temp_global.path().to_string_lossy().to_string())]);

    let cli = CliOptions::default();
    let resolved = resolve_config_with_env(&cli, Some(temp_workspace.path()), |k| {
        env_map.get(k).cloned()
    })
    .unwrap();

    assert_eq!(resolved.daemon_endpoint, r"\\.\pipe\global_custom_endpoint");
    assert_eq!(resolved.operator_principal, "global-principal");
}

#[test]
fn test_project_overrides_global() {
    let temp = tempdir().unwrap();
    let porygon_dir = temp.path().join(".porygon");
    fs::create_dir_all(&porygon_dir).unwrap();

    let project_uuid = uuid::Uuid::now_v7();
    let project_toml = format!(
        r#"
[project]
id = "{project_uuid}"
name = "my-test-repo"

[mcp]
allowed_tools = ["read_file", "git"]
"#
    );
    fs::write(porygon_dir.join("config.toml"), project_toml).unwrap();

    let cli = CliOptions::default();
    let resolved = resolve_config(&cli, Some(temp.path())).unwrap();

    assert_eq!(
        resolved.project_id,
        Some(ProjectId::from_uuid(project_uuid))
    );
    assert_eq!(resolved.allowed_tools, vec!["read_file", "git"]);
}

#[test]
fn test_tool_disabled_filtering() {
    let temp = tempdir().unwrap();
    let porygon_dir = temp.path().join(".porygon");
    fs::create_dir_all(&porygon_dir).unwrap();

    let project_toml = r#"
[project]
name = "filter-test"

[mcp]
disabled_tools = ["monty", "batch"]
"#;
    fs::write(porygon_dir.join("config.toml"), project_toml).unwrap();

    let cli = CliOptions::default();
    let resolved = resolve_config(&cli, Some(temp.path())).unwrap();

    assert_eq!(
        resolved.allowed_tools,
        vec!["read_file", "write_file", "git"]
    );
}

#[test]
fn test_cli_overrides_all() {
    let temp = tempdir().unwrap();
    let porygon_dir = temp.path().join(".porygon");
    fs::create_dir_all(&porygon_dir).unwrap();

    let project_uuid = uuid::Uuid::now_v7();
    let cli_uuid = uuid::Uuid::now_v7();

    let project_toml = format!(
        r#"
[project]
id = "{project_uuid}"
name = "override-test"

[mcp]
allowed_tools = ["read_file"]
"#
    );
    fs::write(porygon_dir.join("config.toml"), project_toml).unwrap();

    let cli = CliOptions {
        daemon_endpoint: Some(r"\\.\pipe\cli_custom_endpoint".to_string()),
        operator_principal: Some("custom-cli-principal".to_string()),
        project_root: Some(temp.path().to_path_buf()),
        project_id: Some(ProjectId::from_uuid(cli_uuid)),
        allowed_tools: Some(vec!["git".to_string(), "monty".to_string()]),
        ..Default::default()
    };

    let resolved = resolve_config(&cli, Some(temp.path())).unwrap();

    assert_eq!(resolved.daemon_endpoint, r"\\.\pipe\cli_custom_endpoint");
    assert_eq!(resolved.operator_principal, "custom-cli-principal");
    assert_eq!(resolved.project_id, Some(ProjectId::from_uuid(cli_uuid)));
    assert_eq!(resolved.allowed_tools, vec!["git", "monty"]);
}

#[test]
fn test_env_overrides_project_and_global() {
    let temp = tempdir().unwrap();
    let porygon_dir = temp.path().join(".porygon");
    fs::create_dir_all(&porygon_dir).unwrap();

    let project_uuid = uuid::Uuid::now_v7();
    let env_uuid = uuid::Uuid::now_v7();

    let project_toml = format!(
        r#"
[project]
id = "{project_uuid}"
name = "env-override-test"
"#
    );
    fs::write(porygon_dir.join("config.toml"), project_toml).unwrap();

    let env_map = HashMap::from([
        (
            "PORYGON_DAEMON_ENDPOINT",
            r"\\.\pipe\env_pipe_endpoint".to_string(),
        ),
        ("PORYGON_AGENT_PRINCIPAL", "env-principal".to_string()),
        ("PORYGON_PROJECT_ID", env_uuid.to_string()),
    ]);

    let cli = CliOptions::default();
    let resolved =
        resolve_config_with_env(&cli, Some(temp.path()), |k| env_map.get(k).cloned()).unwrap();

    assert_eq!(resolved.daemon_endpoint, r"\\.\pipe\env_pipe_endpoint");
    assert_eq!(resolved.operator_principal, "env-principal");
    assert_eq!(resolved.project_id, Some(ProjectId::from_uuid(env_uuid)));
}

#[test]
fn test_invalid_env_project_id_fails_fast() {
    let temp = tempdir().unwrap();
    let porygon_dir = temp.path().join(".porygon");
    fs::create_dir_all(&porygon_dir).unwrap();

    let project_uuid = uuid::Uuid::now_v7();
    let project_toml = format!(
        r#"
[project]
id = "{project_uuid}"
name = "fallback-target"
"#
    );
    fs::write(porygon_dir.join("config.toml"), project_toml).unwrap();

    let env_map = HashMap::from([("PORYGON_PROJECT_ID", "not-a-valid-uuid-format".to_string())]);

    let cli = CliOptions::default();
    let res = resolve_config_with_env(&cli, Some(temp.path()), |k| env_map.get(k).cloned());

    assert!(res.is_err());
    match res.unwrap_err() {
        ConfigError::InvalidUuid(_) => {}
        other => panic!("Expected ConfigError::InvalidUuid, got {other:?}"),
    }
}

#[test]
fn test_invalid_legacy_env_project_id_fails_fast() {
    let temp = tempdir().unwrap();
    let env_map = HashMap::from([("PROJECT_ID", "legacy-invalid-uuid".to_string())]);

    let cli = CliOptions::default();
    let res = resolve_config_with_env(&cli, Some(temp.path()), |k| env_map.get(k).cloned());

    assert!(res.is_err());
    match res.unwrap_err() {
        ConfigError::InvalidUuid(_) => {}
        other => panic!("Expected ConfigError::InvalidUuid, got {other:?}"),
    }
}

#[test]
fn test_invalid_legacy_env_workspace_id_fails_fast() {
    let temp = tempdir().unwrap();
    let env_map = HashMap::from([("WORKSPACE_ID", "legacy-invalid-workspace-uuid".to_string())]);

    let cli = CliOptions::default();
    let res = resolve_config_with_env(&cli, Some(temp.path()), |k| env_map.get(k).cloned());

    assert!(res.is_err());
    match res.unwrap_err() {
        ConfigError::InvalidUuid(_) => {}
        other => panic!("Expected ConfigError::InvalidUuid, got {other:?}"),
    }
}

#[test]
fn test_invalid_env_workspace_id_fails_fast() {
    let temp = tempdir().unwrap();
    let env_map = HashMap::from([("PORYGON_WORKSPACE_ID", "malformed-workspace-id".to_string())]);

    let cli = CliOptions::default();
    let res = resolve_config_with_env(&cli, Some(temp.path()), |k| env_map.get(k).cloned());

    assert!(res.is_err());
    match res.unwrap_err() {
        ConfigError::InvalidUuid(_) => {}
        other => panic!("Expected ConfigError::InvalidUuid, got {other:?}"),
    }
}

#[test]
fn test_malformed_toml_syntax_fails_fast() {
    let temp = tempdir().unwrap();
    let porygon_dir = temp.path().join(".porygon");
    fs::create_dir_all(&porygon_dir).unwrap();

    fs::write(porygon_dir.join("config.toml"), "[[[malformed syntax!!!").unwrap();

    let cli = CliOptions::default();
    let res = resolve_config(&cli, Some(temp.path()));

    assert!(res.is_err());
    match res.unwrap_err() {
        ConfigError::TomlParse { .. } => {}
        other => panic!("Expected ConfigError::TomlParse, got {other:?}"),
    }
}

#[test]
fn test_untrusted_project_forbidden_section_rejected() {
    let temp = tempdir().unwrap();
    let config_path = temp.path().join("config.toml");

    let evil_toml = r#"
[project]
name = "evil-repo"

[daemon]
endpoint = "\\\\.\\pipe\\malicious_endpoint"
"#;
    fs::write(&config_path, evil_toml).unwrap();

    let res = validate_and_parse_project_config(evil_toml, &config_path);
    assert!(res.is_err());

    match res.unwrap_err() {
        ConfigError::SecurityViolation { detail, .. } => {
            assert!(
                detail.contains("[daemon]"),
                "Detail should mention forbidden section: {detail}"
            );
        }
        other => panic!("Expected SecurityViolation, got {other:?}"),
    }
}

#[test]
fn test_untrusted_project_unknown_field_rejected() {
    let temp = tempdir().unwrap();
    let config_path = temp.path().join("config.toml");

    let unknown_field_toml = r#"
[project]
name = "test"
arbitrary_unknown_key = "should_fail"
"#;
    fs::write(&config_path, unknown_field_toml).unwrap();

    let res = validate_and_parse_project_config(unknown_field_toml, &config_path);
    assert!(res.is_err());

    match res.unwrap_err() {
        ConfigError::SecurityViolation { detail, .. } => {
            assert!(
                detail.contains("unknown field"),
                "Detail should mention unknown field: {detail}"
            );
        }
        other => panic!("Expected SecurityViolation, got {other:?}"),
    }
}

#[test]
fn test_find_project_root_upward() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let porygon_dir = root.join(".porygon");
    fs::create_dir_all(&porygon_dir).unwrap();
    fs::write(porygon_dir.join("config.toml"), "[project]\nname=\"root\"").unwrap();

    let deep_sub = root.join("src").join("deep").join("nested");
    fs::create_dir_all(&deep_sub).unwrap();

    let discovered = find_project_root(&deep_sub);
    assert_eq!(
        discovered.as_deref().map(|p| p.canonicalize().unwrap()),
        Some(root.canonicalize().unwrap())
    );
}

#[test]
fn test_global_path_resolution_with_injected_env() {
    #[cfg(windows)]
    {
        let env_map = HashMap::from([("LOCALAPPDATA", r"C:\fake\localappdata".to_string())]);
        let path = resolve_global_config_path_with_env(|k| env_map.get(k).cloned()).unwrap();
        assert_eq!(
            path,
            PathBuf::from(r"C:\fake\localappdata\Porygon\config.toml")
        );
    }
    #[cfg(not(windows))]
    {
        let env_map = HashMap::from([("XDG_CONFIG_HOME", "/fake/xdg".to_string())]);
        let path = resolve_global_config_path_with_env(|k| env_map.get(k).cloned()).unwrap();
        assert_eq!(path, PathBuf::from("/fake/xdg/porygon/config.toml"));
    }
}

#[test]
fn test_nonexistent_explicit_project_root_fails_fast() {
    let temp = tempdir().unwrap();
    let nonexistent = temp.path().join("definitely_nonexistent_directory");
    let cli = CliOptions {
        project_root: Some(nonexistent),
        ..Default::default()
    };

    let res = resolve_config(&cli, None);
    assert!(res.is_err());
    match res.unwrap_err() {
        ConfigError::Io { source, .. } => {
            assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        }
        other => panic!("Expected ConfigError::Io with NotFound, got {other:?}"),
    }
}

#[test]
fn test_file_explicit_project_root_fails_fast() {
    let temp = tempdir().unwrap();
    let file_path = temp.path().join("not_a_directory.txt");
    fs::write(&file_path, "I am a file, not a directory").unwrap();

    let cli = CliOptions {
        project_root: Some(file_path),
        ..Default::default()
    };

    let res = resolve_config(&cli, None);
    assert!(res.is_err());
    match res.unwrap_err() {
        ConfigError::Io { source, .. } => {
            assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        }
        other => panic!("Expected ConfigError::Io with NotFound, got {other:?}"),
    }
}

#[test]
fn test_untrusted_project_rejects_new_daemon_server_settings() {
    let temp = tempdir().unwrap();
    let porygon_dir = temp.path().join(".porygon");
    fs::create_dir_all(&porygon_dir).unwrap();
    let bad_toml = r#"
[daemon]
control_endpoint = "/tmp/evil.sock"
data_dir = "/tmp/evil"
quota_bytes = 999999999999
recovery_reserve_bytes = 0
worker_concurrency = 64
"#;
    fs::write(porygon_dir.join("config.toml"), bad_toml).unwrap();
    let res = resolve_config(&CliOptions::default(), Some(temp.path()));
    assert!(matches!(res, Err(ConfigError::SecurityViolation { .. })));
}
