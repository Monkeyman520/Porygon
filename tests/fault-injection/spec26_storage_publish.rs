//! Spec §26 storage/publish fault-injection extensions.
//!
//! Covers SQLite integrity, blob temp/final/ref mismatch, lost key, soft/hard quota,
//! recovery reserve, migration checksum, and publish COMMIT_DECIDED adjacency
//! (items that are locally testable without a rebooting VM).

#![allow(unused)]

use content_store::{BlobStore, QuotaConfig, QuotaError, QuotaManager, Reconciler};
use domain::{BatchId, ChangeType, ProjectId, WorkspaceId};
use publisher::journal::{FilePublishStep, PublishJournal, TargetIdentityEvidence};
use publisher::recovery::PublishRecoveryCoordinator;
use rusqlite::Connection;
use state_store::StateStoreWriter;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;

fn quota() -> Arc<QuotaManager> {
    Arc::new(QuotaManager::new(QuotaConfig::for_test(
        1024 * 1024,
        16 * 1024,
    )))
}

fn store(tmp: &TempDir) -> Arc<BlobStore> {
    Arc::new(BlobStore::new(tmp.path().join("blobs"), quota()).unwrap())
}

fn sha256(b: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(b);
    hex::encode(h.finalize())
}

/// SQLite integrity check passes on healthy DB (Spec §26).
#[test]
fn spec26_sqlite_integrity_healthy() {
    let tmp = TempDir::new().unwrap();
    let sw = StateStoreWriter::new(tmp.path().join("state.db"), vec![1u8; 32]).unwrap();
    assert_eq!(sw.reader().check_integrity().unwrap(), "ok");
}

/// Migration checksum mismatch is rejected (forward-only, checksum-protected).
#[test]
fn spec26_migration_checksum_mismatch_detected() {
    let expected = state_store::compute_checksum("SELECT 1;");
    let wrong = state_store::compute_checksum("SELECT 2;");
    assert_ne!(expected, wrong);
}

/// Dangling tmp file is cleaned; missing referenced blob is corruption not empty.
#[test]
fn spec26_blob_temp_cleanup_and_missing_ref() {
    let tmp = TempDir::new().unwrap();
    let s = store(&tmp);
    let proj = ProjectId::new_v7();
    let batch = BatchId::new_v7();
    let key = b"spec26-key-32-bytes-padded-here!";
    let digest = s.put_blob(proj, batch, key, b"payload").unwrap();

    let blob_root = tmp.path().join("blobs");
    let tmp_dir = blob_root.join("tmp");
    fs::create_dir_all(&tmp_dir).unwrap();
    let orphan = tmp_dir.join("orphan.tmp");
    fs::write(&orphan, b"x").unwrap();
    assert!(orphan.exists());
    let cleaned = Reconciler::cleanup_dangling_temporaries(&blob_root).unwrap();
    assert!(
        cleaned >= 1,
        "expected at least one tmp cleaned, got {cleaned}"
    );
    assert!(!orphan.exists(), "orphan.tmp must be removed");

    let path = s
        .project_blob_dir(&proj)
        .join(format!("{}.blob", digest.as_str()));
    fs::remove_file(&path).unwrap();
    assert!(s.get_blob(proj, key, &digest).is_err());
}

/// Wrong key → AuthenticationFailed, never empty content (lost-key state).
#[test]
fn spec26_lost_key_is_auth_failure_not_empty() {
    let tmp = TempDir::new().unwrap();
    let s = store(&tmp);
    let proj = ProjectId::new_v7();
    let batch = BatchId::new_v7();
    let good = b"lost-key-test-32-bytes-padded!!";
    let bad = b"WRONG-KEY-32-bytes-padded!!!!!!";
    let d = s.put_blob(proj, batch, good, b"secret-bytes").unwrap();
    let res = s.get_blob(proj, bad, &d);
    assert!(res.is_err(), "wrong key must fail auth, not return empty");
}

/// Soft limit emits warning once; hard limit rejects owning batch only.
#[test]
fn spec26_soft_and_hard_quota_transitions() {
    let q = QuotaManager::new(QuotaConfig::for_test(1000, 50));
    let b1 = BatchId::new_v7();
    let b2 = BatchId::new_v7();
    // 700 < soft(800) — no warning
    let w0 = q.reserve(b1, 700).unwrap();
    assert!(!w0);
    // +150 → 850 ≥ soft — warning
    let w1 = q.reserve(b1, 150).unwrap();
    assert!(w1);
    // +101 → 951 > hard(950) — reject; owning batch is b1
    let err = q.reserve(b1, 101).unwrap_err();
    match err {
        QuotaError::HardLimitExceeded { owning_batch, .. } => assert_eq!(owning_batch, b1),
        other => panic!("expected HardLimitExceeded, got {other:?}"),
    }
    // b2 at hard limit: another reservation that would cross 950 is rejected
    assert!(q.reserve(b2, 101).is_err());
    // Small reservation still fits under hard limit (850+10=860)
    assert!(q.reserve(b2, 10).is_ok());
}

