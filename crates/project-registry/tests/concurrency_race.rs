use content_store::{BlobStore, QuotaConfig, QuotaManager};
use project_registry::{BaselineCaptureEngine, ProjectRegistryService};
use state_store::StateStoreWriter;
use std::fs;
use std::process::Command;
use std::sync::Arc;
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
fn test_concurrency_race_detection_during_baseline_capture() {
    let repo_tmp = TempDir::new().unwrap();
    let blob_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    init_git_repo(repo_tmp.path());

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key).unwrap());
    let registry_service = ProjectRegistryService::new(state_writer.clone());
    let (proj_id, workspace) = registry_service
        .register_project("Race Test", repo_tmp.path())
        .unwrap();

    let quota_manager = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        10 * 1024 * 1024,
        64 * 1024,
    )));
    let blob_store = Arc::new(BlobStore::new(blob_tmp.path(), quota_manager).unwrap());

    // Create untracked file
    let test_file = repo_tmp.path().join("racing_file.txt");
    fs::write(&test_file, b"Original bytes").unwrap();

    // Set up intercept hook to mutate the file concurrently right after the bytes were read,
    // but before post-read handle metadata check runs (simulating external race)
    let hook = Arc::new(|target_path: &std::path::Path| {
        if target_path.file_name().and_then(|s| s.to_str()) == Some("racing_file.txt") {
            // Mutate file length & mtime externally
            fs::write(
                target_path,
                b"External modification race injected! Extra bytes.",
            )
            .unwrap();
        }
    });

    let engine =
        BaselineCaptureEngine::new(blob_store, state_writer).with_read_intercept_hook(hook);
    let project_key = b"32-byte-project-secret-key-1234!";

    // Baseline capture MUST detect concurrent modification race and fail closed!
    let res = engine.capture_baseline(
        proj_id,
        workspace.workspace_id,
        repo_tmp.path(),
        project_key,
    );

    assert!(res.is_err());
    match res.err().unwrap() {
        project_registry::BaselineError::ConcurrentModification(path) => {
            assert!(path.contains("racing_file.txt"));
        }
        other => panic!("Expected ConcurrentModification error, got {:?}", other),
    }
}
