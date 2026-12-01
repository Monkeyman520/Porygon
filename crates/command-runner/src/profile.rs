use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("Executable not found: {0}")]
    ExecutableNotFound(PathBuf),
    #[error("I/O error reading executable: {0}")]
    Io(#[from] std::io::Error),
    #[error("Executable digest mismatch for {path}: expected {expected}, actual {actual}")]
    DigestMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    #[error("Invalid argument template: {0}")]
    InvalidArguments(String),
    #[error("Unauthorized environment variable requested: {0}")]
    UnauthorizedEnvironment(String),
    #[error("Profile validation failed: {0}")]
    ValidationFailed(String),
}

/// Evaluated sandbox grade for the command execution (Spec §15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CommandSandboxGrade {
    /// Strong OS sandbox: Linux Landlock + no_new_privs (+ seccomp) / Windows AppContainer + Job Object
    StrongIsolated,
    /// Process-tree kill-on-close only (Job Object). Spec §15: not a complete sandbox.
    ProcessTreeContained,
    /// Degraded compatibility mode with explicit user grant (never claims strong isolation)
    CompatibilityMode,
}

/// Resource limits applied to the process tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLimits {
    pub max_memory_bytes: u64,
    pub timeout_seconds: u64,
    pub max_output_bytes: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: 512 * 1024 * 1024, // 512 MiB
            timeout_seconds: 60,
            max_output_bytes: 10 * 1024 * 1024, // 10 MiB
        }
    }
}

/// Trusted Command Profile definition (Spec §15).
/// Immutable registration binding executable identity, sha256 digest, allowed arguments, and environment policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandProfile {
    pub profile_id: String,
    pub name: String,
    pub executable_path: PathBuf,
    pub expected_sha256: String,
    pub toolchain_version: Option<String>,
    pub allowed_args_template: Vec<String>,
    pub allowed_env_vars: Vec<String>,
    pub sandbox_grade: CommandSandboxGrade,
    pub limits: ResourceLimits,
    /// AppContainer capability SIDs (well-known names or SDDL). Empty = LPAC
    /// (no network / broad package access). Spec §15 / KTD17.
    #[serde(default)]
    pub appcontainer_capabilities: Vec<String>,
}

impl CommandProfile {
    pub fn new(
        profile_id: impl Into<String>,
        name: impl Into<String>,
        executable_path: impl Into<PathBuf>,
        expected_sha256: impl Into<String>,
    ) -> Self {
        Self {
            profile_id: profile_id.into(),
            name: name.into(),
            executable_path: executable_path.into(),
            expected_sha256: expected_sha256.into(),
            toolchain_version: None,
            allowed_args_template: Vec::new(),
            allowed_env_vars: Vec::new(),
            sandbox_grade: CommandSandboxGrade::StrongIsolated,
            limits: ResourceLimits::default(),
            appcontainer_capabilities: Vec::new(),
        }
    }

    /// Computes SHA256 of the binary currently located at `executable_path` and verifies it matches `expected_sha256`.
    pub fn verify_executable_integrity(&self) -> Result<String, ProfileError> {
        if !self.executable_path.exists() {
            return Err(ProfileError::ExecutableNotFound(
                self.executable_path.clone(),
            ));
        }

        let bytes = std::fs::read(&self.executable_path)?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let actual = hex::encode(hasher.finalize());

        if !actual.eq_ignore_ascii_case(&self.expected_sha256) {
            return Err(ProfileError::DigestMismatch {
                path: self.executable_path.clone(),
                expected: self.expected_sha256.clone(),
                actual,
            });
        }

        Ok(actual)
    }

    /// Computes unique profile digest cryptographically binding all its constraints.
    pub fn compute_profile_digest(&self) -> String {
        let serialized = serde_json::to_string(self).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(serialized.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Validates arguments against the allowed args template (prevents arbitrary injection).
    pub fn validate_arguments(&self, passed_args: &[&str]) -> Result<(), ProfileError> {
        if self.allowed_args_template.is_empty() {
            if !passed_args.is_empty() {
                return Err(ProfileError::InvalidArguments(
                    "Profile takes no arguments, but arguments were provided".to_string(),
                ));
            }
            return Ok(());
        }

        // Must match template prefix or exact whitelist
        if passed_args.len() > self.allowed_args_template.len() {
            return Err(ProfileError::InvalidArguments(format!(
                "Too many arguments provided: {} expected at most {}",
                passed_args.len(),
                self.allowed_args_template.len()
            )));
        }

        for (passed, template) in passed_args.iter().zip(self.allowed_args_template.iter()) {
            if template.starts_with('$') {
                // Positional placeholder e.g. $FILE
                // Deny argument injection flags starting with '-' in value positions
                if passed.starts_with('-') && !template.starts_with("-$") {
                    return Err(ProfileError::InvalidArguments(format!(
                        "Argument '{passed}' cannot begin with '-' for value placeholder '{template}'"
                    )));
                }
            } else if passed != template {
                return Err(ProfileError::InvalidArguments(format!(
                    "Argument mismatch: expected '{template}', found '{passed}'"
                )));
            }
        }

        Ok(())
    }

    /// Sanitizes environment variables:
    /// Scrubs all ambient variables (loader injection, secrets, proxies)
    /// retaining only explicitly declared variables in `allowed_env_vars`.
    pub fn build_sanitized_env(&self) -> HashMap<String, String> {
        let mut env = HashMap::new();

        // Standard minimal safe variables
        #[cfg(windows)]
        {
            if let Ok(sysroot) = std::env::var("SystemRoot") {
                env.insert("SystemRoot".to_string(), sysroot);
            }
            if let Ok(windir) = std::env::var("windir") {
                env.insert("windir".to_string(), windir);
            }
            env.insert(
                "PATH".to_string(),
                r"C:\Windows\System32;C:\Windows;C:\Program Files\Git\bin".to_string(),
            );
        }
        #[cfg(unix)]
        {
            env.insert(
                "PATH".to_string(),
                "/usr/bin:/bin:/usr/local/bin".to_string(),
            );
        }

        // Include only explicitly allowed environment variables from host if present
        for key in &self.allowed_env_vars {
            // Block sensitive or loader variables even if mistakenly requested
            if is_forbidden_loader_or_secret_var(key) {
                continue;
            }
            if let Ok(val) = std::env::var(key) {
                env.insert(key.clone(), val);
            }
        }

        env
    }
}

pub fn is_forbidden_loader_or_secret_var(var: &str) -> bool {
    let lower = var.to_lowercase();
    lower.starts_with("ld_")
        || lower.starts_with("dyld_")
        || lower.contains("secret")
        || lower.contains("token")
        || lower.contains("key")
        || lower.contains("auth")
        || lower.contains("credential")
        || lower == "aws_access_key_id"
        || lower == "ssh_auth_sock"
}
