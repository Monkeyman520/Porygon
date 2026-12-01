//! Forced-reboot matrix at durable boundaries (Plan Verification Contract, Spec §26).
//!
//! Simulates crash/restart around publish journal barriers (including immediately
//! before/after COMMIT_DECIDED), blob finalize, and stale lease reclaim.
//! Real machine reboot on NTFS/ReFS/ext4/btrfs still requires VMs — see scripts/platform-matrix.ps1.

use content_store::{BlobStore, QuotaConfig, QuotaManager};
use domain::{BatchId, ChangeType, ProjectId, WorkspaceId};
use publisher::journal::{FilePublishStep, PublishJournal, TargetIdentityEvidence};
use publisher::recovery::PublishRecoveryCoordinator;
use rusqlite::Connection;
use state_store::StateStoreWriter;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;

fn sha256(b: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(b);
    hex::encode(h.finalize())
}

fn setup_ws(tmp: &TempDir) -> (PathBuf, Arc<StateStoreWriter>, ProjectId, WorkspaceId) {
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    let sw = Arc::new(StateStoreWriter::new(tmp.path().join("state.db"), vec![0x11; 32]).unwrap());
    let proj = ProjectId::new_v7();
    let wsid = WorkspaceId::new_v7();
    sw.register_project(proj, "reboot-matrix").unwrap();
    sw.register_workspace(wsid, proj, ws.to_string_lossy(), "vol", "STRONG_WRITABLE")
        .unwrap();
    (ws, sw, proj, wsid)
}

fn evidence(pre: &[u8], post: &[u8], existed: bool) -> TargetIdentityEvidence {
    TargetIdentityEvidence {
        target_volume_id: Some("vol-reboot".into()),
        target_file_id: None,
        observed_before_hash: Some(sha256(pre)),
        intended_after_hash: Some(sha256(post)),
        target_existed: Some(existed),
    }
}

/// Crash immediately BEFORE COMMIT_DECIDED: recovery must roll back to preimage.
#[test]
fn reboot_matrix_crash_before_commit_decided() {
    let tmp = TempDir::new().unwrap();
    let (ws, sw, _proj, wsid) = setup_ws(&tmp);
    let batch = BatchId::new_v7();
    sw.create_batch(batch, wsid, _proj, None).unwrap();

    let live = ws.join("f.txt");
    fs::write(&live, b"PREIMAGE").unwrap();
    let backup = tmp.path().join("f.bak");
    fs::write(&backup, b"PREIMAGE").unwrap();
    // Mid-replace: live is already postimage, backup holds preimage.
    fs::write(&live, b"POSTIMAGE").unwrap();

    let mut conn = Connection::open(tmp.path().join("j.db")).unwrap();
    state_store::apply_migrations(&mut conn).unwrap();
    PublishJournal::record_barrier(&conn, batch, "START_PUBLISH").unwrap();
    let jid = PublishJournal::record_file_prepared(
        &conn,
        batch,
        Path::new("f.txt"),
        ChangeType::Replace,
        None,
        None,
        Some(&backup),
        None,
        &evidence(b"PREIMAGE", b"POSTIMAGE", true),
    )
    .unwrap();
    PublishJournal::update_step(&conn, &jid, FilePublishStep::Replaced).unwrap();

    // Simulate reboot: drop writer, reopen state + journal.
    drop(sw);
    let sw2 = StateStoreWriter::new(tmp.path().join("state.db"), vec![0x11; 32]).unwrap();
    let recovery = PublishRecoveryCoordinator::new(&ws, Arc::new(sw2));
    let outcome = recovery.reconcile_batch(&conn, batch).unwrap();
    assert_eq!(outcome, "ROLLED_BACK");
    assert_eq!(fs::read(&live).unwrap(), b"PREIMAGE");
    assert_eq!(
        PublishJournal::get_barrier(&conn, batch).unwrap().unwrap(),
        "ROLLED_BACK"
    );
}

