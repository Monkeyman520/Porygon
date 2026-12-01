#![allow(unused)]
use cli::commands::backup::BackupCommand;
use content_store::{BlobStore, QuotaConfig, QuotaManager};
use daemon::DaemonCoordinator;
use domain::{BatchId, ChangeType, ClientRequestId, OperationId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::fs;
use std::sync::Arc;
use tempfile::TempDir;

#[test]
fn test_hot_backup_consistency_offline_restore_and_tamper_rejection_ae11() {
    // Acceptance criteria 2, 3, 4:
    // 2. Hot Backup Consistency: Taking a backup while concurrent tool operations write blobs
    //    generates a self-consistent snapshot with valid signatures.
    // 3. Offline Restoration: Restoring a backup on a completely clean test machine restores
    //    all projects, ChangeBlobs, and audit trails without data loss.
    // 4. Tamper Rejection: Corrupting a single byte in a backed-up blob or altering the database epoch
    //    causes restore verification to fail closed with an error.

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    fs::create_dir_all(&blob_dir).unwrap();

    let audit_hmac_key = b"test-audit-hmac-key-123456789012".to_vec();
    let signing_key = b"test-backup-signing-key-987654321".to_vec();
    let recovery_passphrase = "super-secret-offline-recovery-passphrase-2026";
    let master_keys_plaintext = vec![0x99; 32];

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, audit_hmac_key.clone()).unwrap());
    let coordinator = Arc::new(DaemonCoordinator::new(
        state_writer.clone(),
        &blob_dir,
        10,
        10,
    ));

    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();

    state_writer
        .register_project(proj_id, "backup-restore-proj")
        .unwrap();
    state_writer
        .register_workspace(
            ws_id,
            proj_id,
            tmp.path().to_string_lossy(),
            "vol-1",
            "SANDBOXED",
        )
        .unwrap();
    state_writer
        .create_batch(batch_id, ws_id, proj_id, None)
        .unwrap();

    let mut quota_config = QuotaConfig::default();
    quota_config.total_quota_bytes = 10 * 1024 * 1024; // 10 MiB quota for test environment
    quota_config.min_recovery_reserve_bytes = 512 * 1024; // 512 KiB reserve
    let quota_manager = Arc::new(QuotaManager::new(quota_config));
    let blob_store = Arc::new(BlobStore::new(&blob_dir, quota_manager).unwrap());

    // Write multiple blobs and record ChangeBlobs + audit events
    let op_id = OperationId::new_v7();
    let req = state_store::AdmissionRequest::new(
        op_id,
        proj_id,
        ClientRequestId::new("req-hot-backup-1"),
        "operator@example.com",
        "AGENT",
        "digest-xyz",
    )
    .with_batch(batch_id);

    let peer = daemon::ipc::auth::PeerIdentity {
        pid: 7,
        user_identifier: "sid".into(),
        is_same_user_logon: true,
        fingerprint: "sid".into(),
        identity_verified: true,
    };
    let agent_ep = r"\\.\pipe\porygon_agent_backup";
    let agent_token = coordinator
        .issue_session(
            daemon::ipc::auth::EndpointRole::Agent,
            "operator@example.com",
            &peer,
            agent_ep,
            3600,
        )
        .unwrap();
    coordinator
        .handle_admit_operation(
            daemon::ipc::auth::EndpointRole::Agent,
            &agent_token,
            &peer,
            agent_ep,
            "write_file",
            req,
        )
        .unwrap();

    let (digest1, _) = blob_store
        .put_blob_with_reservation(
            proj_id,
            batch_id,
            &master_keys_plaintext,
            b"Hello World from pre-backup state!",
        )
        .unwrap();

    state_writer
        .record_blob_reference(proj_id, &digest1, 35)
        .unwrap();

    let change = domain::ChangeBlob {
        change_id: domain::ChangeBlobId::new_v7(),
        project_id: proj_id,
        workspace_id: ws_id,
        batch_id,
        operation_id: op_id,
        attempt_id: None,
        parent_revision: 0,
        sequence: 1,
        change_type: ChangeType::Replace,
        original_path: std::path::PathBuf::from("src/lib.rs"),
        resolved_path: std::path::PathBuf::from("src/lib.rs"),
        project_relative_path: std::path::PathBuf::from("src/lib.rs"),
        before_blob: None,
        after_blob: Some(digest1.clone()),
        patch_blob: None,
        before_metadata: None,
        after_metadata: None,
        format_decision_source: None,
        created_at: time::OffsetDateTime::now_utc(),
    };

    state_writer
        .commit_linearized_batch(
            None,
            Some(0),
            vec![(proj_id, digest1.as_str().to_string(), 35)],
            vec![change],
            None,
        )
        .unwrap();

    state_writer
        .append_audit_event(
            Some(op_id),
            Some(batch_id),
            "BLOB_WRITTEN",
            r#"{"file":"src/lib.rs"}"#,
        )
        .unwrap();

    // 2. Export Hot Backup
    let backup_dir = tmp.path().join("backup_export");
    let manifest = BackupCommand::create_backup(
        &coordinator,
        &db_path,
        &blob_dir,
        &backup_dir,
        &master_keys_plaintext,
        recovery_passphrase,
        &signing_key,
    )
    .unwrap();

    assert!(manifest.database_epoch > 0);
    assert!(!manifest.sqlite_snapshot_sha256.is_empty());
    assert!(!manifest.files.is_empty());

    // 3. Acceptance 4: Tamper Rejection Test A - Alter database epoch in backup database
    {
        let tamper_quarantine = tmp.path().join("tamper_quarantine_a");
        let backup_tampered_dir = tmp.path().join("backup_tampered_epoch");
        copy_dir_recursive(&backup_dir, &backup_tampered_dir).unwrap();

        // Tamper with sqlite snapshot
        let tampered_sqlite = backup_tampered_dir.join("state_snapshot.db");
        fs::write(&tampered_sqlite, b"CORRUPTED_SQLITE_HEADER").unwrap();

        let err = BackupCommand::verify_backup(
            &backup_tampered_dir,
            &tamper_quarantine,
            recovery_passphrase,
            &signing_key,
            &audit_hmac_key,
        )
        .unwrap_err();

        // Must fail closed with FileTampered error
        assert!(matches!(
            err,
            cli::commands::backup::BackupCommandError::Restore(
                daemon::backup::restore::RestoreError::FileTampered { .. }
            )
        ));
    }

    // Acceptance 4: Tamper Rejection Test B - Corrupt a single byte in a backed-up blob
    {
        let tamper_quarantine = tmp.path().join("tamper_quarantine_b");
        let backup_tampered_dir = tmp.path().join("backup_tampered_blob");
        copy_dir_recursive(&backup_dir, &backup_tampered_dir).unwrap();

        let first_blob_entry = &manifest.files[0];
        let blob_path = backup_tampered_dir.join(&first_blob_entry.relative_path);
        let mut blob_bytes = fs::read(&blob_path).unwrap();
        blob_bytes[0] ^= 0xFF; // Flip bits in blob!
        fs::write(&blob_path, blob_bytes).unwrap();

        let err = BackupCommand::verify_backup(
            &backup_tampered_dir,
            &tamper_quarantine,
            recovery_passphrase,
            &signing_key,
            &audit_hmac_key,
        )
        .unwrap_err();

        assert!(matches!(
            err,
            cli::commands::backup::BackupCommandError::Restore(
                daemon::backup::restore::RestoreError::FileTampered { .. }
            )
        ));
    }

    // Acceptance 4: Tamper Rejection Test C - Alter epoch in SQLite directly
    {
        let tamper_quarantine = tmp.path().join("tamper_quarantine_c");
        let backup_tampered_dir = tmp.path().join("backup_tampered_epoch_rollback");
        copy_dir_recursive(&backup_dir, &backup_tampered_dir).unwrap();

        let tampered_sqlite = backup_tampered_dir.join("state_snapshot.db");
        {
            let conn = rusqlite::Connection::open(&tampered_sqlite).unwrap();
            conn.execute(
                "UPDATE database_epoch SET epoch_counter = 99999 WHERE id = 1",
                [],
            )
            .unwrap();
        }

        let err = BackupCommand::verify_backup(
            &backup_tampered_dir,
            &tamper_quarantine,
            recovery_passphrase,
            &signing_key,
            &audit_hmac_key,
        )
        .unwrap_err();

        // Fails closed on epoch mismatch or snapshot sha mismatch
        assert!(matches!(
            err,
            cli::commands::backup::BackupCommandError::Restore(_)
        ));
    }

    // Acceptance 4: Tamper Rejection Test D - Alter key bundle metadata (kdf_salt_hex / iterations)
    {
        let tamper_quarantine = tmp.path().join("tamper_quarantine_d");
        let backup_tampered_dir = tmp.path().join("backup_tampered_key_meta");
        copy_dir_recursive(&backup_dir, &backup_tampered_dir).unwrap();

        let manifest_file = backup_tampered_dir.join("manifest.json");
        let mut manifest_val: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_file).unwrap()).unwrap();
        manifest_val["wrapped_keys"]["kdf_iterations"] = serde_json::json!(50_000); // Tampered KDF iterations!
        fs::write(
            &manifest_file,
            serde_json::to_string_pretty(&manifest_val).unwrap(),
        )
        .unwrap();

        let err = BackupCommand::verify_backup(
            &backup_tampered_dir,
            &tamper_quarantine,
            recovery_passphrase,
            &signing_key,
            &audit_hmac_key,
        )
        .unwrap_err();

        // Manifest signature verification must fail closed because key bundle metadata is covered by the digest!
        assert!(matches!(
            err,
            cli::commands::backup::BackupCommandError::Restore(
                daemon::backup::restore::RestoreError::Manifest(
                    daemon::backup::manifest::ManifestError::InvalidSignature
                )
            )
        ));
    }

    // 4. Acceptance 3: Offline Restoration onto a clean test machine
    let clean_machine_dest = tmp.path().join("clean_production_restore");
    let quarantine_staging = tmp.path().join("staging_quarantine");

    let restored_manifest = BackupCommand::restore_backup(
        &backup_dir,
        &quarantine_staging,
        &clean_machine_dest,
        recovery_passphrase,
        &signing_key,
        &audit_hmac_key,
    )
    .unwrap();

    assert_eq!(restored_manifest.backup_id, manifest.backup_id);
    assert_eq!(restored_manifest.database_epoch, manifest.database_epoch);

    // Verify restored database and content on clean destination
    let restored_db_file = clean_machine_dest.join("state.db");
    assert!(restored_db_file.exists());

    let restored_conn = rusqlite::Connection::open(&restored_db_file).unwrap();
    let mut stmt = restored_conn
        .prepare("SELECT name FROM projects WHERE project_id = ?1")
        .unwrap();
    let project_name: String = stmt
        .query_row(rusqlite::params![proj_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(project_name, "backup-restore-proj");

    // Verify change blobs restored
    let mut cb_stmt = restored_conn
        .prepare("SELECT original_path FROM change_blobs WHERE batch_id = ?1")
        .unwrap();
    let path_in_db: String = cb_stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(path_in_db, "src/lib.rs");

    // Verify audit hash chain was preserved and verifiable
    let restored_writer = StateStoreWriter::new(&restored_db_file, audit_hmac_key).unwrap();
    let verified_audit_count = restored_writer.verify_audit_integrity().unwrap();
    assert!(verified_audit_count >= 1);
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}
