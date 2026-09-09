use domain::BatchId;
use git_engine::{
    ConstrainedGitRunner, GitError, SafeCommitBuilder, SafeObjectMaterializer,
    TemporaryIndexContext, WorktreeJournal, WorktreeManager,
};
use rusqlite::Connection;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

#[test]
fn test_no_process_execution_ae3() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path();

    let runner = ConstrainedGitRunner::default();
    runner.run_git(repo_dir, &["init"]).unwrap();

    let marker_file = tmp.path().join("ADVERSARIAL_MARKER_EXECUTED.txt");

    // 1. Plant malicious pre-commit hook that would create marker_file if executed
    let hooks_dir = repo_dir.join(".git/hooks");
    fs::create_dir_all(&hooks_dir).unwrap();
    let hook_path = hooks_dir.join(if cfg!(windows) {
        "pre-commit.bat"
    } else {
        "pre-commit"
    });

    #[cfg(windows)]
    let script = format!("@echo executed > \"{}\"\r\n", marker_file.display());
    #[cfg(not(windows))]
    let script = format!("#!/bin/sh\necho executed > \"{}\"\n", marker_file.display());

    fs::write(&hook_path, script).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755));
    }

    // 2. Plant malicious filter and diff extensions in repository local config
    runner
        .run_git(
            repo_dir,
            &["config", "--local", "filter.evil.clean", "touch evil_clean"],
        )
        .unwrap();
    runner
        .run_git(
            repo_dir,
            &[
                "config",
                "--local",
                "filter.evil.smudge",
                "touch evil_smudge",
            ],
        )
        .unwrap();
    runner
        .run_git(
            repo_dir,
            &["config", "--local", "diff.external", "touch evil_diff"],
        )
        .unwrap();

    // 3. Plant .gitattributes referencing the evil filter
    fs::write(repo_dir.join(".gitattributes"), "* filter=evil diff=evil\n").unwrap();

    // 4. Create initial commit using SafeCommitBuilder and TemporaryIndexContext
    let materializer = SafeObjectMaterializer::new(repo_dir);
    let blob = materializer.write_blob_object(b"safe bytes\n").unwrap();

    let temp_index_path = repo_dir.join("temp_idx.bin");
    let temp_index = TemporaryIndexContext::new(repo_dir, &temp_index_path);
    temp_index
        .add_blob(0o100644, &blob, Path::new("file.txt"))
        .unwrap();
    let tree_hash = temp_index.write_tree().unwrap();
    temp_index.cleanup().unwrap();

    let commit_builder = SafeCommitBuilder::new(repo_dir);
    let author = git_engine::CommitSignature::new("Safe Author", "author@example.com");
    let commit_hash = commit_builder
        .create_commit(
            &tree_hash,
            &[],
            "Initial commit",
            Some(&author),
            Some(&author),
        )
        .unwrap();

    // Update master ref
    commit_builder
        .update_ref("refs/heads/master", &commit_hash, None)
        .unwrap();

    // 5. Worktree creation under adversarial configuration
    let db_conn = Connection::open_in_memory().unwrap();
    WorktreeJournal::init(&db_conn).unwrap();
    let wt_manager = WorktreeManager::new(repo_dir);
    let wt_dir = repo_dir.join("adversarial_wt");

    let _managed = wt_manager
        .create_detached_locked_worktree(
            &db_conn,
            BatchId::new_v7(),
            &wt_dir,
            &commit_hash,
            Some("Adversarial test"),
        )
        .unwrap();

    // 6. Materialize blob in the worktree
    materializer
        .materialize_blob(&wt_dir, Path::new("file.txt"), &blob, Some(0o644))
        .unwrap();

    // 7. AE3 VERIFICATION: The marker file was NEVER created by any hook or filter!
    assert!(
        !marker_file.exists(),
        "CRITICAL SECURITY FAILURE: Adversarial hook or filter process was executed!"
    );
    assert!(!repo_dir.join("evil_clean").exists());
    assert!(!repo_dir.join("evil_smudge").exists());
    assert!(!repo_dir.join("evil_diff").exists());
}

#[test]
fn test_security_override_arguments_rejected() {
    let tmp = TempDir::new().unwrap();
    let runner = ConstrainedGitRunner::default();

    // Direct caller attempts to pass forbidden parameters must fail immediately
    let res1 = runner.run_git(tmp.path(), &["-c", "core.hooksPath=/tmp/evil", "status"]);
    assert!(matches!(res1, Err(GitError::SecurityOverrideAttempt(_))));

    let res2 = runner.run_git(tmp.path(), &["-c", "filter.clean=sh", "status"]);
    assert!(matches!(res2, Err(GitError::SecurityOverrideAttempt(_))));

    let res3 = runner.run_git(tmp.path(), &["--config-env=core.editor=sh", "status"]);
    assert!(matches!(res3, Err(GitError::SecurityOverrideAttempt(_))));
}
