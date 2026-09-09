//! Daemon runtime, authenticated local IPC, coordinator, and lifecycle management (Spec §20, §24, T0014).
pub mod backup;

pub mod backpressure;
pub mod coordinator;
pub mod ipc;
pub mod locks;
pub mod reconciliation;
pub mod shutdown;

pub use backpressure::*;
pub use backup::*;
pub use coordinator::*;
pub use ipc::*;
pub use locks::*;
pub use reconciliation::*;
pub use shutdown::*;
