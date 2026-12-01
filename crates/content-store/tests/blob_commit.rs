use content_store::{
    BlobStore, CrossStoreCoordinator, PreparedMutation, QuotaConfig, QuotaError, QuotaManager,
    Reconciler,
};
use domain::{BatchId, ChangeBlob, ChangeBlobId, ChangeType, OperationId, ProjectId, WorkspaceId};
use state_store::StateStoreWriter;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::{NamedTempFile, TempDir};

fn test_quota_manager(total: u64, reserve: u64) -> Arc<QuotaManager> {
    Arc::new(QuotaManager::new(QuotaConfig::for_test(total, reserve)))
}

#[test]
fn test_encrypted_blob_put_and_get_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let quota_manager = test_quota_manager(10 * 1024 * 1024, 64 * 1024);
    let store = BlobStore::new(tmp.path(), quota_manager).unwrap();

    let proj_id = ProjectId::new_v7();
    let key = b"my-super-secret-key-32bytes-len";
    let original_data = b"Hello, confidential world!";

    let digest = store
        .put_blob(proj_id, domain::BatchId::new_v7(), key, original_data)
        .unwrap();
    let decrypted = store.get_blob(proj_id, key, &digest).unwrap();

    assert_eq!(decrypted, original_data);

    // Wrong key fails decryption
    let wrong_key = b"wrong-wrong-wrong-wrong-key-32b";
    let fail = store.get_blob(proj_id, wrong_key, &digest);
    assert!(fail.is_err());
}

#[test]
fn test_hmac_sha256_and_random_nonce_duplicate_plaintext() {
    let tmp = TempDir::new().unwrap();
    let quota_manager = test_quota_manager(10 * 1024 * 1024, 64 * 1024);
    let store = BlobStore::new(tmp.path(), quota_manager).unwrap();

    let proj_id = ProjectId::new_v7();
    let key = b"32-byte-secret-key-for-hmac-sha!";
    let data = b"identical repeated content";

    // First write
    let digest1 = store
        .put_blob(proj_id, domain::BatchId::new_v7(), key, data)
        .unwrap();
    let (env1, digest_raw1) =
        content_store::EncryptedEnvelope::encrypt(key, proj_id, data, "test").unwrap();
    let (env2, digest_raw2) =
        content_store::EncryptedEnvelope::encrypt(key, proj_id, data, "test").unwrap();

    assert_eq!(digest1, digest_raw1);
    assert_eq!(digest_raw1, digest_raw2);

    assert_ne!(env1.nonce, env2.nonce);
    assert_ne!(env1.ciphertext, env2.ciphertext);

    assert_eq!(env1.decrypt(key).unwrap(), data);
    assert_eq!(env2.decrypt(key).unwrap(), data);
}

#[test]
fn test_project_local_deduplication_and_quota_accounting() {
    let tmp = TempDir::new().unwrap();
    let quota_manager = test_quota_manager(10 * 1024 * 1024, 64 * 1024);
    let store = BlobStore::new(tmp.path(), quota_manager.clone()).unwrap();

    let proj1 = ProjectId::new_v7();
    let proj2 = ProjectId::new_v7();
    let key1 = b"key-for-project-1-32-bytes-len!";
    let key2 = b"key-for-project-2-32-bytes-len!";
    let data = b"identical content";

    let (u_before, r_before) = quota_manager.current_usage();
    let digest1 = store
        .put_blob(proj1, domain::BatchId::new_v7(), key1, data)
        .unwrap();
    let (u_after_put, r_after_put) = quota_manager.current_usage();

    assert!(u_after_put > u_before);
    assert_eq!(r_after_put, r_before);

    let digest1_again = store
        .put_blob(proj1, domain::BatchId::new_v7(), key1, data)
        .unwrap();
    assert_eq!(digest1, digest1_again);
    let (u_after_dedup, _) = quota_manager.current_usage();
    assert_eq!(u_after_put, u_after_dedup);

    let digest2 = store
        .put_blob(proj2, domain::BatchId::new_v7(), key2, data)
        .unwrap();
    assert_ne!(digest1, digest2);
}

