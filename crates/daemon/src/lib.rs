//! Daemon runtime, authenticated local IPC, composition root, and lifecycle management
//! (Spec §20, §24, T0014). Use-case logic lives in the `application` crate (KTD1).
pub mod backup;

pub mod backpressure;
pub mod coordinator;
pub mod executor;
pub mod ipc;
pub mod keys;
pub mod locks;
pub mod reconciliation;
pub mod runner;
pub mod shutdown;

// Re-export application primitives so existing daemon/mcp/cli paths keep compiling.
pub use application::{
    AgentPermit, ApplicationError, ApplicationRuntime, AuthError, CapacityController,
    CapacityError, ContentPort, ContentStorePort, ControlPermit, EndpointRole, LockError,
    PeerIdentity, ProjectLockGuard, ProjectLockManager, PublishRecoveryPort, SessionIssuer,
    SessionToken, ShutdownController, StartupReconciliationSummary, is_session_bootstrap_method,
    require_role_separation, verify_method_permission,
};

pub use backup::*;
pub use coordinator::*;
pub use executor::*;
pub use ipc::*;
pub use keys::*;
pub use runner::*;
