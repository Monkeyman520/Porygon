use crate::evidence::ValidationEvidence;
use crate::profile::{CommandProfile, CommandSandboxGrade};
use crate::sandbox::{ProfileRunner, SandboxError};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

/// Safe wrapper around a Windows Job Object handle ensuring clean closure and process tree kill-on-close.
pub struct ScopedJobObject {
    handle: HANDLE,
}

impl ScopedJobObject {
    pub fn new() -> Result<Self, SandboxError> {
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return Err(SandboxError::SandboxInit(
                    "Failed to create Windows Job Object".to_string(),
                ));
            }

            // Configure JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE:
            // When job object handle closes, all processes in the job terminate.
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            let res = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );

            if res == 0 {
                CloseHandle(handle);
                return Err(SandboxError::SandboxInit(
                    "Failed to configure Job Object kill-on-close limit".to_string(),
                ));
            }

            Ok(Self { handle })
        }
    }

    /// # Safety
    /// `process_handle` must be a valid process HANDLE that remains open for the call.
    pub unsafe fn assign_process(&self, process_handle: HANDLE) -> Result<(), SandboxError> {
        let res = unsafe { AssignProcessToJobObject(self.handle, process_handle) };
        if res == 0 {
            return Err(SandboxError::SandboxInit(
                "Failed to assign process to Windows Job Object".to_string(),
            ));
        }
        Ok(())
    }

    /// Assign a raw HANDLE (used by AppContainer spawn path).
    ///
    /// # Safety
    /// Same as [`Self::assign_process`].
    pub unsafe fn assign_handle(&self, process_handle: HANDLE) -> Result<(), SandboxError> {
        unsafe { self.assign_process(process_handle) }
    }
}

impl Drop for ScopedJobObject {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Windows Job Object process-tree sandboxed runner (Spec §15, KTD14).
pub struct WindowsJobRunner;

impl ProfileRunner for WindowsJobRunner {
    fn execute_profile(
        &self,
        profile: &CommandProfile,
        working_dir: &Path,
        args: &[&str],
    ) -> Result<ValidationEvidence, SandboxError> {
        // Strong requires AppContainer; Job-only is ProcessTreeContained.
        if profile.sandbox_grade == CommandSandboxGrade::StrongIsolated {
            if crate::sandbox::appcontainer::appcontainer_available() {
                return crate::sandbox::appcontainer::WindowsAppContainerRunner.execute_profile(
                    profile,
                    working_dir,
                    args,
                );
            }
            return Err(SandboxError::SandboxInit(
                "Windows strong isolation requires AppContainer; unavailable on this system \
                 — fail-closed per Spec §15"
                    .into(),
            ));
        }
        // 1. Re-validate binary integrity immediately before launch
        let exec_digest = profile.verify_executable_integrity()?;

        // 2. Validate arguments against template
        profile.validate_arguments(args)?;

        // 3. Build sanitized environment
        let envs = profile.build_sanitized_env();

        // 4. Create scoped job object
        let job = ScopedJobObject::new()?;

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
        let child = cmd.spawn()?;

        // Assign child process to Job Object
        let child_handle = child.as_raw_handle() as HANDLE;
        unsafe { job.assign_process(child_handle) }?;

        let output = child.wait_with_output()?;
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

        // Job Object alone is not a complete sandbox (Spec §15).
        let evidence = ValidationEvidence::new(
            &profile.profile_id,
            profile.compute_profile_digest(),
            &profile.executable_path,
            exec_digest,
            args.iter().map(|s| s.to_string()).collect(),
            output.status.code(),
            stdout,
            stderr,
            CommandSandboxGrade::ProcessTreeContained,
            duration,
        );

        Ok(evidence)
    }
}
