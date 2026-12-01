use content_store::{BlobStore, QuotaConfig, QuotaManager};
use daemon::{DaemonCoordinator, EndpointRole, PeerIdentity, build_review_artifact_and_baseline};
use domain::{BatchId, BatchState, ClientRequestId, KeyProvider, OperationId, OperationState};
use git_engine::ConstrainedGitRunner;
use scheduler::WorkerConfig;
use state_store::{AdmissionRequest, ApprovalRecord, StateStoreWriter};
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn wait_for_op(coord: &DaemonCoordinator, op_id: OperationId) -> state_store::OperationRecord {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rec = coord.query_operation(op_id).unwrap().unwrap();
        if matches!(
            rec.state,
            OperationState::Succeeded | OperationState::Failed | OperationState::RecoveryRequired
        ) {
            return rec;
        }
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for op {op_id}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn test_t0025_lazy_git_baseline_worker_loop_and_publish() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).unwrap();

    // Initialize real Git repo with a clean committed file
    let git = ConstrainedGitRunner::default();
    git.run_git(&repo_dir, &["init"]).unwrap();
    git.run_git(&repo_dir, &["config", "user.email", "test@porygon.local"])
        .unwrap();
    git.run_git(&repo_dir, &["config", "user.name", "Porygon Test"])
        .unwrap();
    fs::write(repo_dir.join("hello.txt"), "hello committed world\n").unwrap();
    git.run_git(&repo_dir, &["add", "hello.txt"]).unwrap();
    git.run_git(&repo_dir, &["commit", "-m", "initial commit"])
        .unwrap();

    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    let scratch_dir = tmp.path().join("scratch");
    let state_writer = Arc::new(StateStoreWriter::new(&db_path, vec![0x33; 32]).unwrap());
    let mut qc = QuotaConfig::default();
    qc.total_quota_bytes = 20 * 1024 * 1024;
    qc.min_recovery_reserve_bytes = 1024 * 1024;
    let blob_store = Arc::new(BlobStore::new(&blob_dir, Arc::new(QuotaManager::new(qc))).unwrap());
    let key_provider: Arc<dyn KeyProvider> =
        Arc::new(platform_fs::SeedKeyProvider::new([0x55; 32]));

    // Small agent_limit = 2 to also verify ActivePermit release across > 2 sequential ops!
    let coordinator = Arc::new(
        DaemonCoordinator::new(state_writer.clone(), &blob_dir, 2, 4).with_execution_services(
            blob_store.clone(),
            key_provider.clone(),
            &scratch_dir,
        ),
    );
    let worker = coordinator
        .spawn_worker_loop(WorkerConfig {
            poll_interval: Duration::from_millis(10),
            lease_seconds: 60,
            worker_concurrency: 1,
        })
        .unwrap();

    let (proj_id, ws) = coordinator.register_project("p0-repo", &repo_dir).unwrap();
    let peer = PeerIdentity {
        pid: 1234,
        user_identifier: "test-user".to_string(),
        is_same_user_logon: true,
        fingerprint: "test-fp".to_string(),
        identity_verified: true,
    };
    let agent_ep = "/tmp/test-agent.sock";
    let ctrl_ep = "/tmp/test-control.sock";
    let agent_token = coordinator
        .issue_session(EndpointRole::Agent, "agent-1", &peer, agent_ep, 3600)
        .unwrap();
    let ctrl_token = coordinator
        .issue_session(EndpointRole::Control, "operator-1", &peer, ctrl_ep, 3600)
        .unwrap();

    // 1. batch_create
    let (op_create, state) = coordinator
        .handle_admit_operation(
            EndpointRole::Agent,
            &agent_token,
            &peer,
            agent_ep,
            "batch_create",
            AdmissionRequest::new(
                OperationId::new_v7(),
                proj_id,
                ClientRequestId::new("r-create"),
                "agent-1",
                "AGENT",
                "d-create",
            )
            .with_method("batch_create")
            .with_payload_json("{}")
            .with_initial_state(OperationState::Queued),
        )
        .unwrap();
    assert_eq!(state, OperationState::Queued);
    let rec_create = wait_for_op(&coordinator, op_create);
    assert_eq!(
        rec_create.state,
        OperationState::Succeeded,
        "{:?}",
        rec_create.error_json
    );
    let create_val: serde_json::Value =
        serde_json::from_str(rec_create.result_json.as_deref().unwrap()).unwrap();
    let batch_id = BatchId::from_uuid(
        uuid::Uuid::parse_str(create_val["batch_id"].as_str().unwrap()).unwrap(),
    );

    // 2. read_file on CLEAN committed file via Lazy Git Baseline Fallback
    let (op_read, _) = coordinator
        .handle_admit_operation(
            EndpointRole::Agent,
            &agent_token,
            &peer,
            agent_ep,
            "read_file",
            AdmissionRequest::new(
                OperationId::new_v7(),
                proj_id,
                ClientRequestId::new("r-read"),
                "agent-1",
                "AGENT",
                "d-read",
            )
            .with_batch(batch_id)
            .with_method("read_file")
            .with_payload_json("{\"path\":\"hello.txt\"}")
            .with_initial_state(OperationState::Queued),
        )
        .unwrap();
    let rec_read = wait_for_op(&coordinator, op_read);
    assert_eq!(
        rec_read.state,
        OperationState::Succeeded,
        "{:?}",
        rec_read.error_json
    );
    let read_val: serde_json::Value =
        serde_json::from_str(rec_read.result_json.as_deref().unwrap()).unwrap();
    assert_eq!(read_val["content"], "hello committed world\n");
    let before_token = read_val["version_token"].as_str().unwrap().to_string();
    assert!(before_token.starts_with("git:"));

    // 3. write_file replacing clean committed file (3rd agent op > agent_limit=2 -> proves permit release!)
    let (op_write, _) = coordinator
        .handle_admit_operation(
            EndpointRole::Agent,
            &agent_token,
            &peer,
            agent_ep,
            "write_file",
            AdmissionRequest::new(
                OperationId::new_v7(),
                proj_id,
                ClientRequestId::new("r-write"),
                "agent-1",
                "AGENT",
                "d-write",
            )
            .with_batch(batch_id)
            .with_method("write_file")
            .with_payload_json(
                serde_json::json!({
                    "path": "hello.txt",
                    "expected_before_token": before_token,
                    "content": "updated by worker\n"
                })
                .to_string(),
            )
            .with_initial_state(OperationState::Queued),
        )
        .unwrap();
    let rec_write = wait_for_op(&coordinator, op_write);
    assert_eq!(
        rec_write.state,
        OperationState::Succeeded,
        "{:?}",
        rec_write.error_json
    );
    // Real disk file must remain untouched before publish!
    assert_eq!(
        fs::read_to_string(repo_dir.join("hello.txt")).unwrap(),
        "hello committed world\n"
    );

    // 4. write_file creating a brand-new nested file
    let (op_new, _) = coordinator
        .handle_admit_operation(
            EndpointRole::Agent,
            &agent_token,
            &peer,
            agent_ep,
            "write_file",
            AdmissionRequest::new(
                OperationId::new_v7(),
                proj_id,
                ClientRequestId::new("r-new"),
                "agent-1",
                "AGENT",
                "d-new",
            )
            .with_batch(batch_id)
            .with_method("write_file")
            .with_payload_json(
                serde_json::json!({
                    "path": "nested/sub/created.txt",
                    "expected_before_token": "nonexistent",
                    "content": "nested file content\n"
                })
                .to_string(),
            )
            .with_initial_state(OperationState::Queued),
        )
        .unwrap();
    let rec_new = wait_for_op(&coordinator, op_new);
    assert_eq!(
        rec_new.state,
        OperationState::Succeeded,
        "{:?}",
        rec_new.error_json
    );

    // 5. git_inspect writes output_streams
    let (op_git, _) = coordinator
        .handle_admit_operation(
            EndpointRole::Agent,
            &agent_token,
            &peer,
            agent_ep,
            "git_inspect",
            AdmissionRequest::new(
                OperationId::new_v7(),
                proj_id,
                ClientRequestId::new("r-git"),
                "agent-1",
                "AGENT",
                "d-git",
            )
            .with_batch(batch_id)
            .with_method("git_inspect")
            .with_payload_json("{\"action\":\"status\"}")
            .with_initial_state(OperationState::Queued),
        )
        .unwrap();
    let rec_git = wait_for_op(&coordinator, op_git);
    assert_eq!(
        rec_git.state,
        OperationState::Succeeded,
        "{:?}",
        rec_git.error_json
    );
    let streams = state_writer
        .reader()
        .get_output_streams_for_operation(op_git)
        .unwrap();
    assert!(
        !streams.is_empty(),
        "git_inspect must persist output_streams"
    );

    // 6. batch_seal
    let (op_seal, _) = coordinator
        .handle_admit_operation(
            EndpointRole::Agent,
            &agent_token,
            &peer,
            agent_ep,
            "batch_seal",
            AdmissionRequest::new(
                OperationId::new_v7(),
                proj_id,
                ClientRequestId::new("r-seal"),
                "agent-1",
                "AGENT",
                "d-seal",
            )
            .with_batch(batch_id)
            .with_method("batch_seal")
            .with_payload_json("{}")
            .with_initial_state(OperationState::Queued),
        )
        .unwrap();
    let rec_seal = wait_for_op(&coordinator, op_seal);
    assert_eq!(
        rec_seal.state,
        OperationState::Succeeded,
        "{:?}",
        rec_seal.error_json
    );
    assert_eq!(
        coordinator.query_batch(batch_id).unwrap().unwrap().state,
        BatchState::Sealed
    );

    // 7. Record durable approval and run publish_batch through the worker
    let key = key_provider.get_project_key(&proj_id).unwrap();
    let (artifact, _) =
        build_review_artifact_and_baseline(&state_writer.reader(), &blob_store, &key, batch_id)
            .unwrap();
    let digest = artifact.compute_artifact_digest();
    let now = time::OffsetDateTime::now_utc();
    let exp = now + time::Duration::seconds(3600);
    state_writer
        .record_approval(ApprovalRecord {
            approval_id: format!("appr-{}", uuid::Uuid::now_v7()),
            project_id: proj_id,
            workspace_id: ws.workspace_id,
            batch_id,
            manifest_digest: digest.clone(),
            review_artifact_digest: digest,
            approved_by: "operator-1".into(),
            user_presence_method: "cli_interactive".into(),
            acknowledged_truncation: false,
            expires_at: exp
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
            revoked_at: None,
            created_at: now
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
        })
        .unwrap();

    // Update verify_method_permission for publish_batch or enqueue directly for worker test:
    let op_pub = OperationId::new_v7();
    state_writer
        .admit_operation(
            AdmissionRequest::new(
                op_pub,
                proj_id,
                ClientRequestId::new("r-pub"),
                "operator-1",
                "CONTROL",
                "d-pub",
            )
            .with_batch(batch_id)
            .with_method("publish_batch")
            .with_payload_json("{}")
            .with_initial_state(OperationState::Queued),
        )
        .unwrap();
    let rec_pub = wait_for_op(&coordinator, op_pub);
    assert_eq!(
        rec_pub.state,
        OperationState::Succeeded,
        "{:?}",
        rec_pub.error_json
    );
    assert_eq!(
        coordinator.query_batch(batch_id).unwrap().unwrap().state,
        BatchState::Published
    );
    assert_eq!(
        fs::read_to_string(repo_dir.join("hello.txt")).unwrap(),
        "updated by worker\n"
    );
    assert_eq!(
        fs::read_to_string(repo_dir.join("nested/sub/created.txt")).unwrap(),
        "nested file content\n"
    );

    let _ = ctrl_token;
    worker.stop_and_join();
}

