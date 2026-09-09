use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GitError {
    #[error("Git executable not found or failed to spawn: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("Git command failed with exit code {code:?}: {stderr}")]
    CommandFailed { code: Option<i32>, stderr: String },
    #[error("Failed to parse Git output: {0}")]
    Parse(String),
    #[error(
        "Security violation: argument '{0}' attempts to override security configuration or extension points"
    )]
    SecurityOverrideAttempt(String),
}

/// Constrained Git command execution engine (Spec §13.1, KTD13, KTD20).
/// Strictly strips and locks down repository-controlled execution extension points.
pub struct ConstrainedGitRunner {
    git_bin: PathBuf,
}

impl Default for ConstrainedGitRunner {
    fn default() -> Self {
        Self {
            git_bin: PathBuf::from("git"),
        }
    }
}

impl ConstrainedGitRunner {
    pub fn new(git_bin: impl Into<PathBuf>) -> Self {
        Self {
            git_bin: git_bin.into(),
        }
    }

    /// Spawns system Git with scrubbed environment and arguments validated against security overrides:
    /// - Clears and sanitizes all GIT_* environment variables.
    /// - Passes global `-c` security lockdown options BEFORE the subcommand.
    /// - Validates option-value pairs to prevent separate `-c` `key=val` or `--config-env` overrides.
    /// - Rejects all attempts to loosen hooks, filters, diffs, or credentials.
    pub fn run_git(&self, repo_dir: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
        let dev_null = if cfg!(windows) { "NUL" } else { "/dev/null" };

        // Validate caller args (inspect both standalone and paired arguments)
        let mut iter = args.iter().peekable();
        while let Some(&arg) = iter.next() {
            if arg.starts_with("--config-env")
                || arg.starts_with("--upload-pack")
                || arg.starts_with("--receive-pack")
            {
                return Err(GitError::SecurityOverrideAttempt(arg.to_string()));
            }

            // Check -c argument either as `-c key=val` or `-c` followed by `key=val`
            let config_val: Option<&str> = if arg == "-c" {
                iter.peek().map(|&s| s.trim())
            } else if let Some(stripped) = arg.strip_prefix("-c") {
                Some(stripped.trim())
            } else {
                None
            };

            if let Some(val) = config_val
                && (val.contains("hooksPath")
                    || val.contains("fsmonitor")
                    || val.contains("diff.external")
                    || val.contains("credential.helper")
                    || val.contains("editor")
                    || val.contains("filter."))
            {
                return Err(GitError::SecurityOverrideAttempt(val.to_string()));
            }
        }

        let mut cmd = Command::new(&self.git_bin);
        cmd.current_dir(repo_dir);

        // Scrub Git configuration environment variables
        cmd.env("GIT_CONFIG_NOSYSTEM", "1");
        let empty_config = std::env::temp_dir().join("porygon_isolated_empty_gitconfig");
        if !empty_config.exists() {
            let _ = std::fs::write(&empty_config, b"");
        }
        cmd.env("GIT_CONFIG_GLOBAL", &empty_config);
        cmd.env_remove("GIT_CONFIG_SYSTEM");
        cmd.env_remove("GIT_CONFIG");
        cmd.env("GIT_CONFIG_COUNT", "0");
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        cmd.env("GIT_ASKPASS", "");
        cmd.env("GIT_SSH_COMMAND", "");
        cmd.env("GIT_EXEC_PATH", "");

        // Sanitize PATH to standard system directories
        #[cfg(windows)]
        cmd.env(
            "PATH",
            r"C:\Windows\System32;C:\Program Files\Git\cmd;C:\Program Files\Git\bin",
        );
        #[cfg(unix)]
        cmd.env("PATH", "/usr/bin:/bin:/usr/local/bin");

        // Global security lockdown options MUST be placed BEFORE the subcommand
        cmd.arg("--no-pager");
        cmd.arg("-c").arg(format!("core.hooksPath={dev_null}"));
        cmd.arg("-c").arg("core.fsmonitor=false");
        cmd.arg("-c").arg("include.enabled=false");
        cmd.arg("-c").arg("diff.external=");
        cmd.arg("-c").arg("core.editor=");
        cmd.arg("-c").arg("credential.helper=");

        // Caller subcommand and arguments
        cmd.args(args);

        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let output = cmd.output()?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GitError::CommandFailed {
                code: output.status.code(),
                stderr,
            });
        }

        Ok(output.stdout)
    }

    pub(crate) fn run_git_with_env(
        &self,
        repo_dir: &Path,
        args: &[&str],
        envs: &[(&str, &str)],
    ) -> Result<Vec<u8>, GitError> {
        for (k, _) in envs {
            if *k != "GIT_INDEX_FILE"
                && *k != "GIT_AUTHOR_NAME"
                && *k != "GIT_AUTHOR_EMAIL"
                && *k != "GIT_COMMITTER_NAME"
                && *k != "GIT_COMMITTER_EMAIL"
            {
                return Err(GitError::SecurityOverrideAttempt(format!(
                    "Unauthorized env override: {k}"
                )));
            }
        }
        self.run_git_internal(repo_dir, args, envs, None)
    }

    pub(crate) fn run_git_with_stdin(
        &self,
        repo_dir: &Path,
        args: &[&str],
        stdin_bytes: &[u8],
    ) -> Result<Vec<u8>, GitError> {
        self.run_git_internal(repo_dir, args, &[], Some(stdin_bytes))
    }

    pub(crate) fn run_git_with_env_and_stdin(
        &self,
        repo_dir: &Path,
        args: &[&str],
        envs: &[(&str, &str)],
        stdin_bytes: &[u8],
    ) -> Result<Vec<u8>, GitError> {
        for (k, _) in envs {
            if *k != "GIT_INDEX_FILE"
                && *k != "GIT_AUTHOR_NAME"
                && *k != "GIT_AUTHOR_EMAIL"
                && *k != "GIT_COMMITTER_NAME"
                && *k != "GIT_COMMITTER_EMAIL"
            {
                return Err(GitError::SecurityOverrideAttempt(format!(
                    "Unauthorized env override: {k}"
                )));
            }
        }
        self.run_git_internal(repo_dir, args, envs, Some(stdin_bytes))
    }
    fn run_git_internal(
        &self,
        repo_dir: &Path,
        args: &[&str],
        extra_envs: &[(&str, &str)],
        stdin_bytes: Option<&[u8]>,
    ) -> Result<Vec<u8>, GitError> {
        let dev_null = if cfg!(windows) { "NUL" } else { "/dev/null" };

        // Validate caller args
        let mut iter = args.iter().peekable();
        while let Some(&arg) = iter.next() {
            if arg.starts_with("--config-env")
                || arg.starts_with("--upload-pack")
                || arg.starts_with("--receive-pack")
            {
                return Err(GitError::SecurityOverrideAttempt(arg.to_string()));
            }

            let config_val: Option<&str> = if arg == "-c" {
                iter.peek().map(|&s| s.trim())
            } else if let Some(stripped) = arg.strip_prefix("-c") {
                Some(stripped.trim())
            } else {
                None
            };

            if let Some(val) = config_val
                && (val.contains("hooksPath")
                    || val.contains("fsmonitor")
                    || val.contains("diff.external")
                    || val.contains("credential.helper")
                    || val.contains("editor")
                    || val.contains("filter."))
            {
                return Err(GitError::SecurityOverrideAttempt(val.to_string()));
            }
        }

        let mut cmd = Command::new(&self.git_bin);
        cmd.current_dir(repo_dir);

        // Scrub Git configuration environment variables
        cmd.env("GIT_CONFIG_NOSYSTEM", "1");
        let empty_config = std::env::temp_dir().join("porygon_isolated_empty_gitconfig");
        if !empty_config.exists() {
            let _ = std::fs::write(&empty_config, b"");
        }
        cmd.env("GIT_CONFIG_GLOBAL", &empty_config);
        cmd.env_remove("GIT_CONFIG_SYSTEM");
        cmd.env_remove("GIT_CONFIG");
        cmd.env("GIT_CONFIG_COUNT", "0");
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        cmd.env("GIT_ASKPASS", "");
        cmd.env("GIT_SSH_COMMAND", "");
        cmd.env("GIT_EXEC_PATH", "");

        // Sanitize PATH to standard system directories
        #[cfg(windows)]
        cmd.env(
            "PATH",
            r"C:\Windows\System32;C:\Program Files\Git\cmd;C:\Program Files\Git\bin",
        );
        #[cfg(unix)]
        cmd.env("PATH", "/usr/bin:/bin:/usr/local/bin");

        // Apply caller extra envs (e.g. GIT_INDEX_FILE, GIT_AUTHOR_NAME)
        for (k, v) in extra_envs {
            cmd.env(k, v);
        }

        // Global security lockdown options MUST be placed BEFORE the subcommand
        cmd.arg("--no-pager");
        cmd.arg("-c").arg(format!("core.hooksPath={dev_null}"));
        cmd.arg("-c").arg("core.fsmonitor=false");
        cmd.arg("-c").arg("include.enabled=false");
        cmd.arg("-c").arg("diff.external=");
        cmd.arg("-c").arg("core.editor=");
        cmd.arg("-c").arg("credential.helper=");

        // Caller subcommand and arguments
        cmd.args(args);

        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        if stdin_bytes.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        let mut child = cmd.spawn()?;
        if let Some(bytes) = stdin_bytes {
            use std::io::Write;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(bytes);
            }
        }

        let output = child.wait_with_output()?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GitError::CommandFailed {
                code: output.status.code(),
                stderr,
            });
        }

        Ok(output.stdout)
    }

    /// Reads current HEAD commit hash.
    pub fn read_head_commit(&self, repo_dir: &Path) -> Result<String, GitError> {
        let out = self.run_git(repo_dir, &["rev-parse", "HEAD"])?;
        let commit = String::from_utf8_lossy(&out).trim().to_string();
        Ok(commit)
    }

    /// Reads dirty and modified tracked files via `git status -z`.
    pub fn read_status_z(&self, repo_dir: &Path) -> Result<Vec<u8>, GitError> {
        self.run_git(repo_dir, &["status", "-z", "--untracked-files=all"])
    }
}
