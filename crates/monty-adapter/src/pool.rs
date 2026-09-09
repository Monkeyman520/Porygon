use crate::limits::MontyLimits;
use crate::sandbox::{MontySandbox, MontySandboxConfig};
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
    DigestMismatch {
        expected: String,
        actual: String,
    },
    #[error("Worker version mismatch: expected {expected}, actual {actual}")]
    VersionMismatch {
        expected: String,
        actual: String,
    },
}

/// Information identifying a verified Monty worker binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSpec {
    pub binary_path: PathBuf,
    pub expected_sha256: String,
    pub expected_version: String,
}

impl WorkerSpec {
    /// Verifies that the worker binary matches its pinned SHA256 digest before spawning.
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

    /// Spawns a sandboxed worker process after verifying its binary digest.
    pub fn spawn_worker(&self) -> Result<Child, PoolError> {
        // 1. Verify binary digest before launch
        self.spec.verify_binary()?;

        // 2. Prepare command and apply sandbox configuration
        let mut cmd = Command::new(&self.spec.binary_path);
        MontySandbox::configure_command(&mut cmd, &self.sandbox_config, &self.limits);
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.stdin(Stdio::piped());

        let child = cmd.spawn()?;
        Ok(child)
    }
}
