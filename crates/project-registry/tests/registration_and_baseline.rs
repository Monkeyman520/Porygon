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
    let reader = rusqlite::Connection::open(db_tmp.path()).unwrap();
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

    // Assert that registered security grade strictly matches the authentic capability probe of the workspace root
    let expected_grade = platform_fs::probe_workspace_security_grade(repo_tmp.path());
    assert_eq!(registered.security_grade, expected_grade);
}

#[test]
fn test_ae2_baseline_capture_dirty_and_untracked_files_reconstructible() {
    let repo_tmp = TempDir::new().unwrap();
    let blob_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    init_git_repo(repo_tmp.path());

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key.clone()).unwrap());
    let registry_service = ProjectRegistryService::new(state_writer.clone());
    let (proj_id, workspace) = registry_service
        .register_project("Test AE2", repo_tmp.path())
        .unwrap();

    let quota_manager = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        10 * 1024 * 1024,
        64 * 1024,
    )));
    let blob_store = Arc::new(BlobStore::new(blob_tmp.path(), quota_manager).unwrap());

    let engine = BaselineCaptureEngine::new(blob_store.clone(), state_writer.clone());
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
    let (batch_id, snapshot) = engine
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

    // 6. Verify SQLite baseline_entries table accurately stores records for full post-crash reconstruction (AE2)
    // Query from read-only connection:
    {
        let reader = rusqlite::Connection::open(db_tmp.path()).unwrap();
        let mut stmt = reader
            .prepare("SELECT relative_path, blob_digest, size_bytes, is_untracked, requires_approval FROM baseline_entries WHERE batch_id = ?1 ORDER BY relative_path ASC")
            .unwrap();
        let rows: Vec<(String, String, i64, i64, i64)> = stmt
            .query_map([batch_id.to_string()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "README.md");
        assert_eq!(rows[0].1, entry_dirty.digest.as_str());
        assert_eq!(rows[0].2, original_dirty_content.len() as i64);
        assert_eq!(rows[0].3, 0); // is_untracked = false
        assert_eq!(rows[0].4, 0); // requires_approval = false

        assert_eq!(rows[1].0, "src_new.rs");
        assert_eq!(rows[1].1, entry_untracked.digest.as_str());
        assert_eq!(rows[1].2, original_untracked_content.len() as i64);
        assert_eq!(rows[1].3, 1); // is_untracked = true
        assert_eq!(rows[1].4, 0); // requires_approval = false
    }

    // 7. AE2 Reconstructibility across process restart:
    // Explicitly drop writer thread and actor channel to simulate daemon restart
    drop(state_writer);

    // Re-instantiate a fresh StateStoreWriter instance pointing to the exact same SQLite database file
    let restarted_writer =
        Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key.clone()).unwrap());
    let restarted_reader = rusqlite::Connection::open(db_tmp.path()).unwrap();

    let mut verify_stmt = restarted_reader
        .prepare("SELECT b.state, be.relative_path, be.blob_digest, be.size_bytes, be.is_untracked, be.requires_approval 
                  FROM batches b JOIN baseline_entries be ON b.batch_id = be.batch_id 
                  WHERE b.batch_id = ?1 ORDER BY be.relative_path ASC")
        .unwrap();

    let reconstructed: Vec<(String, String, String, i64, i64, i64)> = verify_stmt
        .query_map([batch_id.to_string()], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();

    assert_eq!(reconstructed.len(), 2);

    // Verify entry 1: README.md
    assert_eq!(reconstructed[0].0, "OPEN");
    assert_eq!(reconstructed[0].1, "README.md");
    assert_eq!(reconstructed[0].2, entry_dirty.digest.as_str());
    assert_eq!(reconstructed[0].3, original_dirty_content.len() as i64);
    assert_eq!(reconstructed[0].4, 0); // tracked
    assert_eq!(reconstructed[0].5, 0); // no approval

    // Verify entry 2: src_new.rs
    assert_eq!(reconstructed[1].0, "OPEN");
    assert_eq!(reconstructed[1].1, "src_new.rs");
    assert_eq!(reconstructed[1].2, entry_untracked.digest.as_str());
    assert_eq!(reconstructed[1].3, original_untracked_content.len() as i64);
    assert_eq!(reconstructed[1].4, 1); // untracked
    assert_eq!(reconstructed[1].5, 0); // no approval

    let digest1 = domain::BlobDigest::new(&reconstructed[0].2);
    let bytes1 = blob_store.get_blob(proj_id, project_key, &digest1).unwrap();
    assert_eq!(bytes1, original_dirty_content);

    let digest2 = domain::BlobDigest::new(&reconstructed[1].2);
    let bytes2 = blob_store.get_blob(proj_id, project_key, &digest2).unwrap();
    assert_eq!(bytes2, original_untracked_content);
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
    let reader = rusqlite::Connection::open(db_tmp.path()).unwrap();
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

#[test]
fn test_atomic_baseline_creation_failure_leaves_no_partial_batch() {
    let repo_tmp = TempDir::new().unwrap();
    let blob_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    init_git_repo(repo_tmp.path());

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key).unwrap());
    let registry_service = ProjectRegistryService::new(state_writer.clone());
    let (proj_id, workspace) = registry_service
        .register_project("Atomic Rollback Test", repo_tmp.path())
        .unwrap();

    // Create untracked file in repo
    fs::write(repo_tmp.path().join("file.txt"), b"some data").unwrap();

    // Intentionally pass an invalid foreign key workspace_id to trigger a SQLite foreign key constraint violation
    let invalid_workspace_id = domain::WorkspaceId::new_v7();
    let quota_manager = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        10 * 1024 * 1024,
        64 * 1024,
    )));
    let blob_store = Arc::new(BlobStore::new(blob_tmp.path(), quota_manager).unwrap());
    let engine = BaselineCaptureEngine::new(blob_store, state_writer.clone());
    let project_key = b"32-byte-project-secret-key-1234!";

    let res = engine.capture_baseline(proj_id, invalid_workspace_id, repo_tmp.path(), project_key);

    // Capture baseline MUST fail due to SQLite constraint violation!
    assert!(res.is_err());

    // Verify that NO partial batch row was committed to SQLite batches table
    let reader = rusqlite::Connection::open(db_tmp.path()).unwrap();
    let mut count_stmt = reader.prepare("SELECT COUNT(*) FROM batches").unwrap();
    let batch_count: i64 = count_stmt.query_row([], |r| r.get(0)).unwrap();
    assert_eq!(
        batch_count, 0,
        "No partial or orphaned batch must exist after failed baseline capture!"
    );

    // Verify baseline_entries table is also completely clean
    let mut entry_stmt = reader
        .prepare("SELECT COUNT(*) FROM baseline_entries")
        .unwrap();
    let entry_count: i64 = entry_stmt.query_row([], |r| r.get(0)).unwrap();
    assert_eq!(entry_count, 0, "No orphaned baseline entries must exist!");
}