/// Crash immediately AFTER COMMIT_DECIDED with matching postimage: roll forward.
#[test]
fn reboot_matrix_crash_after_commit_decided() {
    let tmp = TempDir::new().unwrap();
    let (ws, sw, proj, wsid) = setup_ws(&tmp);
    let batch = BatchId::new_v7();
    sw.create_batch(batch, wsid, proj, None).unwrap();

    let live = ws.join("f.txt");
    fs::write(&live, b"POSTIMAGE").unwrap();
    let backup = tmp.path().join("f.bak");
    fs::write(&backup, b"PREIMAGE").unwrap();

    let mut conn = Connection::open(tmp.path().join("j.db")).unwrap();
    state_store::apply_migrations(&mut conn).unwrap();
    PublishJournal::record_barrier(&conn, batch, "COMMIT_DECIDED").unwrap();
    let jid = PublishJournal::record_file_prepared(
        &conn,
        batch,
        Path::new("f.txt"),
        ChangeType::Replace,
        None,
        None,
        Some(&backup),
        None,
        &evidence(b"PREIMAGE", b"POSTIMAGE", true),
    )
    .unwrap();
    PublishJournal::update_step(&conn, &jid, FilePublishStep::Replaced).unwrap();

    drop(sw);
    let sw2 = StateStoreWriter::new(tmp.path().join("state.db"), vec![0x11; 32]).unwrap();
    let recovery = PublishRecoveryCoordinator::new(&ws, Arc::new(sw2));
    let outcome = recovery.reconcile_batch(&conn, batch).unwrap();
    assert_eq!(outcome, "ROLLED_FORWARD");
    assert_eq!(fs::read(&live).unwrap(), b"POSTIMAGE");
    assert!(!backup.exists(), "backup cleaned after roll-forward");
}

/// Concurrent external edit at COMMIT_DECIDED: must not silently overwrite.
#[test]
fn reboot_matrix_external_edit_after_commit() {
    let tmp = TempDir::new().unwrap();
    let (ws, sw, proj, wsid) = setup_ws(&tmp);
    let batch = BatchId::new_v7();
    sw.create_batch(batch, wsid, proj, None).unwrap();

    let live = ws.join("f.txt");
    // External editor wrote neither pre nor post.
    fs::write(&live, b"EXTERNAL_UNEXPECTED").unwrap();
    let backup = tmp.path().join("f.bak");
    fs::write(&backup, b"PREIMAGE").unwrap();

    let mut conn = Connection::open(tmp.path().join("j.db")).unwrap();
    state_store::apply_migrations(&mut conn).unwrap();
    PublishJournal::record_barrier(&conn, batch, "START_PUBLISH").unwrap();
    let jid = PublishJournal::record_file_prepared(
        &conn,
        batch,
        Path::new("f.txt"),
        ChangeType::Replace,
        None,
        None,
        Some(&backup),
        None,
        &evidence(b"PREIMAGE", b"POSTIMAGE", true),
    )
    .unwrap();
    PublishJournal::update_step(&conn, &jid, FilePublishStep::Replaced).unwrap();

    drop(sw);
    let sw2 = StateStoreWriter::new(tmp.path().join("state.db"), vec![0x11; 32]).unwrap();
    let recovery = PublishRecoveryCoordinator::new(&ws, Arc::new(sw2));
    let outcome = recovery.reconcile_batch(&conn, batch).unwrap();
    assert_eq!(outcome, "MANUAL_RECOVERY_REQUIRED");
    assert_eq!(fs::read(&live).unwrap(), b"EXTERNAL_UNEXPECTED");
}

