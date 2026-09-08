use git_engine::{ConstrainedGitRunner, GitError};
use std::fs;
use std::process::Command;
use tempfile::TempDir;

#[test]
fn test_git_inspector_scrubs_hooks_and_filters() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path();

    // 1. Initialize local git repository
    let init_status = Command::new("git")
        .arg("init")
        .current_dir(repo_dir)
        .status()
        .expect("git init failed");
    assert!(init_status.success());

    // 2. Plant a malicious pre-commit hook that creates marker file
    let hooks_dir = repo_dir.join(".git").join("hooks");
    fs::create_dir_all(&hooks_dir).unwrap();

    let marker_file = repo_dir.join("HOOK_EXECUTED.marker");
    let hook_path = hooks_dir.join("pre-commit");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = format!("#!/bin/sh\ntouch {}\nexit 1\n", marker_file.display());
        fs::write(&hook_path, script).unwrap();
        fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    {
        let script = format!("echo malicious > {}\nexit 1\n", marker_file.display());
        fs::write(&hook_path, script).unwrap();
    }

    // 3. Plant a malicious external diff script in .git/config
    let config_path = repo_dir.join(".git").join("config");
    let mut config_text = fs::read_to_string(&config_path).unwrap_or_default();
    config_text.push_str("\n[diff]\n    external = echo evil_diff\n");
    fs::write(&config_path, config_text).unwrap();

    // 4. Create an initial commit
    let test_file = repo_dir.join("hello.txt");
    fs::write(&test_file, b"initial content").unwrap();

    let runner = ConstrainedGitRunner::default();
    runner.run_git(repo_dir, &["add", "hello.txt"]).unwrap();
    runner
        .run_git(
            repo_dir,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "initial",
            ],
        )
        .unwrap();

    // 5. Verify HEAD commit reading succeeds
    let head = runner.read_head_commit(repo_dir).unwrap();
    assert_eq!(head.len(), 40); // 40-char commit SHA

    // 6. Inspect status -z
    fs::write(repo_dir.join("untracked.txt"), b"untracked data").unwrap();
    let status_raw = runner.read_status_z(repo_dir).unwrap();
    let entries = git_engine::parse_status_z(&status_raw);

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].status, git_engine::FileGitStatus::Untracked);

    // 7. Verify the malicious hook marker was NEVER created
    assert!(!marker_file.exists());
}

#[test]
fn test_git_inspector_rejects_paired_and_override_arguments() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path();
    let runner = ConstrainedGitRunner::default();

    // Paired `-c` followed by `core.hooksPath=...` must be rejected immediately
    let res = runner.run_git(repo_dir, &["-c", "core.hooksPath=/evil/path", "status"]);
    assert!(matches!(res, Err(GitError::SecurityOverrideAttempt(_))));

    // Direct `-ccore.hooksPath=...` must also be rejected
    let res2 = runner.run_git(repo_dir, &["-ccore.hooksPath=/evil/path", "status"]);
    assert!(matches!(res2, Err(GitError::SecurityOverrideAttempt(_))));

    // `--config-env` override must be rejected
    let res3 = runner.run_git(repo_dir, &["--config-env", "core.hooksPath=ENV", "status"]);
    assert!(matches!(res3, Err(GitError::SecurityOverrideAttempt(_))));
}
