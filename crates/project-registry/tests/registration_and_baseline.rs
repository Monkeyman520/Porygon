use content_store::{BlobStore, QuotaConfig, QuotaManager};
use domain::SecurityGrade;
use project_registry::{
    BaselineBounds, BaselineCaptureEngine, BaselineError, ProjectRegistryService,
};
use state_store::StateStoreWriter;
use std::fs;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use tempfile::{NamedTempFile, TempDir};

fn init_git_repo(path: &std::path::Path) {
    let status = Command::new("git")
        .arg("init")
        .current_dir(path)
        .status()
        .expect("git init failed");
    assert!(status.success());

    fs::write(path.join("README.md"), b"# Project Root\n").unwrap();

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
fn test_project_registration_and_security_grade() {
    let repo_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    init_git_repo(repo_tmp.path());

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key).unwrap());
    let service = ProjectRegistryService::new(state_writer.clone());

    let (proj_id, registered) = service
        .register_project("My Super Project", repo_tmp.path())
        .unwrap();

    assert_eq!(registered.project_id, proj_id);
    assert!(registered.canonical_root.exists());
    assert!(registered.volume_id.starts_with("vol-") || registered.volume_id.starts_with("dev-"));
    assert_eq!(registered.git_head_commit.len(), 40);

    // Verify git_commit_hash was durably persisted in workspaces table in SQLite
    let reader = state_writer.open_reader().unwrap();
    let mut stmt = reader
        .prepare("SELECT git_commit_hash FROM workspaces WHERE workspace_id = ?1")
        .unwrap();
    let persisted_commit: String = stmt
        .query_row(
            rusqlite::params![registered.workspace_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(persisted_commit, registered.git_head_commit);

    #[cfg(windows)]
    assert_eq!(registered.security_grade, SecurityGrade::StrongWritable);
    #[cfg(unix)]
    assert_eq!(registered.security_grade, SecurityGrade::StrongWritable);
}

#[test]
fn test_ae2_baseline_capture_dirty_and_untracked_files_reconstructible() {
    let repo_tmp = TempDir::new().unwrap();
    let blob_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    init_git_repo(repo_tmp.path());

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key).unwrap());
    let registry_service = ProjectRegistryService::new(state_writer.clone());
    let (proj_id, workspace) = registry_service
        .register_project("Test AE2", repo_tmp.path())
        .unwrap();

    let quota_manager = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        10 * 1024 * 1024,
        64 * 1024,
    )));
    let blob_store = Arc::new(BlobStore::new(blob_tmp.path(), quota_manager).unwrap());

    let engine = BaselineCaptureEngine::new(blob_store.clone(), state_writer);
    let project_key = b"32-byte-project-secret-key-1234!";

    // 1. Create dirty tracked file modification
    let tracked_file = repo_tmp.path().join("README.md");
    let original_dirty_content = b"# Modified Title in Dirty Working Tree\n";
    fs::write(&tracked_file, original_dirty_content).unwrap();

    // 2. Create Git-visible untracked file
    let untracked_file = repo_tmp.path().join("src_new.rs");
    let original_untracked_content = b"pub fn hello() -> &'static str { \"world\" }\n";
    fs::write(&untracked_file, original_untracked_content).unwrap();

    // 3. Capture baseline
    let (_batch_id, snapshot) = engine
        .capture_baseline(
            proj_id,
            workspace.workspace_id,
            repo_tmp.path(),
            project_key,
        )
        .unwrap();

    assert_eq!(snapshot.state, domain::BatchState::Open);
    assert_eq!(snapshot.entries.len(), 2);

    let entry_dirty = snapshot
        .entries
        .get(&std::path::PathBuf::from("README.md"))
        .unwrap();
    assert!(!entry_dirty.is_untracked);
    assert!(!entry_dirty.requires_approval);

    let entry_untracked = snapshot
        .entries
        .get(&std::path::PathBuf::from("src_new.rs"))
        .unwrap();
    assert!(entry_untracked.is_untracked);
    assert!(!entry_untracked.requires_approval);

    // 4. AE2 Invariant: Real files later change or get deleted on disk
    fs::write(
        &tracked_file,
        b"# Real disk modified to something completely different\n",
    )
    .unwrap();
    fs::remove_file(&untracked_file).unwrap();

    // 5. Verify captured bytes in Content Store can reconstruct exact original baseline content!
    let recovered_dirty_bytes = blob_store
        .get_blob(proj_id, project_key, &entry_dirty.digest)
        .unwrap();
    assert_eq!(recovered_dirty_bytes, original_dirty_content);

    let recovered_untracked_bytes = blob_store
        .get_blob(proj_id, project_key, &entry_untracked.digest)
        .unwrap();
    assert_eq!(recovered_untracked_bytes, original_untracked_content);
}

