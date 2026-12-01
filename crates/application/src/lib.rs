//! Application layer ports, auth primitives, and use-case runtime (KTD1).
//!
//! Domain stays pure. Infrastructure crates implement ports defined here.
//! The daemon composition root wires implementations; it must not own use-case logic.

pub mod auth;
pub mod capacity;
pub mod locks;
pub mod ports;
pub mod runtime;
pub mod shutdown;

pub use auth::*;
pub use capacity::*;
pub use domain::*;
pub use locks::*;
pub use policy::*;
pub use ports::*;
pub use protocol::*;
pub use runtime::*;
pub use shutdown::*;
