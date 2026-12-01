use crate::limits::MontyLimits;
use platform_fs::isolation::available_grade;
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
    #[error(
        "Strong OS isolation unavailable on this platform/build; refusing to run Monty (Spec §14 fail-closed)"
    )]
    StrongIsolationUnavailable,
}

/// Evaluated isolation grade for a Monty worker (Spec §14).
pub use platform_fs::isolation::IsolationGrade as MontyIsolationGrade;

/// Configuration for Monty worker isolation.
pub struct MontySandboxConfig {
    pub allow_network: bool,
    pub allow_process_spawn: bool,
    pub scratch_dir: PathBuf,
    /// When true (default), refuse to spawn unless StrongIsolated can be achieved.
    pub require_strong_isolation: bool,
}

impl Default for MontySandboxConfig {
    fn default() -> Self {
        Self {
            allow_network: false,
            allow_process_spawn: false,
            scratch_dir: std::env::temp_dir().join("monty_scratch"),
            require_strong_isolation: true,
        }
    }
}

pub struct MontySandbox;

impl MontySandbox {
    /// Best isolation grade this build can provide (Spec §14 probes).
    pub fn available_grade() -> MontyIsolationGrade {
        available_grade()
    }

    pub fn ensure_grade(config: &MontySandboxConfig) -> Result<MontyIsolationGrade, SandboxError> {
        let grade = Self::available_grade();
        if config.require_strong_isolation && grade != MontyIsolationGrade::StrongIsolated {
            return Err(SandboxError::StrongIsolationUnavailable);
        }
        // Spec §14: Monty has no network or process authority by default.
        if config.allow_network || config.allow_process_spawn {
            return Err(SandboxError::Violation(
                "Monty workers cannot be granted network or process spawn authority".into(),
            ));
        }
        Ok(grade)
    }

    /// Strip ambient authority and pin limits into the child environment.
    pub fn configure_command(
        cmd: &mut std::process::Command,
        config: &MontySandboxConfig,
        limits: &MontyLimits,
    ) {
        cmd.env_clear();

        cmd.env(
            "MONTY_MAX_MEMORY_BYTES",
            limits.max_memory_bytes.to_string(),
        );
        cmd.env("MONTY_MAX_CPU_SECONDS", limits.max_cpu_seconds.to_string());
        cmd.env(
            "MONTY_MAX_OUTPUT_BYTES",
            limits.max_output_bytes.to_string(),
        );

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

        std::fs::create_dir_all(&config.scratch_dir).ok();
        cmd.env("TEMP", &config.scratch_dir);
        cmd.env("TMP", &config.scratch_dir);
        cmd.current_dir(&config.scratch_dir);
    }

    /// Applies Landlock + seccomp confinement in the child on Linux (Spec §14).
    #[cfg(target_os = "linux")]
    pub fn apply_pre_exec_landlock(cmd: &mut std::process::Command, scratch_dir: &std::path::Path) {
        use std::os::unix::process::CommandExt;
        let allowed = scratch_dir.to_path_buf();
        unsafe {
            cmd.pre_exec(move || {
                platform_fs::isolation::landlock::apply_strong_isolation(&allowed)
                    .map_err(|e| std::io::Error::other(e.to_string()))
            });
        }
    }
}

/// Windows Job Object that kills the worker process tree when the handle drops.
#[cfg(windows)]
pub struct MontyJobObject {
    handle: isize,
}

#[cfg(windows)]
impl MontyJobObject {
    pub fn create() -> Result<Self, SandboxError> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(SandboxError::Init("CreateJobObjectW returned null".into()));
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let res = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if res == 0 {
                windows_sys::Win32::Foundation::CloseHandle(handle);
                return Err(SandboxError::Init(
                    "SetInformationJobObject(kill-on-close) failed".into(),
                ));
            }
            Ok(Self {
                handle: handle as isize,
            })
        }
    }

    pub fn assign_process(&self, process_handle: isize) -> Result<(), SandboxError> {
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        unsafe {
            let res = AssignProcessToJobObject(self.handle as *mut _, process_handle as *mut _);
            if res == 0 {
                return Err(SandboxError::Init("AssignProcessToJobObject failed".into()));
            }
            Ok(())
        }
    }
}

#[cfg(windows)]
impl Drop for MontyJobObject {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            CloseHandle(self.handle as *mut _);
        }
    }
}
