//! Deterministic text policy engine for EditorConfig and Git attributes (Spec §12, T0007).

pub mod editorconfig;
pub mod git_attributes;
pub mod resolver;
pub mod validator;

pub use editorconfig::*;
pub use git_attributes::*;
pub use resolver::*;
pub use validator::*;
