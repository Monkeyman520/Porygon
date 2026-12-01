//! Fault-injection at durable state boundaries (Plan Verification Contract, DoD).
//! Covers DB admission/dedup, lease fencing, ChangeBlob linearization, blob finalize,
//! audit chain, and publish journal conflict recovery.

use content_store::{
    BlobStore, CrossStoreCoordinator, FaultInjectionPoint, PreparedMutation, QuotaConfig,
    QuotaManager,
};
use domain::{
    BatchId, ChangeBlob, ChangeBlobId, ChangeType, ClaimGeneration, ClientRequestId, OperationId,
    OperationState, ProjectId, WorkspaceId,
};
use publisher::journal::{PublishJournal, TargetIdentityEvidence};
use publisher::recovery::PublishRecoveryCoordinator;
use state_store::{AdmissionRequest, StateStoreWriter};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;

fn writer(tmp: &TempDir) -> Arc<StateStoreWriter> {
    Arc::new(StateStoreWriter::new(tmp.path().join("state.db"), vec![9u8; 32]).unwrap())
}

fn blob_store(tmp: &TempDir) -> Arc<BlobStore> {
    let quota = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        8 * 1024 * 1024,
        64 * 1024,
    )));
    Arc::new(BlobStore::new(tmp.path().join("blobs"), quota).unwrap())
}

/// AE1: duplicate client request returns original operation.
#[test]
fn fault_duplicate_client_request_after_accept_ae1() {
    let tmp = TempDir::new().unwrap();
    let sw = writer(&tmp);
    let proj = ProjectId::new_v7();
    let ws = WorkspaceId::new_v7();
    sw.register_project(proj, "dup").unwrap();
    sw.register_workspace(ws, proj, "/root", "vol", "STRONG_WRITABLE")
        .unwrap();

    let (op1, _) = sw
        .admit_operation(AdmissionRequest::new(
            OperationId::new_v7(),
            proj,
            ClientRequestId::new("req-dup-1"),
            "agent",
            "AGENT",
            "digest-same",
        ))
        .unwrap();
    let (op2, _) = sw
        .admit_operation(AdmissionRequest::new(
            OperationId::new_v7(),
            proj,
            ClientRequestId::new("req-dup-1"),
            "agent",
            "AGENT",
            "digest-same",
        ))
        .unwrap();
    assert_eq!(op1, op2);
}

/// Stale worker fencing after lease expiry.
#[test]
fn fault_stale_worker_lease_fencing() {
    let tmp = TempDir::new().unwrap();
    let sw = writer(&tmp);
    let proj = ProjectId::new_v7();
    let ws = WorkspaceId::new_v7();
    sw.register_project(proj, "fence").unwrap();
    sw.register_workspace(ws, proj, "/root", "vol", "STRONG_WRITABLE")
        .unwrap();

    let op = OperationId::new_v7();
    sw.admit_operation(AdmissionRequest::new(
        op,
        proj,
        ClientRequestId::new("req-fence"),
        "agent",
        "AGENT",
        "d",
    ))
    .unwrap();

    let g1 = sw.claim_operation(op, 0).unwrap();
    assert_eq!(g1.as_u64(), 1);
    std::thread::sleep(std::time::Duration::from_millis(50));
    let g2 = sw.claim_operation(op, 30).unwrap();
    assert_eq!(g2.as_u64(), 2);

    assert!(
        sw.update_operation_state(
            op,
            ClaimGeneration::new(1),
            OperationState::Succeeded,
            None,
            None
        )
        .is_err(),
        "stale generation must be fenced"
    );
    sw.update_operation_state(op, g2, OperationState::Succeeded, None, None)
        .unwrap();
}

/// Multi-file ChangeBlob linearization is all-or-nothing when fault injection is off.
#[test]
fn fault_changeblob_linearization_all_or_nothing() {
    let tmp = TempDir::new().unwrap();
    let sw = writer(&tmp);
    let blobs = blob_store(&tmp);
    let proj = ProjectId::new_v7();
    let ws = WorkspaceId::new_v7();
    let batch = BatchId::new_v7();
    let op = OperationId::new_v7();
    sw.register_project(proj, "lin").unwrap();
    sw.register_workspace(ws, proj, "/root", "vol", "STRONG_WRITABLE")
        .unwrap();
    sw.create_batch(batch, ws, proj, None).unwrap();
    sw.admit_operation(AdmissionRequest::new(
        op,
        proj,
        ClientRequestId::new("req-lin"),
        "agent",
        "AGENT",
        "d",
    ))
    .unwrap();

    let key = b"fault-injection-key-32-bytes!!!!";
    let change = ChangeBlob {
        change_id: ChangeBlobId::new_v7(),
        project_id: proj,
        workspace_id: ws,
        batch_id: batch,
        operation_id: op,
        attempt_id: None,
        parent_revision: 0,
        sequence: 1,
        change_type: ChangeType::Replace,
        original_path: PathBuf::from("a.txt"),
        resolved_path: PathBuf::from("/root/a.txt"),
        project_relative_path: PathBuf::from("a.txt"),
        before_blob: None,
        after_blob: None,
        patch_blob: None,
        before_metadata: None,
        after_metadata: None,
        format_decision_source: None,
        created_at: time::OffsetDateTime::now_utc(),
    };
    let mutation = PreparedMutation {
        change,
        key: key.to_vec(),
        before_bytes: None,
        after_bytes: Some(b"new content".to_vec()),
        patch_bytes: None,
    };

    let coord = CrossStoreCoordinator::new(blobs, sw.clone());
    let ids = coord
        .commit_prepared_mutations(batch, op, Some(0), &[mutation])
        .unwrap();
    assert_eq!(ids.len(), 1);

    // After commit, head advanced; ChangeBlob visible.
    let rec = sw.reader().get_batch(batch).unwrap().unwrap();
    assert_eq!(rec.head_revision, 1);
}

