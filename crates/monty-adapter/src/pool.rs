use crate::limits::MontyLimits;
use crate::sandbox::{MontyIsolationGrade, MontySandbox, MontySandboxConfig, SandboxError};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PoolError {
    #[error("Worker binary not found at: {0}")]
    WorkerNotFound(PathBuf),
    #[error("I/O error during worker management: {0}")]
    Io(#[from] std::io::Error),
    #[error("Worker binary digest mismatch: expected {expected}, actual {actual}")]
    DigestMismatch { expected: String, actual: String },
    #[error("Worker version mismatch: expected {expected}, actual {actual}")]
    VersionMismatch { expected: String, actual: String },
    #[error("Sandbox error: {0}")]
    Sandbox(#[from] SandboxError),
}

/// Information identifying a verified Monty worker binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSpec {
    pub binary_path: PathBuf,
    pub expected_sha256: String,
    pub expected_version: String,
}

impl WorkerSpec {
    pub fn verify_binary(&self) -> Result<(), PoolError> {
        if !self.binary_path.exists() {
            return Err(PoolError::WorkerNotFound(self.binary_path.clone()));
        }

        let bytes = std::fs::read(&self.binary_path)?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let actual = hex::encode(hasher.finalize());

        if !actual.eq_ignore_ascii_case(&self.expected_sha256) {
            return Err(PoolError::DigestMismatch {
                expected: self.expected_sha256.clone(),
                actual,
            });
        }

        Ok(())
    }
}

/// A spawned Monty worker plus its isolation binding (Spec §14, KTD14).
pub struct SandboxedWorker {
    pub child: Child,
    pub grade: MontyIsolationGrade,
    #[cfg(windows)]
    _job: crate::sandbox::MontyJobObject,
}

/// Manages sandboxed Monty worker processes.
pub struct MontyWorkerPool {
    spec: WorkerSpec,
    limits: MontyLimits,
    sandbox_config: MontySandboxConfig,
}

impl MontyWorkerPool {
    pub fn new(spec: WorkerSpec, limits: MontyLimits, sandbox_config: MontySandboxConfig) -> Self {
        Self {
            spec,
            limits,
            sandbox_config,
        }
    }

    pub fn isolation_grade(&self) -> MontyIsolationGrade {
        MontySandbox::available_grade()
    }

    /// Spawns a sandboxed worker after digest verification and isolation grade checks.
    pub fn spawn_worker(&self) -> Result<SandboxedWorker, PoolError> {
        // Fail closed if strong isolation is required but unavailable.
        let grade = MontySandbox::ensure_grade(&self.sandbox_config)?;

        self.spec.verify_binary()?;

        #[cfg(windows)]
        let job = crate::sandbox::MontyJobObject::create()?;

        let mut cmd = Command::new(&self.spec.binary_path);
        MontySandbox::configure_command(&mut cmd, &self.sandbox_config, &self.limits);
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.stdin(Stdio::piped());

        // Linux Strong: Landlock + no_new_privs in the child (Spec §14).
        #[cfg(target_os = "linux")]
        {
            if grade == MontyIsolationGrade::StrongIsolated {
                MontySandbox::apply_pre_exec_landlock(&mut cmd, &self.sandbox_config.scratch_dir);
            }
        }

        let child = cmd.spawn()?;

        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            let raw = child.as_raw_handle() as isize;
            job.assign_process(raw)?;
        }

        Ok(SandboxedWorker {
            child,
            grade,
            #[cfg(windows)]
            _job: job,
        })
    }
}
