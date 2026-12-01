#![allow(unused)]
use content_store::{BlobStore, QuotaConfig, QuotaManager};
use domain::{BatchId, ChangeType, ProjectId, WorkspaceId};
use publisher::{
    CanonicalReviewArtifact, CanonicalReviewItem, HumanApprovalRecord, PublishEngine,
    PublishFaultPoint, PublishRecoveryCoordinator,
};
use rusqlite::Connection;
use state_store::StateStoreWriter;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;

fn setup_publish_fixture() -> (
    TempDir,
    PathBuf,
    PathBuf,
    Arc<StateStoreWriter>,
    Arc<BlobStore>,
    Vec<u8>,
    ProjectId,
    WorkspaceId,
    BatchId,
) {
    let tmp = TempDir::new().unwrap();
    let ws_root = tmp.path().join("live_workspace");
    let scratch_dir = tmp.path().join("scratch_backups");
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");

    fs::create_dir_all(&ws_root).unwrap();
    fs::create_dir_all(&scratch_dir).unwrap();

    let hmac_key = b"test-hmac-key-123456789012345678".to_vec();
    let enc_key = b"test-aes-key-1234567890123456789".to_vec();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
    let mut quota_config = QuotaConfig::default();
    quota_config.total_quota_bytes = 10 * 1024 * 1024;
    quota_config.min_recovery_reserve_bytes = 1024 * 1024; // 1 MiB reserve for test tempdir
    let quota = Arc::new(QuotaManager::new(quota_config));
    let blob_store = Arc::new(BlobStore::new(&blob_dir, quota).unwrap());

    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();

    state_writer
        .register_project(proj_id, "test-publish-project")
        .unwrap();
    state_writer
        .register_workspace(
            ws_id,
            proj_id,
            ws_root.to_string_lossy().to_string(),
            "vol-1",
            "STRONG_WRITABLE",
        )
        .unwrap();

    state_writer
        .create_batch(batch_id, ws_id, proj_id, None)
        .unwrap();

    (
        tmp,
        ws_root,
        scratch_dir,
        state_writer,
        blob_store,
        enc_key,
        proj_id,
        ws_id,
        batch_id,
    )
}

#[test]
fn test_publish_clean_flow_and_conflict_detection() {
    let (_tmp, ws_root, scratch_dir, state_writer, blob_store, enc_key, proj_id, _ws_id, batch_id) =
        setup_publish_fixture();

    let mut db_conn = Connection::open_in_memory().unwrap();
    state_store::apply_migrations(&mut db_conn).unwrap();

    // 1. Setup live workspace with original file
    let live_file = ws_root.join("config.toml");
    fs::write(&live_file, b"version = 1\n").unwrap();
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    hasher.update(b"version = 1\n");
    let original_hash = hex::encode(hasher.finalize());

    // 2. Put replacement blob in blob store
    let new_content = b"version = 2\n";
    let after_digest = blob_store
        .put_blob(proj_id, domain::BatchId::new_v7(), &enc_key, new_content)
        .unwrap();

    let review_item = CanonicalReviewItem {
        original_path: PathBuf::from("config.toml"),
        original_path_escaped: "config.toml".to_string(),
        resolved_path: PathBuf::from("config.toml"),
        change_type: ChangeType::Replace,
        before_hash: Some(original_hash.clone()),
        after_hash: Some(after_digest.as_str().to_string()),
        patch_hash: None,
        before_size: Some(12),
        after_size: Some(12),
        is_binary: false,
        is_symlink: false,
        symlink_target: None,
        mode: Some(0o644),
        format_decision_source: Some("editorconfig".to_string()),
        is_truncated: false,
    };

    let artifact = CanonicalReviewArtifact::new(
        batch_id.to_string(),
        proj_id.to_string(),
        ws_root.to_string_lossy().to_string(),
        1,
        vec![review_item],
    );

    let art_digest = artifact.compute_artifact_digest();

    let approval = HumanApprovalRecord::new(
        "appr-1",
        batch_id.to_string(),
        "operator",
        &art_digest,
        "manifest-digest-1",
        3600,
        false,
    );

    let engine = PublishEngine::new(
        &ws_root,
        &scratch_dir,
        blob_store.clone(),
        state_writer.clone(),
        enc_key.clone(),
    );

    // 3. Test Conflict Detection: external modification changes file before publish
    fs::write(&live_file, b"version = 1 (modified externally)\n").unwrap();
    let res_conflict = engine.publish_batch(
        &db_conn,
        &artifact,
        &approval,
        &[(PathBuf::from("config.toml"), original_hash.clone())],
    );
    assert!(res_conflict.is_err());
    match res_conflict.unwrap_err() {
        publisher::PublishError::ConflictDetected { path, expected } => {
            assert_eq!(path, PathBuf::from("config.toml"));
            assert_eq!(expected, original_hash);
        }
        other => panic!("Expected ConflictDetected, got {:?}", other),
    }

    // 4. Restore original file and publish cleanly
    fs::write(&live_file, b"version = 1\n").unwrap();
    let res_clean = engine.publish_batch(
        &db_conn,
        &artifact,
        &approval,
        &[(PathBuf::from("config.toml"), original_hash.clone())],
    );
    if let Err(ref e) = res_clean {
        panic!("res_clean failed with: {:?}", e);
    }

    // Verify live workspace file was updated
    assert_eq!(fs::read(&live_file).unwrap(), b"version = 2\n");
}