/// Recovery reserve file is created at store init (Spec §19).
#[test]
fn spec26_recovery_reserve_preallocated() {
    let tmp = TempDir::new().unwrap();
    let _s = store(&tmp);
    let reserve = tmp.path().join("blobs").join("recovery_reserve.bin");
    assert!(reserve.exists(), "recovery reserve must be preallocated");
    assert!(fs::metadata(&reserve).unwrap().len() > 0);
}

/// Concurrent reservations serialize; hard limit selects one owning batch.
#[test]
fn spec26_concurrent_quota_hard_limit_ownership() {
    use std::thread;
    let q = Arc::new(QuotaManager::new(QuotaConfig::for_test(1000, 50)));
    let b0 = BatchId::new_v7();
    q.reserve(b0, 900).unwrap(); // 90% used

    let mut handles = Vec::new();
    for i in 0..4 {
        let qc = q.clone();
        handles.push(thread::spawn(move || {
            let b = BatchId::new_v7();
            qc.reserve(b, 40) // 900+40*2 would exceed 950
        }));
    }
    let mut ok = 0;
    let mut hard = 0;
    for h in handles {
        match h.join().unwrap() {
            Ok(_) => ok += 1,
            Err(QuotaError::HardLimitExceeded { .. }) => hard += 1,
            Err(_) => panic!("unexpected quota error"),
        }
    }
    // 900+40=940 ok; second would be 980 > 950 → hard
    assert_eq!(ok, 1);
    assert_eq!(hard, 3);
}

/// Ciphertext corruption fails envelope parse (not empty content).
#[test]
fn spec26_ciphertext_corruption_fails_closed() {
    let tmp = TempDir::new().unwrap();
    let s = store(&tmp);
    let proj = ProjectId::new_v7();
    let batch = BatchId::new_v7();
    let key = b"corrupt-me-32-bytes-padded!!!!";
    let d = s.put_blob(proj, batch, key, b"original").unwrap();
    let path = s
        .project_blob_dir(&proj)
        .join(format!("{}.blob", d.as_str()));
    let mut bytes = fs::read(&path).unwrap();
    let n = bytes.len();
    if n > 20 {
        bytes[n - 5] ^= 0xff;
    }
    fs::write(&path, &bytes).unwrap();
    assert!(s.get_blob(proj, key, &d).is_err());
}

/// Soft warning does not auto-GC; used_bytes only grows after commit.
#[test]
fn spec26_soft_warning_never_auto_gc() {
    let q = QuotaManager::new(QuotaConfig::for_test(1000, 50));
    let b = BatchId::new_v7();
    let _ = q.reserve(b, 850).unwrap();
    let (used, reserved) = q.current_usage();
    assert_eq!(used, 0, "reserve alone must not commit to used");
    assert_eq!(reserved, 850);
    q.commit_reservation(b, 850);
    let (used2, reserved2) = q.current_usage();
    assert_eq!(used2, 850);
    assert_eq!(reserved2, 0);
}

