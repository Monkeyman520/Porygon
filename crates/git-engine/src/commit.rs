use crate::command::{ConstrainedGitRunner, GitError};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CommitError {
    #[error("Git error: {0}")]
    Git(#[from] GitError),
    #[error("Failed to parse commit hash: {0}")]
    Parse(String),
}

/// Structured Git commit author/committer information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitSignature {
    pub name: String,
    pub email: String,
}

impl CommitSignature {
    pub fn new(name: impl Into<String>, email: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            email: email.into(),
        }
    }
}

/// Structured Git commit creator (Spec §13.1, §13.2).
/// Uses `git commit-tree` to generate cryptographically bound commit objects without invoking
/// pre-commit, commit-msg, post-commit hooks, or GPG signing binaries.
pub struct SafeCommitBuilder {
    repo_dir: PathBuf,
    git_runner: ConstrainedGitRunner,
}

impl SafeCommitBuilder {
    pub fn new(repo_dir: impl AsRef<Path>) -> Self {
        Self {
            repo_dir: repo_dir.as_ref().to_path_buf(),
            git_runner: ConstrainedGitRunner::default(),
        }
    }

    /// Creates a commit object pointing to `tree_hash` with optional parent commits and message.
    pub fn create_commit(
        &self,
        tree_hash: &str,
        parents: &[&str],
        message: &str,
        author: Option<&CommitSignature>,
        committer: Option<&CommitSignature>,
    ) -> Result<String, CommitError> {
        let mut args = vec!["commit-tree", tree_hash];
        for p in parents {
            args.push("-p");
            args.push(p);
        }

        let mut envs = Vec::new();
        if let Some(a) = author {
            envs.push(("GIT_AUTHOR_NAME", a.name.as_str()));
            envs.push(("GIT_AUTHOR_EMAIL", a.email.as_str()));
        }
        if let Some(c) = committer {
            envs.push(("GIT_COMMITTER_NAME", c.name.as_str()));
            envs.push(("GIT_COMMITTER_EMAIL", c.email.as_str()));
        }

        // Pass message via stdin to prevent shell escaping issues and handle multiline commit messages
        let out = self.git_runner.run_git_with_env_and_stdin(
            &self.repo_dir,
            &args,
            &envs,
            message.as_bytes(),
        )?;

        let commit_hash = String::from_utf8_lossy(&out).trim().to_string();
        if commit_hash.len() < 40 {
            return Err(CommitError::Parse(format!(
                "Invalid commit hash returned by git commit-tree: {commit_hash}"
            )));
        }

        Ok(commit_hash)
    }

    /// Atomically updates a reference (e.g. `refs/heads/branch-name`) to point to `new_commit_hash`
    /// using `git update-ref` with optional expected prior commit hash for optimistic concurrency.
    pub fn update_ref(
        &self,
        ref_name: &str,
        new_commit_hash: &str,
        expected_old_hash: Option<&str>,
    ) -> Result<(), CommitError> {
        let mut args = vec!["update-ref", ref_name, new_commit_hash];
        if let Some(old) = expected_old_hash {
            args.push(old);
        }
        self.git_runner.run_git(&self.repo_dir, &args)?;
        Ok(())
    }
}
