use crate::evidence::ValidationEvidence;
use crate::profile::{CommandProfile, CommandSandboxGrade};
use crate::sandbox::{ProfileRunner, SandboxError};
use platform_fs::isolation::{self as isolation, IsolationGrade};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

/// Linux runner: Landlock filesystem confinement + no_new_privs for StrongIsolated
/// profiles (Spec §15, KTD17). CompatibilityMode uses the fallback runner only.
pub struct LinuxSandboxRunner;

impl ProfileRunner for LinuxSandboxRunner {
    fn execute_profile(
        &self,
        profile: &CommandProfile,
        working_dir: &Path,
        args: &[&str],
    ) -> Result<ValidationEvidence, SandboxError> {
        let grade = isolation::available_grade();

        if profile.sandbox_grade == CommandSandboxGrade::StrongIsolated {
            if grade != IsolationGrade::StrongIsolated {
                return Err(SandboxError::SandboxInit(format!(
                    "Linux strong isolation unavailable (Landlock ABI missing); \
                     profile requested StrongIsolated — fail-closed per Spec §15. \
                     Available: {grade:?}"
                )));
            }
            return execute_landlock_strong(profile, working_dir, args);
        }

        let fallback = crate::sandbox::fallback::FallbackRunner;
        fallback.execute_profile(profile, working_dir, args)
    }
}

fn execute_landlock_strong(
    profile: &CommandProfile,
    working_dir: &Path,
    args: &[&str],
) -> Result<ValidationEvidence, SandboxError> {
    let exec_digest = profile.verify_executable_integrity()?;
    profile.validate_arguments(args)?;
    let envs = profile.build_sanitized_env();

    let allowed_root = working_dir.to_path_buf();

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

    // Landlock FS + no_new_privs + seccomp deny net/exec in the child before exec.
    unsafe {
        let allowed = allowed_root.clone();
        cmd.pre_exec(move || {
            isolation::landlock::apply_strong_isolation(&allowed)
                .map_err(|e| std::io::Error::other(e.to_string()))
        });
    }

    let start = Instant::now();
    let output = cmd.output()?;
    let duration = start.elapsed().as_millis() as u64;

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

    Ok(ValidationEvidence::new(
        &profile.profile_id,
        profile.compute_profile_digest(),
        &profile.executable_path,
        exec_digest,
        args.iter().map(|s| s.to_string()).collect(),
        output.status.code(),
        stdout,
        stderr,
        CommandSandboxGrade::StrongIsolated,
        duration,
    ))
}
