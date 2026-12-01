//! Application runtime unit tests (KTD1: use cases live here, not in the daemon).

use application::{
    ApplicationError, ApplicationRuntime, ContentStorePort, DurableStatePort, EndpointRole,
    PeerIdentity, ProjectRegistryPort, ProjectRegistryPortImpl, SessionIssuer, StateStorePort,
};
use domain::{ClientRequestId, OperationId, ProjectId};
use state_store::{AdmissionRequest, StateStoreWriter};
use std::sync::Arc;
use tempfile::TempDir;

fn verified_peer() -> PeerIdentity {
    PeerIdentity {
        pid: 1,
        user_identifier: "sid".into(),
        is_same_user_logon: true,
        fingerprint: "sid".into(),
        identity_verified: true,
    }
}

fn runtime_fixture() -> (TempDir, Arc<ApplicationRuntime>, ProjectId, String, String) {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("state.db");
    let writer = Arc::new(StateStoreWriter::new(&db, vec![7u8; 32]).unwrap());
    let proj = ProjectId::new_v7();
    let ws = domain::WorkspaceId::new_v7();
    writer.register_project(proj, "app-rt").unwrap();
    writer
        .register_workspace(ws, proj, "/root", "vol", "STRONG_WRITABLE")
        .unwrap();

    let state: Arc<dyn DurableStatePort> = Arc::new(StateStorePort::new(writer.clone()));
    let registry: Arc<dyn ProjectRegistryPort> =
        Arc::new(ProjectRegistryPortImpl::new(writer.clone()));
    let content = Arc::new(ContentStorePort::new(tmp.path().join("blobs")));
    let rt = Arc::new(ApplicationRuntime::new(
        state,
        registry,
        content,
        Arc::new(SessionIssuer::from_random()),
        4,
        4,
    ));
    let agent_ep = r"\\.\pipe\app_agent".to_string();
    let control_ep = r"\\.\pipe\app_control".to_string();
    (tmp, rt, proj, agent_ep, control_ep)
}

#[test]
fn admit_use_case_rejects_client_forged_token() {
    let (_tmp, rt, proj, agent_ep, _ce) = runtime_fixture();
    let peer = verified_peer();
    let forged = application::SessionToken {
        token_id: "forged".into(),
        role: EndpointRole::Agent,
        principal: "x".into(),
        expires_at: time::OffsetDateTime::now_utc() + time::Duration::hours(1),
        peer_fingerprint: peer.fingerprint.clone(),
        endpoint_path: agent_ep.clone(),
        mac: "00".repeat(32),
    };
    let req = AdmissionRequest::new(
        OperationId::new_v7(),
        proj,
        ClientRequestId::new("r1"),
        "x",
        "AGENT",
        "d",
    );
    let err = rt
        .admit_operation(
            EndpointRole::Agent,
            &forged,
            &peer,
            &agent_ep,
            "read_file",
            req,
        )
        .unwrap_err();
    assert!(matches!(err, ApplicationError::Auth(_)));
}

#[test]
fn admit_use_case_accepts_issued_session() {
    let (_tmp, rt, proj, agent_ep, _ce) = runtime_fixture();
    let peer = verified_peer();
    let token = rt
        .issue_session(EndpointRole::Agent, "agent", &peer, &agent_ep, 3600)
        .unwrap();
    let req = AdmissionRequest::new(
        OperationId::new_v7(),
        proj,
        ClientRequestId::new("r-ok"),
        "agent",
        "AGENT",
        "d",
    );
    let (op_id, _state) = rt
        .admit_operation(
            EndpointRole::Agent,
            &token,
            &peer,
            &agent_ep,
            "read_file",
            req,
        )
        .unwrap();
    let rec = rt.query_operation(op_id).unwrap().unwrap();
    assert_eq!(rec.operation_id, op_id);
}

#[test]
fn control_session_requires_verified_peer() {
    let (_tmp, rt, _proj, _ae, control_ep) = runtime_fixture();
    let unverified = PeerIdentity::unverified(9);
    let err = rt
        .issue_session(EndpointRole::Control, "op", &unverified, &control_ep, 300)
        .unwrap_err();
    assert!(matches!(
        err,
        application::AuthError::RoleSeparationUnproven
    ));
}

// Silence unused trait import warning in some rustc versions
#[allow(unused_imports)]
use DurableStatePort as _;
#[allow(unused_imports)]
use ProjectRegistryPort as _;
