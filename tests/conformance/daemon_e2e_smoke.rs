use git_engine::ConstrainedGitRunner;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn as_mut(&mut self) -> Option<&mut Child> {
        self.0.as_mut()
    }

    fn wait_exit(mut self, timeout: Duration) -> std::process::ExitStatus {
        let mut child = self.0.take().expect("child already taken");
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().expect("try_wait failed") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("Child process did not exit within {timeout:?}");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn workspace_bin(name: &str) -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    // Typically target/debug/deps/<test>.exe -> target/debug/<name>.exe
    let target_dir = exe
        .parent()
        .and_then(|p| {
            if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                p.parent()
            } else {
                Some(p)
            }
        })
        .expect("target dir");
    let bin_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let bin_path = target_dir.join(&bin_name);
    if !bin_path.exists() {
        let status = Command::new("cargo")
            .args(["build", "--bin", name])
            .status()
            .expect("failed to build workspace binary");
        assert!(status.success(), "cargo build --bin {name} failed");
    }
    assert!(
        bin_path.exists(),
        "Expected workspace binary at {}",
        bin_path.display()
    );
    bin_path
}

fn unique_endpoints(tag: &str) -> (String, String) {
    let id = uuid::Uuid::now_v7();
    #[cfg(windows)]
    {
        (
            format!(r"\\.\pipe\porygon_e2e_agent_{tag}_{id}"),
            format!(r"\\.\pipe\porygon_e2e_ctrl_{tag}_{id}"),
        )
    }
    #[cfg(unix)]
    {
        (
            format!("/tmp/porygon_e2e_agent_{tag}_{id}.sock"),
            format!("/tmp/porygon_e2e_ctrl_{tag}_{id}.sock"),
        )
    }
}

fn init_git_repo(repo_dir: &Path, initial_file: &str, content: &str) {
    fs::create_dir_all(repo_dir).unwrap();
    let git = ConstrainedGitRunner::default();
    git.run_git(repo_dir, &["init"]).unwrap();
    git.run_git(repo_dir, &["config", "user.email", "e2e@porygon.local"])
        .unwrap();
    git.run_git(repo_dir, &["config", "user.name", "Porygon E2E"])
        .unwrap();
    fs::write(repo_dir.join(initial_file), content).unwrap();
    git.run_git(repo_dir, &["add", initial_file]).unwrap();
    git.run_git(repo_dir, &["commit", "-m", "initial commit"])
        .unwrap();
}