#[test]
fn test_baseline_protected_path_requires_approval_enters_waiting_approval() {
    let repo_tmp = TempDir::new().unwrap();
    let blob_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    init_git_repo(repo_tmp.path());

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key).unwrap());
    let registry_service = ProjectRegistryService::new(state_writer.clone());
    let (proj_id, workspace) = registry_service
        .register_project("Protected Path Test", repo_tmp.path())
        .unwrap();

    let quota_manager = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        10 * 1024 * 1024,
        64 * 1024,
    )));
    let blob_store = Arc::new(BlobStore::new(blob_tmp.path(), quota_manager).unwrap());

    let engine = BaselineCaptureEngine::new(blob_store, state_writer.clone());
    let project_key = b"32-byte-project-secret-key-1234!";

    // Create sensitive .env file
    fs::write(repo_tmp.path().join(".env"), b"SECRET_KEY=supersecret").unwrap();

    // Baseline capture succeeds in capturing bytes but puts the batch in WaitingApproval state
    let (batch_id, snapshot) = engine
        .capture_baseline(
            proj_id,
            workspace.workspace_id,
            repo_tmp.path(),
            project_key,
        )
        .unwrap();

    assert_eq!(snapshot.state, domain::BatchState::WaitingApproval);
    let env_entry = snapshot
        .entries
        .get(&std::path::PathBuf::from(".env"))
        .unwrap();
    assert!(env_entry.requires_approval);

    // Verify SQLite state store also reflects WAITING_APPROVAL
    let reader = state_writer.open_reader().unwrap();
    let mut stmt = reader
        .prepare("SELECT state FROM batches WHERE batch_id = ?1")
        .unwrap();
    let state_in_db: String = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(state_in_db, "WAITING_APPROVAL");
}

#[test]
fn test_baseline_bounds_enforcement() {
    let repo_tmp = TempDir::new().unwrap();
    let blob_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    init_git_repo(repo_tmp.path());

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key).unwrap());
    let registry_service = ProjectRegistryService::new(state_writer.clone());
    let (proj_id, workspace) = registry_service
        .register_project("Bounds Test", repo_tmp.path())
        .unwrap();

    let quota_manager = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        10 * 1024 * 1024,
        64 * 1024,
    )));
    let blob_store = Arc::new(BlobStore::new(blob_tmp.path(), quota_manager).unwrap());

    // Strict bounds: max 1 file, max 10 bytes, max depth 2, timeout 60s
    let bounds = BaselineBounds {
        max_file_count: 1,
        max_directory_depth: 2,
        max_file_size_bytes: 10,
        max_total_size_bytes: 20,
        scan_timeout: Duration::from_secs(60),
    };
    let engine = BaselineCaptureEngine::new(blob_store, state_writer).with_bounds(bounds);
    let project_key = b"32-byte-project-secret-key-1234!";

    // Create large file exceeding 10 bytes bound
    fs::write(
        repo_tmp.path().join("large.txt"),
        b"This content is definitely longer than 10 bytes",
    )
    .unwrap();

    let res = engine.capture_baseline(
        proj_id,
        workspace.workspace_id,
        repo_tmp.path(),
        project_key,
    );
    assert!(matches!(res, Err(BaselineError::BoundsExceeded(_))));
}

#[test]
fn test_baseline_depth_bound_enforcement() {
    let repo_tmp = TempDir::new().unwrap();
    let blob_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    init_git_repo(repo_tmp.path());

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key).unwrap());
    let registry_service = ProjectRegistryService::new(state_writer.clone());
    let (proj_id, workspace) = registry_service
        .register_project("Depth Test", repo_tmp.path())
        .unwrap();

    let quota_manager = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        10 * 1024 * 1024,
        64 * 1024,
    )));
    let blob_store = Arc::new(BlobStore::new(blob_tmp.path(), quota_manager).unwrap());

    // Restrict max directory depth to 2
    let bounds = BaselineBounds {
        max_file_count: 100,
        max_directory_depth: 2,
        max_file_size_bytes: 1024,
        max_total_size_bytes: 10240,
        scan_timeout: Duration::from_secs(60),
    };
    let engine = BaselineCaptureEngine::new(blob_store, state_writer).with_bounds(bounds);
    let project_key = b"32-byte-project-secret-key-1234!";

    // Create nested file with depth 4: a/b/c/d.txt
    let deep_dir = repo_tmp.path().join("a").join("b").join("c");
    fs::create_dir_all(&deep_dir).unwrap();
    fs::write(deep_dir.join("d.txt"), b"deep").unwrap();

    let res = engine.capture_baseline(
        proj_id,
        workspace.workspace_id,
        repo_tmp.path(),
        project_key,
    );
    assert!(matches!(res, Err(BaselineError::BoundsExceeded(_))));
}
