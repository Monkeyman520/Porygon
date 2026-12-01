#![allow(unused)]
use daemon::ipc::auth::SessionToken;
use daemon::ipc::auth::{EndpointRole, PeerIdentity, SessionIssuer};
use daemon::{CapacityError, CoordinatorError, DaemonCoordinator};
use domain::{ClientRequestId, OperationId, ProjectId};
use state_store::{AdmissionRequest, StateStoreWriter};
use std::sync::Arc;
use tempfile::TempDir;

fn verified_peer() -> PeerIdentity {
    PeerIdentity {
        pid: 1001,
        user_identifier: "sid-test".into(),
        is_same_user_logon: true,
        fingerprint: "sid-test".into(),
        identity_verified: true,
    }
}

fn setup_daemon_env() -> (
    TempDir,
    Arc<StateStoreWriter>,
    Arc<DaemonCoordinator>,
    ProjectId,
    String,
    String,
) {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let blob_dir = tmp.path().join("blobs");
    let hmac_key = b"test-hmac-key-123456789012345678".to_vec();

    let state_writer = Arc::new(StateStoreWriter::new(&db_path, hmac_key).unwrap());
    let proj_id = ProjectId::new_v7();
    let ws_id = domain::WorkspaceId::new_v7();

    state_writer
        .register_project(proj_id, "daemon-lifecycle-proj")
        .unwrap();
    state_writer
        .register_workspace(ws_id, proj_id, "/root", "vol-1", "STRONG_WRITABLE")
        .unwrap();

    let coordinator = Arc::new(DaemonCoordinator::new(
        state_writer.clone(),
        &blob_dir,
        2,
        5,
    ));

    let agent_ep = r"\\.\pipe\porygon_agent_lifecycle".to_string();
    let control_ep = r"\\.\pipe\porygon_control_lifecycle".to_string();
    (
        tmp,
        state_writer,
        coordinator,
        proj_id,
        agent_ep,
        control_ep,
    )
}

fn issue_agent(coordinator: &DaemonCoordinator, endpoint: &str, principal: &str) -> SessionToken {
    coordinator
        .issue_session(
            EndpointRole::Agent,
            principal,
            &verified_peer(),
            endpoint,
            3600,
        )
        .unwrap()
}

fn issue_control(coordinator: &DaemonCoordinator, endpoint: &str, principal: &str) -> SessionToken {
    coordinator
        .issue_session(
            EndpointRole::Control,
            principal,
            &verified_peer(),
            endpoint,
            3600,
        )
        .unwrap()
}

#[test]
fn test_capacity_reservation_and_control_isolation() {
    let (_tmp, _state_writer, coordinator, proj_id, agent_ep, control_ep) = setup_daemon_env();

    let agent_token = issue_agent(&coordinator, &agent_ep, "agent");
    let control_token = issue_control(&coordinator, &control_ep, "operator");
    let peer = verified_peer();

    let req1 = AdmissionRequest::new(
        OperationId::new_v7(),
        proj_id,
        ClientRequestId::new("req-agent-1"),
        "agent",
        "AGENT",
        "digest-1",
    );
    let res1 = coordinator.handle_admit_operation(
        EndpointRole::Agent,
        &agent_token,
        &peer,
        &agent_ep,
        "read_file",
        req1,
    );
    assert!(res1.is_ok());

    let req2 = AdmissionRequest::new(
        OperationId::new_v7(),
        proj_id,
        ClientRequestId::new("req-agent-2"),
        "agent",
        "AGENT",
        "digest-2",
    );
    let res2 = coordinator.handle_admit_operation(
        EndpointRole::Agent,
        &agent_token,
        &peer,
        &agent_ep,
        "read_file",
        req2,
    );
    assert!(res2.is_ok());

    let req3 = AdmissionRequest::new(
        OperationId::new_v7(),
        proj_id,
        ClientRequestId::new("req-agent-3"),
        "agent",
        "AGENT",
        "digest-3",
    );
    let res3 = coordinator.handle_admit_operation(
        EndpointRole::Agent,
        &agent_token,
        &peer,
        &agent_ep,
        "read_file",
        req3,
    );
    assert!(matches!(
        res3,
        Err(CoordinatorError::Capacity(
            CapacityError::AgentQueueSaturated { .. }
        ))
    ));

    let req_ctrl = AdmissionRequest::new(
        OperationId::new_v7(),
        proj_id,
        ClientRequestId::new("req-control-approval"),
        "operator",
        "CONTROL",
        "digest-ctrl",
    );
    let res_ctrl = coordinator.handle_admit_operation(
        EndpointRole::Control,
        &control_token,
        &peer,
        &control_ep,
        "approve_batch",
        req_ctrl,
    );
    assert!(
        res_ctrl.is_ok(),
        "Control capacity reservation must guarantee immediate admission!"
    );
}

#[test]
fn test_project_lock_mutual_exclusion() {
    let (_tmp, _state_writer, coordinator, proj_id, _ae, _ce) = setup_daemon_env();
    let lock_mgr = coordinator.lock_manager();

    let op1 = OperationId::new_v7().to_string();
    let op2 = OperationId::new_v7().to_string();

    let guard1 = lock_mgr.try_acquire(&proj_id.to_string(), &op1).unwrap();
    assert!(lock_mgr.is_locked(&proj_id.to_string()));

    let res_op2 = lock_mgr.try_acquire(&proj_id.to_string(), &op2);
    assert!(res_op2.is_err());

    let res_reentrant = lock_mgr.try_acquire(&proj_id.to_string(), &op1);
    assert!(res_reentrant.is_ok());

    drop(guard1);
    assert!(!lock_mgr.is_locked(&proj_id.to_string()));

    let guard2 = lock_mgr.try_acquire(&proj_id.to_string(), &op2);
    assert!(guard2.is_ok());
}

#[test]
fn test_ordered_graceful_shutdown_rejects_new_mutations() {
    let (_tmp, _state_writer, coordinator, proj_id, agent_ep, _ce) = setup_daemon_env();

    let agent_token = issue_agent(&coordinator, &agent_ep, "agent");
    let peer = verified_peer();

    coordinator.trigger_graceful_shutdown();
    assert!(coordinator.shutdown_controller().is_shutting_down());

    let req = AdmissionRequest::new(
        OperationId::new_v7(),
        proj_id,
        ClientRequestId::new("req-post-shutdown"),
        "agent",
        "AGENT",
        "digest-shut",
    );

    let res = coordinator.handle_admit_operation(
        EndpointRole::Agent,
        &agent_token,
        &peer,
        &agent_ep,
        "read_file",
        req,
    );
    assert!(matches!(res, Err(CoordinatorError::ShuttingDown)));
}

// Keep SessionIssuer import used for future extension.
#[allow(dead_code)]
fn _unused(_issuer: SessionIssuer) {}
