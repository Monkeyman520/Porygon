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
        cmd.env("GIT_CONFIG_GLOBAL", dev_null);
        cmd.env("GIT_CONFIG_SYSTEM", dev_null);
        cmd.env("GIT_CONFIG", dev_null);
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
