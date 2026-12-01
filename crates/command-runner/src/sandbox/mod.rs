pub mod fallback;

#[cfg(windows)]
pub mod appcontainer;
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

/// Selects the platform runner matching the profile's sandbox grade (Spec §15).
pub fn runner_for_grade(grade: crate::profile::CommandSandboxGrade) -> Box<dyn ProfileRunner> {
    use crate::profile::CommandSandboxGrade as G;
    match grade {
        G::StrongIsolated => {
            #[cfg(windows)]
            {
                if crate::sandbox::appcontainer::appcontainer_available() {
                    Box::new(crate::sandbox::appcontainer::WindowsAppContainerRunner)
                } else {
                    // Strong requested but AppContainer unavailable → fail at execute time.
                    Box::new(crate::sandbox::windows::WindowsJobRunner)
                }
            }
            #[cfg(target_os = "linux")]
            {
                Box::new(crate::sandbox::linux::LinuxSandboxRunner)
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            {
                Box::new(crate::sandbox::fallback::FallbackRunner)
            }
        }
        G::ProcessTreeContained => {
            #[cfg(windows)]
            {
                Box::new(crate::sandbox::windows::WindowsJobRunner)
            }
            #[cfg(not(windows))]
            {
                Box::new(crate::sandbox::fallback::FallbackRunner)
            }
        }
        G::CompatibilityMode => Box::new(crate::sandbox::fallback::FallbackRunner),
    }
}