fn spawn_daemon(
    data_dir: &Path,
    agent_ep: &str,
    ctrl_ep: &str,
    ready_file: &Path,
    shutdown_file: &Path,
) -> ChildGuard {
    let daemon_bin = workspace_bin("porygon-daemon");
    let child = Command::new(daemon_bin)
        .args([
            "--agent-endpoint",
            agent_ep,
            "--control-endpoint",
            ctrl_ep,
            "--data-dir",
            &data_dir.to_string_lossy(),
            "--quota-bytes",
            "20971520",
            "--recovery-reserve-bytes",
            "1048576",
            "--worker-concurrency",
            "2",
            "--ready-file",
            &ready_file.to_string_lossy(),
            "--shutdown-file",
            &shutdown_file.to_string_lossy(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Failed to spawn porygon-daemon");

    let mut guard = ChildGuard::new(child);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready_file.exists() {
        if let Some(status) = guard.as_mut().unwrap().try_wait().unwrap() {
            let mut stderr = String::new();
            if let Some(ref mut err_pipe) = guard.as_mut().unwrap().stderr {
                let _ = err_pipe.read_to_string(&mut stderr);
            }
            panic!("porygon-daemon exited prematurely ({status}): {stderr}");
        }
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for porygon-daemon ready file"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    guard
}

fn send_mcp(
    stdin: &mut std::process::ChildStdin,
    stdout: &mut BufReader<std::process::ChildStdout>,
    req: Value,
) -> Value {
    let line = serde_json::to_string(&req).unwrap();
    writeln!(stdin, "{line}").unwrap();
    stdin.flush().unwrap();
    let mut resp_line = String::new();
    let n = stdout.read_line(&mut resp_line).unwrap();
    assert!(n > 0, "MCP server closed stdout unexpectedly");
    serde_json::from_str(&resp_line).expect("Invalid JSON-RPC response from MCP server")
}

fn parse_mcp_tool_text(resp: &Value) -> Value {
    assert_eq!(
        resp["result"]["isError"],
        json!(false),
        "MCP tool call returned error: {resp}"
    );
    let text = resp["result"]["content"][0]["text"]
        .as_str()
        .expect("missing MCP text content");
    serde_json::from_str(text).expect("MCP text content was not valid JSON")
}

#[test]
fn test_e2e_1_and_2_dual_process_vertical_slice_and_restart() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("daemon_data");
    let repo_dir = tmp.path().join("workspace_repo");
    let ready_file = tmp.path().join("daemon.ready");
    let shutdown_file = tmp.path().join("daemon.stop");
    let (agent_ep, ctrl_ep) = unique_endpoints("vslice");

    init_git_repo(&repo_dir, "hello.txt", "committed baseline\n");

    // 1. Start real porygon-daemon process
    let daemon_guard = spawn_daemon(&data_dir, &agent_ep, &ctrl_ep, &ready_file, &shutdown_file);
    assert!(
        data_dir.join("audit.anchor").exists(),
        "audit.anchor must exist beside state.db after startup"
    );

    // 2. Run `porygon project register`
    let cli_bin = workspace_bin("porygon");
    let reg_out = Command::new(&cli_bin)
        .args([
            "project",
            "register",
            &repo_dir.to_string_lossy(),
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .expect("failed to execute porygon project register");
    assert!(
        reg_out.status.success(),
        "porygon project register failed: {}",
        String::from_utf8_lossy(&reg_out.stderr)
    );
    let project_toml = fs::read_to_string(repo_dir.join(".porygon/config.toml")).unwrap();
    let parsed_toml: toml::Value = toml::from_str(&project_toml).unwrap();
    let project_id = parsed_toml["project"]["id"]
        .as_str()
        .expect("project.id missing in .porygon/config.toml")
        .to_string();

    // 3. Spawn real `porygon mcp serve` child process and drive full edit/seal sequence over stdio
    let mut mcp_child = ChildGuard::new(
        Command::new(&cli_bin)
            .args([
                "mcp",
                "serve",
                "--project-root",
                &repo_dir.to_string_lossy(),
                "--endpoint",
                &agent_ep,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn porygon mcp serve"),
    );

    let batch_id: String;
    {
        let child = mcp_child.as_mut().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());

        // initialize
        let init_resp = send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {}
            }),
        );
        assert_eq!(
            init_resp["result"]["serverInfo"]["name"],
            "porygon-mcp-adapter"
        );

        // batch(create)
        let create_resp = send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "batch",
                    "arguments": { "action": "create", "client_request_id": "e2e-create-1" }
                }
            }),
        );
        let create_body = parse_mcp_tool_text(&create_resp);
        assert_eq!(create_body["status"], "SUCCEEDED");
        batch_id = create_body["result"]["batch_id"]
            .as_str()
            .expect("batch_id missing from batch_create result")
            .to_string();

        // read_file on clean committed file (no explicit batch_id -> uses tracked current_batch_id)
        let read_resp = send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "read_file",
                    "arguments": { "path": "hello.txt", "client_request_id": "e2e-read-1" }
                }
            }),
        );
        let read_body = parse_mcp_tool_text(&read_resp);
        assert_eq!(read_body["status"], "SUCCEEDED");
        assert_eq!(read_body["content"]["content"], "committed baseline\n");
        let version_token = read_body["content"]["version_token"]
            .as_str()
            .unwrap()
            .to_string();

        // write_file updating clean committed file
        let write_resp = send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "write_file",
                    "arguments": {
                        "path": "hello.txt",
                        "expected_before_token": version_token,
                        "content": "edited via real mcp stdio!\n",
                        "client_request_id": "e2e-write-1"
                    }
                }
            }),
        );
        let write_body = parse_mcp_tool_text(&write_resp);
        assert_eq!(write_body["status"], "SUCCEEDED");

        // Workspace on disk MUST NOT be modified before human approval + publish!
        assert_eq!(
            fs::read_to_string(repo_dir.join("hello.txt")).unwrap(),
            "committed baseline\n"
        );

        // git(status)
        let git_resp = send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "git",
                    "arguments": { "action": "status", "client_request_id": "e2e-git-1" }
                }
            }),
        );
        let git_body = parse_mcp_tool_text(&git_resp);
        assert_eq!(git_body["status"], "SUCCEEDED");
        assert_eq!(git_body["result"]["exit_code"], 0);

        // batch(seal)
        let seal_resp = send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "batch",
                    "arguments": { "action": "seal", "client_request_id": "e2e-seal-1" }
                }
            }),
        );
        let seal_body = parse_mcp_tool_text(&seal_resp);
        assert_eq!(seal_body["status"], "SUCCEEDED");
        assert_eq!(seal_body["result"]["state"], "SEALED");
    }
    let mcp_status = mcp_child.wait_exit(Duration::from_secs(10));
    assert!(
        mcp_status.success(),
        "porygon mcp serve did not exit cleanly"
    );

    // 4. Approve and publish via `porygon approval grant --publish --yes`
    let approve_out = Command::new(&cli_bin)
        .args([
            "approval",
            "grant",
            "--project-id",
            &project_id,
            "--batch-id",
            &batch_id,
            "--publish",
            "--yes",
            "--format",
            "json",
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .expect("failed to execute porygon approval grant");
    assert!(
        approve_out.status.success(),
        "porygon approval grant failed: {}",
        String::from_utf8_lossy(&approve_out.stderr)
    );
    let approve_json: Value = serde_json::from_slice(&approve_out.stdout).unwrap();
    assert_eq!(approve_json["published"]["state"], "PUBLISHED");

    // 5. Verify real disk flush in workspace!
    assert_eq!(
        fs::read_to_string(repo_dir.join("hello.txt")).unwrap(),
        "edited via real mcp stdio!\n"
    );

    // 6. Query full causal trace via `porygon query trace --format json`
    let trace_out = Command::new(&cli_bin)
        .args([
            "query",
            "trace",
            "--project-id",
            &project_id,
            "--batch-id",
            &batch_id,
            "--format",
            "json",
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .expect("failed to execute porygon query trace");
    assert!(
        trace_out.status.success(),
        "porygon query trace failed: {}",
        String::from_utf8_lossy(&trace_out.stderr)
    );
    let trace: Value = serde_json::from_slice(&trace_out.stdout).unwrap();
    assert_eq!(trace["batch_state"], "PUBLISHED");
    assert!(!trace["operations"].as_array().unwrap().is_empty());
    let has_change = trace["operations"].as_array().unwrap().iter().any(|op| {
        op["changes"]
            .as_array()
            .map(|c| c.iter().any(|ch| ch["original_path"] == "hello.txt"))
            .unwrap_or(false)
    });
    assert!(
        has_change,
        "Causal trace missing ChangeBlob for hello.txt: {trace}"
    );
    assert!(
        !trace["approvals"].as_array().unwrap().is_empty(),
        "Causal trace missing persisted approval record: {trace}"
    );
    let event_types: Vec<&str> = trace["audit_events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["event_type"].as_str())
        .collect();
    for expected in [
        "BATCH_CREATED",
        "FILE_WRITTEN",
        "BATCH_SEALED",
        "BATCH_APPROVED",
        "BATCH_PUBLISHED",
    ] {
        assert!(
            event_types.contains(&expected),
            "Missing audit event '{expected}' in trace: {event_types:?}"
        );
    }

    // 7. E2E-2: Graceful shutdown -> clean exit -> restart against same data_dir
    fs::write(&shutdown_file, "stop").unwrap();
    let exit_status = daemon_guard.wait_exit(Duration::from_secs(15));
    assert!(
        exit_status.success(),
        "porygon-daemon did not exit cleanly on graceful shutdown: {exit_status}"
    );

    let _ = fs::remove_file(&ready_file);
    let _ = fs::remove_file(&shutdown_file);
    let (agent_ep2, ctrl_ep2) = unique_endpoints("vslice_restart");
    let daemon_guard2 = spawn_daemon(
        &data_dir,
        &agent_ep2,
        &ctrl_ep2,
        &ready_file,
        &shutdown_file,
    );

    let trace_out2 = Command::new(&cli_bin)
        .args([
            "query",
            "trace",
            "--project-id",
            &project_id,
            "--batch-id",
            &batch_id,
            "--format",
            "json",
            "--control-endpoint",
            &ctrl_ep2,
        ])
        .output()
        .unwrap();
    assert!(trace_out2.status.success());
    let trace2: Value = serde_json::from_slice(&trace_out2.stdout).unwrap();
    assert_eq!(trace2["batch_state"], "PUBLISHED");

    fs::write(&shutdown_file, "stop").unwrap();
    assert!(daemon_guard2.wait_exit(Duration::from_secs(15)).success());
}

#[test]
fn test_e2e_3_audit_anchor_tamper_and_deletion_fail_closed() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("daemon_data");
    let repo_dir = tmp.path().join("repo");
    let ready_file = tmp.path().join("daemon.ready");
    let shutdown_file = tmp.path().join("daemon.stop");
    let (agent_ep, ctrl_ep) = unique_endpoints("tamper");

    init_git_repo(&repo_dir, "a.txt", "hello\n");

    // First boot + create one audit event (via batch_create) so DB is non-empty
    let guard = spawn_daemon(&data_dir, &agent_ep, &ctrl_ep, &ready_file, &shutdown_file);
    let cli_bin = workspace_bin("porygon");
    let reg = Command::new(&cli_bin)
        .args([
            "project",
            "register",
            &repo_dir.to_string_lossy(),
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .unwrap();
    assert!(reg.status.success());

    let mut mcp = ChildGuard::new(
        Command::new(&cli_bin)
            .args([
                "mcp",
                "serve",
                "--project-root",
                &repo_dir.to_string_lossy(),
                "--endpoint",
                &agent_ep,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    {
        let c = mcp.as_mut().unwrap();
        let mut stdin = c.stdin.take().unwrap();
        let mut stdout = BufReader::new(c.stdout.take().unwrap());
        let resp = send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "batch", "arguments": { "action": "create" } }
            }),
        );
        let _ = parse_mcp_tool_text(&resp);
    }
    assert!(mcp.wait_exit(Duration::from_secs(10)).success());

    fs::write(&shutdown_file, "stop").unwrap();
    assert!(guard.wait_exit(Duration::from_secs(15)).success());
    let _ = fs::remove_file(&ready_file);
    let _ = fs::remove_file(&shutdown_file);

    let anchor_path = data_dir.join("audit.anchor");
    let original_anchor = fs::read_to_string(&anchor_path).unwrap();

    // Case A: Tamper audit.anchor hash -> daemon must fail closed!
    let mut tampered: Value = serde_json::from_str(&original_anchor).unwrap();
    tampered["hash"] = json!("deadbeefdeadbeefdeadbeefdeadbeef");
    fs::write(&anchor_path, tampered.to_string()).unwrap();

    let daemon_bin = workspace_bin("porygon-daemon");
    let (a2, c2) = unique_endpoints("tamper2");
    let out_tamper = Command::new(&daemon_bin)
        .args([
            "--agent-endpoint",
            &a2,
            "--control-endpoint",
            &c2,
            "--data-dir",
            &data_dir.to_string_lossy(),
            "--quota-bytes",
            "20971520",
            "--recovery-reserve-bytes",
            "1048576",
            "--ready-file",
            &ready_file.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        !out_tamper.status.success(),
        "Tampered audit.anchor MUST fail closed"
    );
    assert!(
        !ready_file.exists(),
        "IPC listeners must never open when audit.anchor is tampered"
    );

    // Case B: Delete audit.anchor on non-empty DB -> daemon must fail closed!
    fs::remove_file(&anchor_path).unwrap();
    let (a3, c3) = unique_endpoints("tamper3");
    let out_missing = Command::new(&daemon_bin)
        .args([
            "--agent-endpoint",
            &a3,
            "--control-endpoint",
            &c3,
            "--data-dir",
            &data_dir.to_string_lossy(),
            "--quota-bytes",
            "20971520",
            "--recovery-reserve-bytes",
            "1048576",
            "--ready-file",
            &ready_file.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        !out_missing.status.success(),
        "Deleted audit.anchor on non-empty DB MUST fail closed"
    );
    assert!(
        !ready_file.exists(),
        "IPC listeners must never open when audit.anchor is deleted"
    );
}

#[test]
fn test_e2e_4_control_plane_backup_gc_reveal_and_ui() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("daemon_data");
    let repo_dir = tmp.path().join("repo");
    let ready_file = tmp.path().join("daemon.ready");
    let shutdown_file = tmp.path().join("daemon.stop");
    let (agent_ep, ctrl_ep) = unique_endpoints("ctrlops");

    init_git_repo(&repo_dir, "readme.txt", "initial\n");
    let daemon_guard = spawn_daemon(&data_dir, &agent_ep, &ctrl_ep, &ready_file, &shutdown_file);
    let cli_bin = workspace_bin("porygon");

    let reg = Command::new(&cli_bin)
        .args([
            "project",
            "register",
            &repo_dir.to_string_lossy(),
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .unwrap();
    assert!(reg.status.success());
    let project_toml = fs::read_to_string(repo_dir.join(".porygon/config.toml")).unwrap();
    let parsed_toml: toml::Value = toml::from_str(&project_toml).unwrap();
    let project_id = parsed_toml["project"]["id"].as_str().unwrap().to_string();

    // Create a batch, write a secret file, and seal it via MCP
    let mut mcp = ChildGuard::new(
        Command::new(&cli_bin)
            .args([
                "mcp",
                "serve",
                "--project-root",
                &repo_dir.to_string_lossy(),
                "--endpoint",
                &agent_ep,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let batch_id: String;
    {
        let c = mcp.as_mut().unwrap();
        let mut stdin = c.stdin.take().unwrap();
        let mut stdout = BufReader::new(c.stdout.take().unwrap());

        let create = parse_mcp_tool_text(&send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "batch", "arguments": { "action": "create" } }
            }),
        ));
        batch_id = create["result"]["batch_id"].as_str().unwrap().to_string();

        let _ = parse_mcp_tool_text(&send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {
                    "name": "write_file",
                    "arguments": {
                        "path": "secret.txt",
                        "expected_before_token": "nonexistent",
                        "content": "top-secret-token-value\n"
                    }
                }
            }),
        ));

        let _ = parse_mcp_tool_text(&send_mcp(
            &mut stdin,
            &mut stdout,
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": { "name": "batch", "arguments": { "action": "seal" } }
            }),
        ));
    }
    assert!(mcp.wait_exit(Duration::from_secs(10)).success());

    // Approve and publish
    let approve = Command::new(&cli_bin)
        .args([
            "approval",
            "grant",
            "--project-id",
            &project_id,
            "--batch-id",
            &batch_id,
            "--publish",
            "--yes",
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .unwrap();
    assert!(
        approve.status.success(),
        "approval failed: {}",
        String::from_utf8_lossy(&approve.stderr)
    );

    // 1. Backup create & verify
    let backup_dir = tmp.path().join("backup_archive");
    let quarantine_dir = tmp.path().join("backup_quarantine");
    let b_create = Command::new(&cli_bin)
        .args([
            "backup",
            "create",
            "--target-dir",
            &backup_dir.to_string_lossy(),
            "--passphrase",
            "strong-e2e-passphrase",
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .unwrap();
    assert!(
        b_create.status.success(),
        "backup create failed: {}",
        String::from_utf8_lossy(&b_create.stderr)
    );
    let created_manifest: Value = serde_json::from_slice(&b_create.stdout).unwrap();

    let b_verify = Command::new(&cli_bin)
        .args([
            "backup",
            "verify",
            "--backup-dir",
            &backup_dir.to_string_lossy(),
            "--quarantine-dir",
            &quarantine_dir.to_string_lossy(),
            "--passphrase",
            "strong-e2e-passphrase",
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .unwrap();
    assert!(
        b_verify.status.success(),
        "backup verify failed: {}",
        String::from_utf8_lossy(&b_verify.stderr)
    );
    let verified_manifest: Value = serde_json::from_slice(&b_verify.stdout).unwrap();
    assert_eq!(
        created_manifest["backup_id"],
        verified_manifest["backup_id"]
    );

    // 2. User-directed GC (must preserve referenced blobs)
    let gc_out = Command::new(&cli_bin)
        .args(["gc", "--control-endpoint", &ctrl_ep])
        .output()
        .unwrap();
    assert!(
        gc_out.status.success(),
        "gc failed: {}",
        String::from_utf8_lossy(&gc_out.stderr)
    );
    let gc_json: Value = serde_json::from_slice(&gc_out.stdout).unwrap();
    assert!(
        gc_json["remaining_blobs"].as_u64().unwrap() >= 1,
        "GC must not delete referenced blobs: {gc_json}"
    );

    // 3. Audited secret reveal (streams plaintext; audit record must NEVER store plaintext)
    let reveal_out = Command::new(&cli_bin)
        .args([
            "reveal",
            "--project-id",
            &project_id,
            "--batch-id",
            &batch_id,
            "--path",
            "secret.txt",
            "--yes",
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .unwrap();
    assert!(
        reveal_out.status.success(),
        "reveal failed: {}",
        String::from_utf8_lossy(&reveal_out.stderr)
    );
    let revealed_stdout = String::from_utf8_lossy(&reveal_out.stdout);
    assert!(revealed_stdout.contains("top-secret-token-value"));

    let trace_out = Command::new(&cli_bin)
        .args([
            "query",
            "trace",
            "--project-id",
            &project_id,
            "--batch-id",
            &batch_id,
            "--format",
            "json",
            "--control-endpoint",
            &ctrl_ep,
        ])
        .output()
        .unwrap();
    let trace_str = String::from_utf8_lossy(&trace_out.stdout);
    assert!(trace_str.contains("SECRET_REVEALED"));
    assert!(
        !trace_str.contains("top-secret-token-value"),
        "Audit log MUST NEVER contain revealed secret plaintext!"
    );

    // 4. Launch `porygon ui` and verify live HTTP responses from ControlUiServer
    let mut ui_guard = ChildGuard::new(
        Command::new(&cli_bin)
            .args([
                "ui",
                "--port",
                "0",
                "--token",
                "e2e-ui-secret-token",
                "--max-seconds",
                "10",
                "--control-endpoint",
                &ctrl_ep,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn porygon ui"),
    );
    let ui_info: Value = {
        let mut reader = BufReader::new(ui_guard.as_mut().unwrap().stdout.take().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("Invalid JSON from porygon ui")
    };
    let ui_port = ui_info["port"].as_u64().unwrap() as u16;
    let ui_token = ui_info["session_token"].as_str().unwrap();

    // Query live /api/batches
    let mut tcp = TcpStream::connect(format!("127.0.0.1:{ui_port}")).unwrap();
    write!(
        tcp,
        "GET /api/batches HTTP/1.1\r\nHost: 127.0.0.1:{ui_port}\r\nX-Porygon-Token: {ui_token}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut http_resp = String::new();
    tcp.read_to_string(&mut http_resp).unwrap();
    assert!(
        http_resp.starts_with("HTTP/1.1 200 OK"),
        "Expected 200 OK from /api/batches, got: {http_resp}"
    );
    assert!(
        http_resp.contains(&batch_id),
        "Live Control UI /api/batches must include real batch_id: {http_resp}"
    );

    // Query live /api/storage
    let mut tcp2 = TcpStream::connect(format!("127.0.0.1:{ui_port}")).unwrap();
    write!(
        tcp2,
        "GET /api/storage HTTP/1.1\r\nHost: 127.0.0.1:{ui_port}\r\nX-Porygon-Token: {ui_token}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut http_resp2 = String::new();
    tcp2.read_to_string(&mut http_resp2).unwrap();
    assert!(
        http_resp2.starts_with("HTTP/1.1 200 OK"),
        "Expected 200 OK from /api/storage, got: {http_resp2}"
    );
    assert!(
        !http_resp2.contains("524288000"),
        "Control UI /api/storage must return live metrics, not hardcoded 500 MiB dummy"
    );

    drop(ui_guard);
    fs::write(&shutdown_file, "stop").unwrap();
    assert!(daemon_guard.wait_exit(Duration::from_secs(15)).success());
}