#[test]
fn test_t0025_stale_claim_generation_rejected_on_changeblob_commit() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    let state_writer = Arc::new(StateStoreWriter::new(&db_path, vec![0x33; 32]).unwrap());
    let mut qc = QuotaConfig::default();
    qc.total_quota_bytes = 20 * 1024 * 1024;
    qc.min_recovery_reserve_bytes = 1024 * 1024;
    let blob_store = Arc::new(BlobStore::new(&blob_dir, Arc::new(QuotaManager::new(qc))).unwrap());

    let proj_id = domain::ProjectId::new_v7();
    let ws_id = domain::WorkspaceId::new_v7();
    let batch_id = BatchId::new_v7();
    state_writer
        .register_project(proj_id, "fence-proj")
        .unwrap();
    state_writer
        .register_workspace(
            ws_id,
            proj_id,
            tmp.path().to_string_lossy().to_string(),
            "v1",
            "STRONG_WRITABLE",
        )
        .unwrap();
    state_writer
        .create_batch(batch_id, ws_id, proj_id, None)
        .unwrap();

    let op_id = OperationId::new_v7();
    state_writer
        .admit_operation(
            AdmissionRequest::new(
                op_id,
                proj_id,
                ClientRequestId::new("fence-1"),
                "a",
                "AGENT",
                "d",
            )
            .with_batch(batch_id)
            .with_initial_state(OperationState::Queued),
        )
        .unwrap();
    let gen1 = state_writer.claim_operation(op_id, 60).unwrap();
    let _gen2 = state_writer.claim_operation(op_id, 60).unwrap(); // supersedes gen1!

    let mut vfs =
        workspace_engine::BatchVfs::load_from_reader(&state_writer.reader(), batch_id).unwrap();
    let committer =
        workspace_engine::BatchHeadCommitter::new(blob_store, state_writer.clone(), vec![0x44; 32]);
    let item = workspace_engine::WriteFileItem::new(
        "stale.txt",
        workspace_engine::VersionToken::nonexistent(),
        workspace_engine::WriteAction::Create {
            content: b"stale".to_vec(),
            mode: None,
        },
    );
    let err = committer
        .commit_batch_writes_fenced(&mut vfs, op_id, None, &[item], Some(gen1.as_u64()))
        .unwrap_err();
    assert!(
        err.to_string().contains("Fencing violation"),
        "Expected FencingViolation, got: {err}"
    );
    let snap = state_writer
        .reader()
        .get_batch_vfs_snapshot(batch_id)
        .unwrap()
        .unwrap();
    assert!(
        snap.change_blobs.is_empty(),
        "Stale worker must not commit any ChangeBlob"
    );
}
