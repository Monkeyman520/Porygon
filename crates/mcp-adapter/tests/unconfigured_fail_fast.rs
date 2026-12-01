#![allow(unused)]
use std::process::Command;
use tempfile::tempdir;

#[test]
fn test_mcp_adapter_binary_fail_fast_in_unconfigured_directory() {
    let empty_temp = tempdir().unwrap();

    let cargo_bin = env!("CARGO_BIN_EXE_mcp-adapter");
    let output = Command::new(cargo_bin)
        .current_dir(empty_temp.path())
        .env_remove("PROJECT_ID")
        .env_remove("PORYGON_PROJECT_ID")
        .output()
        .expect("Failed to spawn mcp-adapter");

    // Exit status must be non-zero (exit code 1)
    assert_eq!(
        output.status.code(),
        Some(1),
        "Process must exit with status 1 on missing local authority"
    );

    // Stdout purity: strictly 0 bytes emitted to stdout
    assert!(
        output.stdout.is_empty(),
        "Stdout must be strictly empty (0 bytes) to prevent corrupting JSON-RPC streams"
    );

    // Stderr must contain actionable remediation
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("porygon project register"),
        "Stderr must guide user to register workspace: {stderr}"
    );
}

#[test]
fn test_mcp_adapter_fails_fast_on_invalid_explicit_project_root() {
    let temp = tempdir().unwrap();
    let nonexistent = temp.path().join("does_not_exist_xyz");

    let cargo_bin = env!("CARGO_BIN_EXE_mcp-adapter");
    let output = Command::new(cargo_bin)
        .arg("--project-root")
        .arg(&nonexistent)
        .output()
        .expect("Failed to spawn mcp-adapter");

    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "Stdout must be empty on invalid project root"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Configuration error") || stderr.contains("does not exist"),
        "Stderr must report invalid root: {stderr}"
    );
}
