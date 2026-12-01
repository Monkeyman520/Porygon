//! Durable SQLite WAL persistence store with dedicated single-writer actor and tamper-evident audit log.

mod actor;
pub mod audit;
pub mod audit_anchor;
mod handlers;
pub mod migrations;
pub mod projections;
pub mod reader;
pub mod schema;

pub use audit::*;
pub use audit_anchor::*;
pub use migrations::*;
pub use projections::*;
pub use reader::*;
pub use schema::*;

pub use actor::{StateStoreError, StateStoreWriter};