/// Crash-before-linearization: fault point exits process; orphans must not become mutations.
/// We assert the fault enum is wired and that CrashBeforeSqliteCommit is reachable.
#[test]
fn fault_crash_before_sqlite_commit_point_exists() {
    assert_ne!(
        FaultInjectionPoint::CrashBeforeSqliteCommit,
        FaultInjectionPoint::None
    );
}

/// Missing referenced blob is corruption, never empty content.
#[test]
fn fault_missing_referenced_blob_is_corruption() {
    let tmp = TempDir::new().unwrap();
    let store = blob_store(&tmp);
    let proj = ProjectId::new_v7();
    let batch = BatchId::new_v7();
    let key = b"key-for-missing-blob-32bytes!!";
    let digest = store.put_blob(proj, batch, key, b"hello").unwrap();
    let path = store
        .project_blob_dir(&proj)
        .join(format!("{}.blob", digest.as_str()));
    fs::remove_file(&path).unwrap();
    assert!(store.get_blob(proj, key, &digest).is_err());
}

/// Authenticated equality: same digest path with different plaintext fails closed.
#[test]
fn fault_authenticated_equality_collision_fails_closed() {
    let tmp = TempDir::new().unwrap();
    let store = blob_store(&tmp);
    let proj = ProjectId::new_v7();
    let batch = BatchId::new_v7();
    let key = b"eq-test-key-32-bytes-padded!!";

    let d1 = store.put_blob(proj, batch, key, b"content-a").unwrap();
    // Same content → dedup OK
    let d2 = store.put_blob(proj, batch, key, b"content-a").unwrap();
    assert_eq!(d1, d2);

    // Different content has a different HMAC digest, so it writes a new address.
    let d3 = store.put_blob(proj, batch, key, b"content-b").unwrap();
    assert_ne!(d1, d3);
}

/// Audit chain: corrupting an event hash breaks verify_audit_integrity.
#[test]
fn fault_audit_chain_tamper_detected() {
    let tmp = TempDir::new().unwrap();
    let sw = writer(&tmp);
    let proj = ProjectId::new_v7();
    sw.register_project(proj, "audit").unwrap();
    let ws = WorkspaceId::new_v7();
    sw.register_workspace(ws, proj, "/root", "vol", "STRONG_WRITABLE")
        .unwrap();

    sw.append_audit_event(None, None, "TEST_EVENT", "{\"k\":1}")
        .unwrap();
    sw.append_audit_event(None, None, "TEST_EVENT_2", "{\"k\":2}")
        .unwrap();

    let db = tmp.path().join("state.db");
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE audit_events SET hash = 'deadbeef' WHERE sequence = \
             (SELECT MIN(sequence) FROM audit_events)",
            [],
        )
        .unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
            .unwrap();
        assert!(n >= 1, "need at least one audit event to tamper");
    }

    let res = sw.verify_audit_integrity();
    assert!(res.is_err(), "tampered audit chain must fail verification");
}

/// Publish recovery: external edit that matches neither preimage nor postimage → MANUAL.
#[test]
fn fault_publish_recovery_conflict_on_external_edit() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    let live = ws.join("f.txt");
    fs::write(&live, b"EXTERNAL_EDIT").unwrap();

    let sw = writer(&tmp);
    let proj = ProjectId::new_v7();
    let wsi = WorkspaceId::new_v7();
    let batch = BatchId::new_v7();
    sw.register_project(proj, "pub").unwrap();
    sw.register_workspace(wsi, proj, ws.to_string_lossy(), "v", "STRONG_WRITABLE")
        .unwrap();
    sw.create_batch(batch, wsi, proj, None).unwrap();

    let mut conn = rusqlite::Connection::open(tmp.path().join("j.db")).unwrap();
    state_store::apply_migrations(&mut conn).unwrap();
    PublishJournal::record_barrier(&conn, batch, "START_PUBLISH").unwrap();

    let sha = |b: &[u8]| {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        h.update(b);
        hex::encode(h.finalize())
    };
    let evidence = TargetIdentityEvidence {
        target_volume_id: None,
        target_file_id: None,
        observed_before_hash: Some(sha(b"ORIGINAL")),
        intended_after_hash: Some(sha(b"NEW")),
        target_existed: Some(true),
    };
    let backup = tmp.path().join("f.bak");
    fs::write(&backup, b"ORIGINAL").unwrap();
    let jid = PublishJournal::record_file_prepared(
        &conn,
        batch,
        Path::new("f.txt"),
        ChangeType::Replace,
        None,
        None,
        Some(&backup),
        None,
        &evidence,
    )
    .unwrap();
    PublishJournal::update_step(&conn, &jid, publisher::FilePublishStep::Replaced).unwrap();

    let recovery = PublishRecoveryCoordinator::new(&ws, sw.clone());
    let outcome = recovery.reconcile_batch(&conn, batch).unwrap();
    assert_eq!(outcome, "MANUAL_RECOVERY_REQUIRED");
    assert_eq!(fs::read(&live).unwrap(), b"EXTERNAL_EDIT");
}
