//! Constrained read-only Git inspector that executes Git plumbing commands with all extension vectors scrubbed.

pub mod command;
pub mod parse;

pub use command::*;
pub use parse::*;