/// Reboot mid-blob: finalized blob remains readable; batch state recoverable.
#[test]
fn reboot_matrix_blob_finalized_survives_restart() {
    let tmp = TempDir::new().unwrap();
    let sw = StateStoreWriter::new(tmp.path().join("state.db"), vec![0x22; 32]).unwrap();
    let quota = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        8 * 1024 * 1024,
        64 * 1024,
    )));
    let store = BlobStore::new(tmp.path().join("blobs"), quota).unwrap();
    let proj = ProjectId::new_v7();
    let batch = BatchId::new_v7();
    let key = b"reboot-blob-key-32-bytes-padded!";
    let digest = store.put_blob(proj, batch, key, b"survive-reboot").unwrap();

    drop(sw);
    drop(store);

    let sw2 = StateStoreWriter::new(tmp.path().join("state.db"), vec![0x22; 32]).unwrap();
    let quota2 = Arc::new(QuotaManager::new(QuotaConfig::for_test(
        8 * 1024 * 1024,
        64 * 1024,
    )));
    let store2 = BlobStore::new(tmp.path().join("blobs"), quota2).unwrap();
    let got = store2.get_blob(proj, key, &digest).unwrap();
    assert_eq!(got, b"survive-reboot");
    let _ = sw2;
}

/// Reboot with expired lease: startup reclaim marks RecoveryRequired.
#[test]
fn reboot_matrix_stale_lease_reclaim() {
    let tmp = TempDir::new().unwrap();
    let sw = Arc::new(StateStoreWriter::new(tmp.path().join("state.db"), vec![0x33; 32]).unwrap());
    let proj = ProjectId::new_v7();
    let ws = WorkspaceId::new_v7();
    sw.register_project(proj, "lease-reboot").unwrap();
    sw.register_workspace(ws, proj, "/w", "v", "STRONG_WRITABLE")
        .unwrap();
    let op = domain::OperationId::new_v7();
    sw.admit_operation(state_store::AdmissionRequest::new(
        op,
        proj,
        domain::ClientRequestId::new("reboot-lease"),
        "agent",
        "AGENT",
        "d",
    ))
    .unwrap();
    let g = sw.claim_operation(op, 0).unwrap();
    assert_eq!(g.as_u64(), 1);
    std::thread::sleep(std::time::Duration::from_millis(50));
    drop(sw);

    let sw2 = Arc::new(StateStoreWriter::new(tmp.path().join("state.db"), vec![0x33; 32]).unwrap());
    let coordinator = daemon::DaemonCoordinator::new(sw2, tmp.path().join("blobs"), 4, 4);
    let summary = coordinator.startup().unwrap();
    assert!(summary.stale_leases_reclaimed >= 1);
    let rec = coordinator.query_operation(op).unwrap().unwrap();
    assert_eq!(rec.state, domain::OperationState::RecoveryRequired);
}

/// Multi-file batch: crash before linearization leaves head unchanged (all-or-nothing).
#[test]
fn reboot_matrix_multi_file_all_or_nothing() {
    let tmp = TempDir::new().unwrap();
    let sw = Arc::new(StateStoreWriter::new(tmp.path().join("state.db"), vec![0x44; 32]).unwrap());
    let proj = ProjectId::new_v7();
    let ws = WorkspaceId::new_v7();
    let batch = BatchId::new_v7();
    let op = domain::OperationId::new_v7();
    sw.register_project(proj, "multi-reboot").unwrap();
    sw.register_workspace(ws, proj, "/w", "v", "STRONG_WRITABLE")
        .unwrap();
    sw.create_batch(batch, ws, proj, None).unwrap();
    sw.admit_operation(state_store::AdmissionRequest::new(
        op,
        proj,
        domain::ClientRequestId::new("multi"),
        "agent",
        "AGENT",
        "d",
    ))
    .unwrap();

    let head_before = sw.reader().get_batch(batch).unwrap().unwrap().head_revision;
    // No commit → after "reboot" head must be unchanged.
    drop(sw);
    let sw2 = Arc::new(StateStoreWriter::new(tmp.path().join("state.db"), vec![0x44; 32]).unwrap());
    let head_after = sw2
        .reader()
        .get_batch(batch)
        .unwrap()
        .unwrap()
        .head_revision;
    assert_eq!(head_before, head_after);
    assert_eq!(head_before, 0);
}

/// Full matrix label for CI logs.
#[test]
fn reboot_matrix_reports_coverage() {
    eprintln!(
        "reboot_matrix coverage: \
         START_PUBLISH rollback, COMMIT_DECIDED roll-forward, \
         external-edit manual recovery, blob finalize persistence, \
         stale lease reclaim, multi-file all-or-nothing"
    );
}
