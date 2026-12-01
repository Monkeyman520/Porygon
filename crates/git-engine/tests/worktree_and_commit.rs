use domain::BatchId;
use git_engine::{
    CommitSignature, ConstrainedGitRunner, SafeCommitBuilder, SafeObjectMaterializer,
    TemporaryIndexContext, WorktreeJournal, WorktreeManager,
};
use rusqlite::Connection;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn setup_test_repo() -> (TempDir, ConstrainedGitRunner, String) {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path();

    let runner = ConstrainedGitRunner::default();
    runner.run_git(repo_dir, &["init"]).unwrap();
    runner
        .run_git(repo_dir, &["config", "--local", "user.name", "Test User"])
        .unwrap();
    runner
        .run_git(
            repo_dir,
            &["config", "--local", "user.email", "test@example.com"],
        )
        .unwrap();
    // Create initial commit
    let init_file = repo_dir.join("initial.txt");
    fs::write(&init_file, b"initial commit file\n").unwrap();
    runner.run_git(repo_dir, &["add", "initial.txt"]).unwrap();
    runner
        .run_git(repo_dir, &["commit", "-m", "Initial commit"])
        .unwrap();

    let head_commit = runner.read_head_commit(repo_dir).unwrap();
    (tmp, runner, head_commit)
}

#[test]
fn test_detached_locked_worktree_and_recovery() {
    let (tmp, runner, head_commit) = setup_test_repo();
    let repo_dir = tmp.path();

    let mut db_conn = Connection::open_in_memory().unwrap();
    state_store::apply_migrations(&mut db_conn).unwrap();

    let wt_manager = WorktreeManager::new(repo_dir);

    // 1. Create a detached locked worktree
    let batch_id = BatchId::new_v7();
    let wt_dir = repo_dir.join("wt_isolated_batch");

    let managed = wt_manager
        .create_detached_locked_worktree(
            &db_conn,
            batch_id,
            &wt_dir,
            &head_commit,
            Some("Isolated test batch"),
        )
        .unwrap();

    assert_eq!(managed.worktree_path, wt_dir);

    // Verify git recognizes the worktree as locked
    let out = runner
        .run_git(repo_dir, &["worktree", "list", "--porcelain"])
        .unwrap();
    let out_str = String::from_utf8_lossy(&out);
    assert!(out_str.contains("locked"));

    // Verify worktree was created with --no-checkout (initial.txt must NOT be present on disk)
    assert!(wt_dir.exists());
    assert!(!wt_dir.join("initial.txt").exists());

    // 2. Safe materialization: materialize initial.txt directly from object store
    let materializer = SafeObjectMaterializer::new(repo_dir);
    // Write a new blob to git object store
    let new_blob_hash = materializer
        .write_blob_object(b"materialized bytes\n")
        .unwrap();
    materializer
        .materialize_blob(
            &wt_dir,
            Path::new("sub/file.txt"),
            &new_blob_hash,
            Some(0o644),
        )
        .unwrap();

    assert_eq!(
        fs::read(wt_dir.join("sub/file.txt")).unwrap(),
        b"materialized bytes\n"
    );

    // 3. Test Recovery: simulate crash where daemon restarts with active worktrees in journal
    let active = WorktreeJournal::list_active_worktrees(&db_conn).unwrap();
    assert_eq!(active.len(), 1);

    // Call recovery: should cleanly unlock, remove, and update journal
    let recovered_count = wt_manager.recover_active_worktrees(&db_conn).unwrap();
    assert_eq!(recovered_count, 1);
    assert!(!wt_dir.exists());

    let active_after = WorktreeJournal::list_active_worktrees(&db_conn).unwrap();
    assert_eq!(active_after.len(), 0);
}

