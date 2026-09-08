pub mod fallback;

#[cfg(windows)]
pub mod windows;

#[cfg(target_os = "linux")]
pub mod linux;

use crate::evidence::ValidationEvidence;
use crate::profile::{CommandProfile, ProfileError};
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("Profile validation error: {0}")]
    Profile(#[from] ProfileError),
    #[error("I/O error during command execution: {0}")]
    Io(#[from] std::io::Error),
    #[error("Process execution timed out after {0} seconds")]
    Timeout(u64),
    #[error("Sandbox creation or attachment failed: {0}")]
    SandboxInit(String),
}

/// Common interface for executing command profiles under OS-specific sandboxes.
pub trait ProfileRunner {
    fn execute_profile(
        &self,
        profile: &CommandProfile,
        working_dir: &Path,
        args: &[&str],
    ) -> Result<ValidationEvidence, SandboxError>;
}
