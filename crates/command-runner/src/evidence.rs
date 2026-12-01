use crate::profile::CommandSandboxGrade;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use time::OffsetDateTime;

/// Durable evidence captured from a trusted command validation run (Spec §15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationEvidence {
    pub evidence_id: String,
    pub profile_id: String,
    pub profile_digest: String,
    pub executable_path: PathBuf,
    pub executable_digest: String,
    pub argv: Vec<String>,
    pub exit_code: Option<i32>,
    pub stdout_digest: String,
    pub stderr_digest: String,
    pub stdout_bytes_len: usize,
    pub stderr_bytes_len: usize,
    pub sandbox_grade: CommandSandboxGrade,
    pub duration_millis: u64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl ValidationEvidence {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        profile_id: impl Into<String>,
        profile_digest: impl Into<String>,
        executable_path: impl Into<PathBuf>,
        executable_digest: impl Into<String>,
        argv: Vec<String>,
        exit_code: Option<i32>,
        stdout: &[u8],
        stderr: &[u8],
        sandbox_grade: CommandSandboxGrade,
        duration_millis: u64,
    ) -> Self {
        let mut stdout_hasher = Sha256::new();
        stdout_hasher.update(stdout);
        let stdout_digest = hex::encode(stdout_hasher.finalize());

        let mut stderr_hasher = Sha256::new();
        stderr_hasher.update(stderr);
        let stderr_digest = hex::encode(stderr_hasher.finalize());

        Self {
            evidence_id: format!("ev-{}", uuid::Uuid::now_v7()),
            profile_id: profile_id.into(),
            profile_digest: profile_digest.into(),
            executable_path: executable_path.into(),
            executable_digest: executable_digest.into(),
            argv,
            exit_code,
            stdout_digest,
            stderr_digest,
            stdout_bytes_len: stdout.len(),
            stderr_bytes_len: stderr.len(),
            sandbox_grade,
            duration_millis,
            created_at: OffsetDateTime::now_utc(),
        }
    }

    /// Computes overall evidence digest for tamper verification.
    pub fn compute_evidence_digest(&self) -> String {
        let serialized = serde_json::to_string(self).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(serialized.as_bytes());
        hex::encode(hasher.finalize())
    }
}
