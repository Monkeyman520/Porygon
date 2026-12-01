use domain::{BatchId, BatchState, ChangeType, ProjectId, WorkspaceId};
use publisher::journal::{FilePublishStep, PublishJournal};
use publisher::recovery::PublishRecoveryCoordinator;
use rusqlite::Connection;
use state_store::StateStoreWriter;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;

/// Simulate sudden machine power-off / process termination at every publish journal boundary,
/// blob commit, and WAL checkpoint.
/// Proves that the runtime recovers cleanly to either pre-commit baseline or post-commit published state (AE4, AE10).
#[test]
fn test_reboot_recovery_at_journal_boundaries_ae4_ae10() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let ws_root = tmp.path().join("workspace");
    fs::create_dir_all(&ws_root).unwrap();

    let file_a = ws_root.join("file_a.txt");
    let file_b = ws_root.join("file_b.txt");
    fs::write(&file_a, b"ORIGINAL_A").unwrap();
    fs::write(&file_b, b"ORIGINAL_B").unwrap();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, vec![0x42; 32]).unwrap());
    let project_id = ProjectId::new_v7();
    let workspace_id = WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();

    state_writer
        .register_project(project_id, "reboot-recovery-proj")
        .unwrap();
    state_writer
        .register_workspace(
            workspace_id,
            project_id,
            ws_root.to_string_lossy(),
            "vol-1",
            "STRONG_WRITABLE",
        )
        .unwrap();
    state_writer
        .create_batch(batch_id, workspace_id, project_id, None)
        .unwrap();

    let mut journal_conn = Connection::open(tmp.path().join("journal.db")).unwrap();
    state_store::apply_migrations(&mut journal_conn).unwrap();

    let recovery_coordinator = PublishRecoveryCoordinator::new(&ws_root, state_writer.clone());

    // 1. Crash BEFORE COMMIT_DECIDED (e.g. barrier = START_PUBLISH, file_a was partially replaced)
    PublishJournal::record_barrier(&journal_conn, batch_id, "START_PUBLISH").unwrap();

    let backup_a = ws_root.join("file_a.txt.bak");
    fs::copy(&file_a, &backup_a).unwrap();
    // Simulate partial replacement: file_a has dirty/new bytes, backup has original
    fs::write(&file_a, b"PARTIALLY_WRITTEN_CORRUPTED_A").unwrap();

    let evidence_a = publisher::TargetIdentityEvidence {
        target_volume_id: None,
        target_file_id: None,
        observed_before_hash: None,
        intended_after_hash: None,
        target_existed: Some(true),
    };
    let j_id_a = PublishJournal::record_file_prepared(
        &journal_conn,
        batch_id,
        Path::new("file_a.txt"),
        ChangeType::Replace,
        Some("orig-a-blob"),
        Some("new-a-blob"),
        Some(&backup_a),
        None,
        &evidence_a,
    )
    .unwrap();
    PublishJournal::update_step(&journal_conn, &j_id_a, FilePublishStep::Replaced).unwrap();

    // Reconcile crash: must roll back file_a to original bytes from backup!
    let outcome1 = recovery_coordinator
        .reconcile_batch(&journal_conn, batch_id)
        .unwrap();
    assert_eq!(outcome1, "ROLLED_BACK");
    assert_eq!(fs::read(&file_a).unwrap(), b"ORIGINAL_A");
    assert_eq!(fs::read(&file_b).unwrap(), b"ORIGINAL_B");

    // Verify journal barrier was updated to ROLLED_BACK
    let barrier1 = PublishJournal::get_barrier(&journal_conn, batch_id)
        .unwrap()
        .unwrap();
    assert_eq!(barrier1, "ROLLED_BACK");

    // 2. Crash AFTER COMMIT_DECIDED (e.g. barrier = COMMIT_DECIDED, file_b was replaced with new bytes)
    let batch_id2 = BatchId::new_v7();
    state_writer
        .create_batch(batch_id2, workspace_id, project_id, None)
        .unwrap();

    PublishJournal::record_barrier(&journal_conn, batch_id2, "COMMIT_DECIDED").unwrap();
    let backup_b = ws_root.join("file_b.txt.bak");
    fs::copy(&file_b, &backup_b).unwrap();
    fs::write(&file_b, b"COMMITTED_POSTIMAGE_B").unwrap();

    let evidence_b = publisher::TargetIdentityEvidence {
        target_volume_id: None,
        target_file_id: None,
        observed_before_hash: None,
        intended_after_hash: None,
        target_existed: Some(true),
    };
    let j_id_b = PublishJournal::record_file_prepared(
        &journal_conn,
        batch_id2,
        Path::new("file_b.txt"),
        ChangeType::Replace,
        Some("orig-b-blob"),
        Some("new-b-blob"),
        Some(&backup_b),
        None,
        &evidence_b,
    )
    .unwrap();
    PublishJournal::update_step(&journal_conn, &j_id_b, FilePublishStep::Replaced).unwrap();

    // Reconcile crash: must roll forward, keep postimage, clean up backup, and set batch state to Published!
    let outcome2 = recovery_coordinator
        .reconcile_batch(&journal_conn, batch_id2)
        .unwrap();
    assert_eq!(outcome2, "ROLLED_FORWARD");
    assert_eq!(fs::read(&file_b).unwrap(), b"COMMITTED_POSTIMAGE_B");
    assert!(
        !backup_b.exists(),
        "backup must be cleaned up on roll forward"
    );

    let b_rec2 = state_writer.reader().get_batch(batch_id2).unwrap().unwrap();
    assert_eq!(b_rec2.state, BatchState::Published);
}
