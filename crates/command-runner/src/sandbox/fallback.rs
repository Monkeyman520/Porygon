use crate::evidence::ValidationEvidence;
use crate::profile::{CommandProfile, CommandSandboxGrade};
use crate::sandbox::{ProfileRunner, SandboxError};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

/// Fallback / compatibility runner used when OS strong isolation features are unavailable or disabled.
/// Explicitly records `CommandSandboxGrade::CompatibilityMode` in all generated evidence (Spec §15).
pub struct FallbackRunner;

impl ProfileRunner for FallbackRunner {
    fn execute_profile(
        &self,
        profile: &CommandProfile,
        working_dir: &Path,
        args: &[&str],
    ) -> Result<ValidationEvidence, SandboxError> {
        // 1. Re-validate binary integrity immediately before launch
        let exec_digest = profile.verify_executable_integrity()?;

        // 2. Validate arguments against template (exact arity & flag check)
        profile.validate_arguments(args)?;

        // 3. Build sanitized environment
        let envs = profile.build_sanitized_env();

        let mut cmd = Command::new(&profile.executable_path);
        cmd.current_dir(working_dir);
        cmd.args(args);
        cmd.env_clear();
        for (k, v) in envs {
            cmd.env(k, v);
        }

        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.stdin(Stdio::null());

        let start = Instant::now();
        let output = cmd.output()?;
        let duration = start.elapsed().as_millis() as u64;

        // Bounded output truncation
        let max_bytes = profile.limits.max_output_bytes;
        let stdout = if output.stdout.len() > max_bytes {
            &output.stdout[..max_bytes]
        } else {
            &output.stdout
        };
        let stderr = if output.stderr.len() > max_bytes {
            &output.stderr[..max_bytes]
        } else {
            &output.stderr
        };

        let evidence = ValidationEvidence::new(
            &profile.profile_id,
            profile.compute_profile_digest(),
            &profile.executable_path,
            exec_digest,
            args.iter().map(|s| s.to_string()).collect(),
            output.status.code(),
            stdout,
            stderr,
            CommandSandboxGrade::CompatibilityMode,
            duration,
        );

        Ok(evidence)
    }
}
