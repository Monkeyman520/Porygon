//! Platform filesystem confinement, handle-relative resolution, capability probes,
//! and OS identity extraction.

pub mod confine;
pub mod identity;
pub mod keyring;
pub mod probe;

pub use confine::*;
pub use identity::*;
pub use keyring::*;
pub use probe::*;
