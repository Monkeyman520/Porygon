//! IPC auth types re-exported from application (KTD1). Session issuance lives in application.
pub use application::{
    AuthError, EndpointRole, PeerIdentity, PrincipalHints, SessionIssuer, SessionToken,
    is_session_bootstrap_method, require_role_separation, verify_method_permission,
};
