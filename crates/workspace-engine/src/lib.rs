//! Batch virtual filesystem (Batch VFS), optimistic file operations, ChangeBlob commits,
//! and reconstructible shadow workspace engine (T0006, Spec §10, §11, U5).

pub mod batch_head;
pub mod conflict;
pub mod file_tools;
pub mod shadow;
pub mod vfs;

pub use batch_head::*;
pub use conflict::*;
pub use file_tools::*;
pub use shadow::*;
pub use vfs::*;
