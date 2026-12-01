//! Platform filesystem confinement, handle-relative resolution, capability probes,
//! and OS identity extraction.

pub mod confine;
pub mod identity;
pub mod isolation;
pub mod keyring;
#[cfg(unix)]
pub mod secret_service;

#[cfg(unix)]
pub use secret_service::*;
pub mod probe;

pub use confine::*;
pub use identity::*;
pub use isolation::*;
pub use keyring::*;
pub use probe::*;
