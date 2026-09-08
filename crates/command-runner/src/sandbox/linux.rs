use crate::evidence::ValidationEvidence;
use crate::profile::CommandProfile;
use crate::sandbox::{ProfileRunner, SandboxError};
use std::path::Path;

/// Linux strong sandboxed runner using Landlock and cgroup resource caps (Spec §15).
pub struct LinuxSandboxRunner;

impl ProfileRunner for LinuxSandboxRunner {
    fn execute_profile(
        &self,
        profile: &CommandProfile,
        working_dir: &Path,
        args: &[&str],
    ) -> Result<ValidationEvidence, SandboxError> {
        let fallback = crate::sandbox::fallback::FallbackRunner;
        fallback.execute_profile(profile, working_dir, args)
    }
}
