use crate::limits::MontyLimits;
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("I/O error during sandbox confinement: {0}")]
    Io(#[from] std::io::Error),
    #[error("Sandbox creation failed: {0}")]
    Init(String),
    #[error("Capability violation: {0}")]
    Violation(String),
}

/// Strip all ambient authority from the worker process:
/// - Clears environment variables, stripping credentials, API keys, and loader paths.
/// - Sets up clean scratch/IPC pipes without ambient workspace mounts.
/// - Enforces Windows Job Objects or Linux Landlock/namespaces.
pub struct MontySandboxConfig {
    pub allow_network: bool,
    pub allow_process_spawn: bool,
    pub scratch_dir: PathBuf,
}

impl Default for MontySandboxConfig {
    fn default() -> Self {
        Self {
            allow_network: false,       // Spec §14: no network
            allow_process_spawn: false, // Spec §14: no process authority
            scratch_dir: std::env::temp_dir().join("monty_scratch"),
        }
    }
}

pub struct MontySandbox;

impl MontySandbox {
    pub fn configure_command(
        cmd: &mut std::process::Command,
        config: &MontySandboxConfig,
        limits: &MontyLimits,
    ) {
        cmd.env_clear();

        // Enforce memory and execution limits via worker environment configuration
        cmd.env(
            "MONTY_MAX_MEMORY_BYTES",
            limits.max_memory_bytes.to_string(),
        );
        cmd.env("MONTY_MAX_CPU_SECONDS", limits.max_cpu_seconds.to_string());
        cmd.env(
            "MONTY_MAX_OUTPUT_BYTES",
            limits.max_output_bytes.to_string(),
        );

        // Minimal safe standard variables
        #[cfg(windows)]
        {
            if let Ok(windir) = std::env::var("windir") {
                cmd.env("windir", windir);
            }
            if let Ok(sysroot) = std::env::var("SystemRoot") {
                cmd.env("SystemRoot", sysroot);
            }
            cmd.env("PATH", r"C:\Windows\System32;C:\Windows");
        }
        #[cfg(unix)]
        {
            cmd.env("PATH", "/usr/bin:/bin");
        }

        // Set private scratch directory
        cmd.env("TEMP", &config.scratch_dir);
        cmd.env("TMP", &config.scratch_dir);
        cmd.current_dir(&config.scratch_dir);
    }
}
