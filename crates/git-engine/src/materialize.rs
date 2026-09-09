use crate::command::{ConstrainedGitRunner, GitError};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MaterializeError {
    #[error("Git error: {0}")]
    Git(#[from] GitError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid object: {0}")]
    InvalidObject(String),
}

/// Safe Git object materialization (Spec §10.3, §13.1).
/// Extracts objects directly from the Git object store into a target checkout/worktree directory
/// using `git cat-file blob` without invoking clean/smudge filters or text conversion hooks.
pub struct SafeObjectMaterializer {
    repo_dir: PathBuf,
    git_runner: ConstrainedGitRunner,
}

impl SafeObjectMaterializer {
    pub fn new(repo_dir: impl AsRef<Path>) -> Self {
        Self {
            repo_dir: repo_dir.as_ref().to_path_buf(),
            git_runner: ConstrainedGitRunner::default(),
        }
    }

    /// Reads raw object bytes directly from the Git object database using plumbing `cat-file -p`.
    pub fn read_blob_bytes(&self, object_id: &str) -> Result<Vec<u8>, MaterializeError> {
        let out = self
            .git_runner
            .run_git(&self.repo_dir, &["cat-file", "blob", object_id])?;
        Ok(out)
    }

    /// Safely writes raw blob bytes directly to the worktree filesystem without executing smudge filters.
    /// Confines dest_path under worktree_root (rejects absolute paths and `..` ParentDir escape sequences).
    pub fn materialize_blob(
        &self,
        worktree_root: &Path,
        relative_path: &Path,
        object_id: &str,
        _mode: Option<u32>,
    ) -> Result<(), MaterializeError> {
        // Validate full object_id length (SHA-1 40 hex or SHA-256 64 hex)
        let len = object_id.len();
        if (len != 40 && len != 64) || !object_id.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(MaterializeError::InvalidObject(format!(
                "Invalid object ID length or characters: {object_id}"
            )));
        }
        // Enforce platform OS confinement through platform_fs
        let full_dest = platform_fs::resolve_confined_path(worktree_root, relative_path)
            .map_err(|e| MaterializeError::InvalidObject(format!("Confinement error: {e}")))?;

        if let Some(parent) = full_dest.parent() {
            std::fs::create_dir_all(parent)?;
        }

        // If the target destination file itself already exists, ensure it is not a symlink
        if full_dest.exists() {
            let dest_meta = std::fs::symlink_metadata(&full_dest)?;
            if dest_meta.file_type().is_symlink() {
                return Err(MaterializeError::InvalidObject(format!(
                    "Target destination is a symlink: {}",
                    full_dest.display()
                )));
            }
        }

        let bytes = self.read_blob_bytes(object_id)?;
        std::fs::write(&full_dest, &bytes)?;

        #[cfg(unix)]
        if let Some(m) = _mode {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&full_dest, std::fs::Permissions::from_mode(m));
        }

        Ok(())
    }

    /// Hashes and writes raw bytes into the Git object store using `git hash-object -w --stdin`.
    pub fn write_blob_object(&self, content: &[u8]) -> Result<String, MaterializeError> {
        let out = self.git_runner.run_git_with_stdin(
            &self.repo_dir,
            &["hash-object", "-w", "--stdin"],
            content,
        )?;
        let hash = String::from_utf8_lossy(&out).trim().to_string();
        if hash.len() < 40 {
            return Err(MaterializeError::InvalidObject(format!(
                "Invalid blob hash: {hash}"
            )));
        }
        Ok(hash)
    }
}
