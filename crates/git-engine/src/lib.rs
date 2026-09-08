//! Safe Git engine providing constrained inspection, detached locked worktrees,
//! safe object materialization, isolated temporary index commits, and worktree ownership journaling (Spec §13, T0008).

pub mod command;
pub mod commit;
pub mod journal;
pub mod materialize;
pub mod parse;
pub mod temporary_index;
pub mod worktree;

pub use command::*;
pub use commit::*;
pub use journal::*;
pub use materialize::*;
pub use parse::*;
pub use temporary_index::*;
pub use worktree::*;
