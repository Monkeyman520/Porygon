use crate::command::{ConstrainedGitRunner, GitError};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TemporaryIndexError {
    #[error("Git error: {0}")]
    Git(#[from] GitError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Failed to parse tree or commit hash: {0}")]
    Parse(String),
}

/// Isolated Git index context using `GIT_INDEX_FILE` environment override (Spec §13.1, §13.2).
/// Prepares and writes trees without modifying or locking the repository's real `.git/index`.
pub struct TemporaryIndexContext {
    repo_dir: PathBuf,
    index_path: PathBuf,
    git_runner: ConstrainedGitRunner,
}

impl TemporaryIndexContext {
    pub fn new(repo_dir: impl AsRef<Path>, index_path: impl AsRef<Path>) -> Self {
        Self {
            repo_dir: repo_dir.as_ref().to_path_buf(),
            index_path: index_path.as_ref().to_path_buf(),
            git_runner: ConstrainedGitRunner::default(),
        }
    }

    pub fn index_path(&self) -> &Path {
        &self.index_path
    }

    /// Initializes the temporary index from an existing tree or commit hash using `read-tree`.
    pub fn read_tree(&self, tree_ish: &str) -> Result<(), TemporaryIndexError> {
        let envs = [(
            "GIT_INDEX_FILE",
            self.index_path.to_str().unwrap_or_default(),
        )];
        self.git_runner
            .run_git_with_env(&self.repo_dir, &["read-tree", tree_ish], &envs)?;
        Ok(())
    }

    /// Adds or updates a file in the temporary index without invoking clean filters.
    /// Uses `hash-object --no-filters -w` + `update-index --cacheinfo` (not `git add`).
    pub fn add_path(
        &self,
        worktree_dir: &Path,
        relative_path: &Path,
    ) -> Result<(), TemporaryIndexError> {
        let envs = [(
            "GIT_INDEX_FILE",
            self.index_path.to_str().unwrap_or_default(),
        )];
        let path_str = relative_path.to_str().unwrap_or_default();
        let abs = worktree_dir.join(relative_path);
        let abs_str = abs.to_str().unwrap_or_default();

        // Hash working-tree bytes as-is; --no-filters prevents repository clean filters.
        let blob_out = self.git_runner.run_git_with_env(
            worktree_dir,
            &["hash-object", "-w", "--no-filters", "--", abs_str],
            &envs,
        )?;
        let blob_hash = String::from_utf8_lossy(&blob_out).trim().to_string();
        if blob_hash.len() < 40 {
            return Err(TemporaryIndexError::Parse(format!(
                "Invalid blob hash from hash-object: {blob_hash}"
            )));
        }

        // Infer mode: 100755 if executable bit set, else 100644.
        let mode = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let meta = std::fs::metadata(&abs)?;
                if meta.permissions().mode() & 0o111 != 0 {
                    0o100755u32
                } else {
                    0o100644u32
                }
            }
            #[cfg(not(unix))]
            {
                0o100644u32
            }
        };
        let mode_str = format!("{:o}", mode);
        let cacheinfo = format!("{},{},{}", mode_str, blob_hash, path_str);
        self.git_runner.run_git_with_env(
            worktree_dir,
            &["update-index", "--add", "--cacheinfo", &cacheinfo],
            &envs,
        )?;
        Ok(())
    }

    /// Stages raw file content into Git object store and adds it to the temporary index using `git update-index`.
    pub fn add_blob(
        &self,
        mode: u32,
        blob_hash: &str,
        path: &Path,
    ) -> Result<(), TemporaryIndexError> {
        let envs = [(
            "GIT_INDEX_FILE",
            self.index_path.to_str().unwrap_or_default(),
        )];
        let mode_str = format!("{:o}", mode);
        let path_str = path.to_str().unwrap_or_default();
        // git update-index --add --cacheinfo <mode>,<sha1>,<path>
        let cacheinfo = format!("{},{},{}", mode_str, blob_hash, path_str);
        self.git_runner.run_git_with_env(
            &self.repo_dir,
            &["update-index", "--add", "--cacheinfo", &cacheinfo],
            &envs,
        )?;
        Ok(())
    }

    /// Removes a file from the temporary index.
    pub fn remove_path(&self, path: &Path) -> Result<(), TemporaryIndexError> {
        let envs = [(
            "GIT_INDEX_FILE",
            self.index_path.to_str().unwrap_or_default(),
        )];
        let path_str = path.to_str().unwrap_or_default();
        self.git_runner.run_git_with_env(
            &self.repo_dir,
            &["update-index", "--force-remove", "--", path_str],
            &envs,
        )?;
        Ok(())
    }

    /// Writes the temporary index into a new Git tree object using `git write-tree`.
    pub fn write_tree(&self) -> Result<String, TemporaryIndexError> {
        let envs = [(
            "GIT_INDEX_FILE",
            self.index_path.to_str().unwrap_or_default(),
        )];
        let out = self
            .git_runner
            .run_git_with_env(&self.repo_dir, &["write-tree"], &envs)?;
        let tree_hash = String::from_utf8_lossy(&out).trim().to_string();
        if tree_hash.len() < 40 {
            return Err(TemporaryIndexError::Parse(format!(
                "Invalid tree hash returned by git write-tree: {tree_hash}"
            )));
        }
        Ok(tree_hash)
    }

    /// Cleans up the private index file on disk.
    pub fn cleanup(&self) -> Result<(), TemporaryIndexError> {
        if self.index_path.exists() {
            std::fs::remove_file(&self.index_path)?;
        }
        Ok(())
    }
}