#[test]
fn test_publish_fault_injection_and_recovery_ae4() {
    // 1. Test Rollback before COMMIT_DECIDED
    {
        let (
            _tmp,
            ws_root,
            scratch_dir,
            state_writer,
            blob_store,
            enc_key,
            proj_id,
            _ws_id,
            batch_id,
        ) = setup_publish_fixture();
        let mut db_conn = Connection::open_in_memory().unwrap();
        state_store::apply_migrations(&mut db_conn).unwrap();

        let live_file = ws_root.join("data.txt");
        fs::write(&live_file, b"original data\n").unwrap();
        let original_hash =
            "f3403d15a5198083a216f916de15c1e2f3d2f976a169bfa5f67b54a32a6ecb05".to_string();

        let after_digest = blob_store
            .put_blob(
                proj_id,
                domain::BatchId::new_v7(),
                &enc_key,
                b"updated data\n",
            )
            .unwrap();

        let review_item = CanonicalReviewItem {
            original_path: PathBuf::from("data.txt"),
            original_path_escaped: "data.txt".to_string(),
            resolved_path: PathBuf::from("data.txt"),
            change_type: ChangeType::Replace,
            before_hash: Some(original_hash.clone()),
            after_hash: Some(after_digest.as_str().to_string()),
            patch_hash: None,
            before_size: Some(14),
            after_size: Some(13),
            is_binary: false,
            is_symlink: false,
            symlink_target: None,
            mode: Some(0o644),
            format_decision_source: None,
            is_truncated: false,
        };

        let artifact = CanonicalReviewArtifact::new(
            batch_id.to_string(),
            proj_id.to_string(),
            ws_root.to_string_lossy().to_string(),
            1,
            vec![review_item],
        );

        let approval = HumanApprovalRecord::new(
            "appr-2",
            batch_id.to_string(),
            "operator",
            artifact.compute_artifact_digest(),
            "man-2",
            3600,
            false,
        );

        // Subprocess simulation: simulate journal state right before COMMIT_DECIDED
        publisher::PublishJournal::record_barrier(&db_conn, batch_id, "START_PUBLISH").unwrap();

        let backup_file = scratch_dir.join("data.txt.bak");
        fs::write(&backup_file, b"original data\n").unwrap();
        // File was replaced on disk before crash
        fs::write(&live_file, b"updated data\n").unwrap();

        let sha256 = |b: &[u8]| {
            use sha2::Digest;
            let mut h = sha2::Sha256::new();
            h.update(b);
            hex::encode(h.finalize())
        };
        let evidence = publisher::TargetIdentityEvidence {
            target_volume_id: None,
            target_file_id: None,
            observed_before_hash: Some(sha256(b"original data\n")),
            intended_after_hash: Some(sha256(b"updated data\n")),
            target_existed: Some(true),
        };
        let j_id = publisher::PublishJournal::record_file_prepared(
            &db_conn,
            batch_id,
            std::path::Path::new("data.txt"),
            ChangeType::Replace,
            Some(&original_hash),
            Some(after_digest.as_str()),
            Some(&backup_file),
            None,
            &evidence,
        )
        .unwrap();
        publisher::PublishJournal::update_step(
            &db_conn,
            &j_id,
            publisher::FilePublishStep::Replaced,
        )
        .unwrap();

        // Run recovery coordinator
        let recovery = PublishRecoveryCoordinator::new(&ws_root, state_writer.clone());
        let res = recovery.reconcile_batch(&db_conn, batch_id).unwrap();
        assert_eq!(res, "ROLLED_BACK");

        // Verify live file was completely rolled back to exact original preimage!
        assert_eq!(fs::read(&live_file).unwrap(), b"original data\n");
    }

    // 2. Test Roll-Forward after COMMIT_DECIDED
    {
        let (
            _tmp,
            ws_root,
            scratch_dir,
            state_writer,
            blob_store,
            enc_key,
            proj_id,
            _ws_id,
            batch_id,
        ) = setup_publish_fixture();
        let mut db_conn = Connection::open_in_memory().unwrap();
        state_store::apply_migrations(&mut db_conn).unwrap();
        let live_file = ws_root.join("data2.txt");
        fs::write(&live_file, b"new data after commit\n").unwrap();
        publisher::PublishJournal::record_barrier(&db_conn, batch_id, "COMMIT_DECIDED").unwrap();

        let backup_file = scratch_dir.join("data2.txt.bak");
        fs::write(&backup_file, b"old data\n").unwrap();

        let evidence2 = publisher::TargetIdentityEvidence {
            target_volume_id: None,
            target_file_id: None,
            observed_before_hash: None,
            intended_after_hash: None,
            target_existed: Some(true),
        };
        let j_id = publisher::PublishJournal::record_file_prepared(
            &db_conn,
            batch_id,
            std::path::Path::new("data2.txt"),
            ChangeType::Replace,
            None,
            None,
            Some(&backup_file),
            None,
            &evidence2,
        )
        .unwrap();
        publisher::PublishJournal::update_step(
            &db_conn,
            &j_id,
            publisher::FilePublishStep::Replaced,
        )
        .unwrap();

        let recovery = PublishRecoveryCoordinator::new(&ws_root, state_writer.clone());
        let res = recovery.reconcile_batch(&db_conn, batch_id).unwrap();
        assert_eq!(res, "ROLLED_FORWARD");

        // Verify live file retained postimage and was NOT rolled back
        assert_eq!(fs::read(&live_file).unwrap(), b"new data after commit\n");
        // Verify backup was cleaned up
        assert!(!backup_file.exists());
    }
}