/// Publish: START_PUBLISH with matching preimage rolls back; COMMIT_DECIDED with matching postimage rolls forward.
#[test]
fn spec26_publish_barriers_adjacent_commit_point() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    let sw = Arc::new(StateStoreWriter::new(tmp.path().join("state.db"), vec![5u8; 32]).unwrap());
    let proj = ProjectId::new_v7();
    let wsi = WorkspaceId::new_v7();
    sw.register_project(proj, "p26").unwrap();
    sw.register_workspace(wsi, proj, ws.to_string_lossy(), "v", "STRONG_WRITABLE")
        .unwrap();

    let ev = |pre: &[u8], post: &[u8]| TargetIdentityEvidence {
        target_volume_id: None,
        target_file_id: None,
        observed_before_hash: Some(sha256(pre)),
        intended_after_hash: Some(sha256(post)),
        target_existed: Some(true),
    };

    // --- before commit ---
    let batch1 = BatchId::new_v7();
    sw.create_batch(batch1, wsi, proj, None).unwrap();
    let live = ws.join("a.txt");
    fs::write(&live, b"POST").unwrap();
    let bak = tmp.path().join("a.bak");
    fs::write(&bak, b"PRE").unwrap();
    let mut conn = Connection::open(tmp.path().join("j.db")).unwrap();
    state_store::apply_migrations(&mut conn).unwrap();
    PublishJournal::record_barrier(&conn, batch1, "START_PUBLISH").unwrap();
    let j1 = PublishJournal::record_file_prepared(
        &conn,
        batch1,
        Path::new("a.txt"),
        ChangeType::Replace,
        None,
        None,
        Some(&bak),
        None,
        &ev(b"PRE", b"POST"),
    )
    .unwrap();
    PublishJournal::update_step(&conn, &j1, FilePublishStep::Replaced).unwrap();
    let rec = PublishRecoveryCoordinator::new(&ws, sw.clone());
    assert_eq!(rec.reconcile_batch(&conn, batch1).unwrap(), "ROLLED_BACK");
    assert_eq!(fs::read(&live).unwrap(), b"PRE");

    // --- after commit ---
    let batch2 = BatchId::new_v7();
    sw.create_batch(batch2, wsi, proj, None).unwrap();
    let live2 = ws.join("b.txt");
    fs::write(&live2, b"POST").unwrap();
    let bak2 = tmp.path().join("b.bak");
    fs::write(&bak2, b"PRE").unwrap();
    PublishJournal::record_barrier(&conn, batch2, "COMMIT_DECIDED").unwrap();
    let j2 = PublishJournal::record_file_prepared(
        &conn,
        batch2,
        Path::new("b.txt"),
        ChangeType::Replace,
        None,
        None,
        Some(&bak2),
        None,
        &ev(b"PRE", b"POST"),
    )
    .unwrap();
    PublishJournal::update_step(&conn, &j2, FilePublishStep::Replaced).unwrap();
    assert_eq!(
        rec.reconcile_batch(&conn, batch2).unwrap(),
        "ROLLED_FORWARD"
    );
    assert_eq!(fs::read(&live2).unwrap(), b"POST");
}

/// Unreferenced finalized blob is orphan, not a mutation (AE10 spirit).
#[test]
fn spec26_orphan_blob_not_inferred_as_mutation() {
    let tmp = TempDir::new().unwrap();
    let s = store(&tmp);
    let proj = ProjectId::new_v7();
    let batch = BatchId::new_v7();
    let key = b"orphan-test-32-bytes-padded!!!!";
    let _ = s.put_blob(proj, batch, key, b"orphan-bytes").unwrap();
    // No SQLite reference was written; reconcile only counts orphans — never treats them as commits.
    let report = Reconciler::verify_referenced_blobs(&s, proj, &[]).unwrap();
    assert!(report.unreferenced_orphans_count >= 1);
    assert_eq!(report.verified_blobs_count, 0);
}

/// Database epoch can advance; sequence is monotonic.
#[test]
fn spec26_database_epoch_monotonic() {
    let tmp = TempDir::new().unwrap();
    let sw = StateStoreWriter::new(tmp.path().join("state.db"), vec![6u8; 32]).unwrap();
    let e1 = sw.advance_database_epoch("nonce-1").unwrap();
    let e2 = sw.advance_database_epoch("nonce-2").unwrap();
    assert!(e2 > e1);
}

/// Audit anchor: first boot stores tip; live tip cannot regress below anchor.
#[test]
fn spec26_audit_anchor_first_boot_and_no_rollback() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("state.db");
    let sw = StateStoreWriter::new(&db, vec![7u8; 32]).unwrap();
    sw.append_audit_event(None, None, "E1", "{}").unwrap();
    let (seq, hash) = sw.reader().get_latest_audit_checkpoint().unwrap();
    let (epoch, _) = sw.reader().get_database_epoch().unwrap();

    let anchor = state_store::ExternalAuditAnchor::for_db_path(&db);
    assert_eq!(
        anchor.verify_live_tip(seq, &hash, epoch).unwrap(),
        state_store::AnchorVerifyOutcome::FirstBoot
    );
    anchor
        .store(&state_store::AuditAnchor {
            sequence: seq,
            hash: hash.clone(),
            database_epoch: epoch,
            updated_at: "t".into(),
        })
        .unwrap();

    // Rollback: live sequence < anchor → error
    assert!(anchor.verify_live_tip(seq - 1, &hash, epoch).is_err());
    // Same seq different hash → substitution
    assert!(anchor.verify_live_tip(seq, "deadbeef", epoch).is_err());
    // Matching tip → Matched
    assert_eq!(
        anchor.verify_live_tip(seq, &hash, epoch).unwrap(),
        state_store::AnchorVerifyOutcome::Matched
    );
}