#[test]
fn test_cross_store_atomic_multi_file_mutation() {
    let blob_tmp = TempDir::new().unwrap();
    let db_tmp = NamedTempFile::new().unwrap();
    let hmac_key = b"secret-audit-key-123456789012345".to_vec();

    let state_writer = Arc::new(StateStoreWriter::new(db_tmp.path(), hmac_key).unwrap());
    let quota_manager = test_quota_manager(10 * 1024 * 1024, 64 * 1024);
    let blob_store = Arc::new(BlobStore::new(blob_tmp.path(), quota_manager).unwrap());

    let proj_id = ProjectId::new_v7();
    let ws_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();
    let op_id = OperationId::new_v7();

    state_writer
        .register_project(proj_id, "linearized-proj")
        .unwrap();
    state_writer
        .register_workspace(ws_id, proj_id, "/root", "vol-1", "STRONG_WRITABLE")
        .unwrap();
    state_writer
        .create_batch(batch_id, ws_id, proj_id, None)
        .unwrap();

    let req = state_store::AdmissionRequest::new(
        op_id,
        proj_id,
        domain::ClientRequestId::new("req-multi"),
        "agent",
        "AGENT",
        "digest",
    );
    state_writer.admit_operation(req).unwrap();

    let coordinator = CrossStoreCoordinator::new(blob_store.clone(), state_writer.clone());
    let key = b"my-key-for-linearization-32bytes";

    let before_data = b"Initial file content";
    let after_data = b"Updated file content after patch";
    let patch_data = b"diff --git a b ...";

    let (_before_env, before_digest) =
        content_store::EncryptedEnvelope::encrypt(key, proj_id, before_data, "file").unwrap();
    let (_after_env, after_digest) =
        content_store::EncryptedEnvelope::encrypt(key, proj_id, after_data, "file").unwrap();
    let (_patch_env, patch_digest) =
        content_store::EncryptedEnvelope::encrypt(key, proj_id, patch_data, "patch").unwrap();

    let change = ChangeBlob {
        change_id: ChangeBlobId::new_v7(),
        project_id: proj_id,
        workspace_id: ws_id,
        batch_id,
        operation_id: op_id,
        attempt_id: Some(domain::AttemptId::new_v7()),
        parent_revision: 0,
        sequence: 1,
        change_type: ChangeType::Replace,
        original_path: PathBuf::from("src/lib.rs"),
        resolved_path: PathBuf::from("/root/src/lib.rs"),
        project_relative_path: PathBuf::from("src/lib.rs"),
        before_blob: Some(before_digest),
        after_blob: Some(after_digest),
        patch_blob: Some(patch_digest),
        before_metadata: None,
        after_metadata: None,
        format_decision_source: Some("gitattributes".to_string()),
        created_at: time::OffsetDateTime::now_utc(),
    };

    let mutation = PreparedMutation {
        change,
        key: key.to_vec(),
        before_bytes: Some(before_data.to_vec()),
        after_bytes: Some(after_data.to_vec()),
        patch_bytes: Some(patch_data.to_vec()),
    };

    let committed_ids = coordinator
        .commit_prepared_mutations(batch_id, op_id, Some(0), &[mutation])
        .unwrap();
    assert_eq!(committed_ids.len(), 1);

    // Verify all 3 participating blobs (before, after, patch) exist in SQLite and authenticate
    let reader = rusqlite::Connection::open(db_tmp.path()).unwrap();
    let mut stmt = reader
        .prepare("SELECT count(*) FROM blobs WHERE project_id = ?1")
        .unwrap();
    let count: i64 = stmt
        .query_row(rusqlite::params![proj_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 3);

    // Verify change_blobs row exists
    let mut stmt = reader
        .prepare("SELECT count(*) FROM change_blobs WHERE batch_id = ?1")
        .unwrap();
    let change_count: i64 = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(change_count, 1);

    // Verify intent state was committed
    let mut stmt = reader
        .prepare("SELECT state FROM mutation_intents WHERE batch_id = ?1")
        .unwrap();
    let intent_state: String = stmt
        .query_row(rusqlite::params![batch_id.to_string()], |r| r.get(0))
        .unwrap();
    assert_eq!(intent_state, "COMMITTED");
}

#[test]
fn test_ae5_hard_limit_quota_abort() {
    let quota_config = QuotaConfig::for_test(1000, 50);
    let quota = QuotaManager::new(quota_config);

    let batch1 = BatchId::new_v7();
    let batch2 = BatchId::new_v7();

    let warning = quota.reserve(batch1, 850).unwrap();
    assert!(warning);

    let err = quota.reserve(batch2, 150).unwrap_err();
    match err {
        QuotaError::HardLimitExceeded { owning_batch, .. } => {
            assert_eq!(owning_batch, batch2);
        }
        _ => panic!("Expected HardLimitExceeded"),
    }
}

#[test]
fn test_reconciliation_detects_missing_and_cleans_temporaries() {
    let tmp = TempDir::new().unwrap();
    let quota_manager = test_quota_manager(1024 * 1024, 64 * 1024);
    let store = BlobStore::new(tmp.path(), quota_manager).unwrap();

    let reserve_file = tmp.path().join("recovery_reserve.bin");
    assert!(reserve_file.exists());
    let meta = fs::metadata(&reserve_file).unwrap();
    assert_eq!(meta.len(), 64 * 1024);

    let tmp_file = tmp.path().join("tmp").join("abandoned.tmp");
    fs::write(&tmp_file, b"temporary data").unwrap();

    let cleaned = Reconciler::cleanup_dangling_temporaries(tmp.path()).unwrap();
    assert_eq!(cleaned, 1);
    assert!(!tmp_file.exists());

    let proj_id = ProjectId::new_v7();
    let phantom_digest = domain::BlobDigest::new("deadbeef12345678");
    let res = Reconciler::verify_referenced_blobs(&store, proj_id, &[phantom_digest]);
    assert!(res.is_err());
}

#[test]
fn test_spec_production_default_strictly_2gib() {
    let default_config = QuotaConfig::default();
    let manager = QuotaManager::new(default_config);
    // Spec §19 invariant: max(5% of 10 GiB, 2 GiB) = max(512 MiB, 2 GiB) = 2 GiB
    assert_eq!(manager.recovery_reserve_bytes(), 2 * 1024 * 1024 * 1024);
}