#[test]
fn test_temporary_index_commit_without_mutating_real_index() {
    let (tmp, runner, head_commit) = setup_test_repo();
    let repo_dir = tmp.path();

    // Verify real repo index has only initial.txt
    let real_status = runner.read_status_z(repo_dir).unwrap();
    assert!(real_status.is_empty());

    // Record mtime / size of the real .git/index
    let real_index_path = repo_dir.join(".git/index");
    let _real_index_metadata = fs::metadata(&real_index_path).unwrap();

    // Create private temporary index
    let temp_index_path = repo_dir.join("temp_index.bin");
    let temp_index = TemporaryIndexContext::new(repo_dir, &temp_index_path);

    // 1. Read existing head commit tree into temporary index
    temp_index.read_tree(&head_commit).unwrap();
    assert!(temp_index_path.exists());

    // 2. Stage a new blob into Git object store and add to temporary index
    let materializer = SafeObjectMaterializer::new(repo_dir);
    let blob_hash = materializer
        .write_blob_object(b"new feature content\n")
        .unwrap();
    temp_index
        .add_blob(0o100644, &blob_hash, Path::new("src/feature.rs"))
        .unwrap();

    // 3. Write tree from temporary index
    let new_tree_hash = temp_index.write_tree().unwrap();

    // 4. Create commit pointing to new tree
    let commit_builder = SafeCommitBuilder::new(repo_dir);
    let author = CommitSignature::new("Agent Author", "agent@porygon.local");
    let committer = CommitSignature::new("Daemon Committer", "daemon@porygon.local");
    let new_commit_hash = commit_builder
        .create_commit(
            &new_tree_hash,
            &[&head_commit],
            "Add feature in isolated batch\n\nSigned-off-by: Daemon",
            Some(&author),
            Some(&committer),
        )
        .unwrap();

    assert!(new_commit_hash.len() >= 40);

    // Clean up temporary index
    temp_index.cleanup().unwrap();
    assert!(!temp_index_path.exists());

    // 5. CRITICAL VERIFICATION: The real repository's index and working directory are completely untouched!
    let real_status_after = runner.read_status_z(repo_dir).unwrap();
    assert!(
        real_status_after.is_empty(),
        "Real repository status must remain 100% clean!"
    );

    let current_head = runner.read_head_commit(repo_dir).unwrap();
    assert_eq!(
        current_head, head_commit,
        "Real HEAD must remain unchanged!"
    );
    assert!(
        !repo_dir.join("src/feature.rs").exists(),
        "Feature file must not exist in real working directory!"
    );

    // Verify the newly created commit is a valid Git commit object in the object database
    let commit_obj = runner
        .run_git(repo_dir, &["cat-file", "-p", &new_commit_hash])
        .unwrap();
    let commit_str = String::from_utf8_lossy(&commit_obj);
    assert!(commit_str.contains(&format!("tree {}", new_tree_hash)));
    assert!(commit_str.contains(&format!("parent {}", head_commit)));
    assert!(commit_str.contains("Agent Author"));
    assert!(commit_str.contains("Daemon Committer"));
}

#[test]
fn test_materialize_blob_rejects_symlink_escape_and_invalid_object_id() {
    let (tmp, _runner, _head_commit) = setup_test_repo();
    let repo_dir = tmp.path();
    let materializer = SafeObjectMaterializer::new(repo_dir);

    // 1. Invalid object ID length / chars
    let err1 = materializer.materialize_blob(repo_dir, Path::new("test.txt"), "short-hex", None);
    assert!(err1.is_err());

    // 2. Symlink component escape (tested on platforms supporting symlinks)
    #[cfg(unix)]
    {
        let outside_tmp = tempfile::TempDir::new().unwrap();
        let outside_dir = outside_tmp.path();
        let symlink_dir = repo_dir.join("linked_sub");
        std::os::unix::fs::symlink(&outside_dir, &symlink_dir).unwrap();
        let real_hash = materializer
            .write_blob_object(b"real blob content for symlink escape test")
            .unwrap();

        let err2 = materializer.materialize_blob(
            repo_dir,
            Path::new("linked_sub/escape.txt"),
            &real_hash,
            None,
        );
        assert!(err2.is_err());
        let err_msg = format!("{:?}", err2.unwrap_err());
        assert!(err_msg.contains("symlink") || err_msg.contains("ReparsePointRejected"));
    }
}
