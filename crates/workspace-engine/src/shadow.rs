use crate::vfs::{BatchVfs, VfsError};
use content_store::BlobStore;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Disposable shadow workspace manager (Spec §10.3, KTD4, AE2).
///
/// Materializes the batch virtual filesystem view into a concrete on-disk directory cache.
/// The shadow workspace is completely disposable: deleting the entire shadow directory
/// loses no durable state and can be completely reconstructed byte-for-byte from SQLite + ContentStore.
pub struct ShadowWorkspace {
    shadow_root: PathBuf,
    blob_store: Arc<BlobStore>,
    encryption_key: Vec<u8>,
}

impl ShadowWorkspace {
    pub fn new(
        shadow_root: impl AsRef<Path>,
        blob_store: Arc<BlobStore>,
        encryption_key: Vec<u8>,
    ) -> Self {
        Self {
            shadow_root: shadow_root.as_ref().to_path_buf(),
            blob_store,
            encryption_key,
        }
    }

    pub fn shadow_root(&self) -> &Path {
        &self.shadow_root
    }

    /// Completely rebuilds / materializes the shadow workspace from the batch VFS view.
    /// Cleans existing shadow directory if present.
    pub fn materialize_from_vfs(&self, vfs: &BatchVfs) -> Result<(), VfsError> {
        if self.shadow_root.exists() {
            fs::remove_dir_all(&self.shadow_root)
                .map_err(|e| VfsError::InvalidPath(format!("Failed to clean shadow root: {e}")))?;
        }
        fs::create_dir_all(&self.shadow_root)
            .map_err(|e| VfsError::InvalidPath(format!("Failed to create shadow root: {e}")))?;

        for entry in vfs.list_files() {
            let target_path = self.shadow_root.join(&entry.relative_path);
            if let Some(parent) = target_path.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    VfsError::InvalidPath(format!("Failed to create parent dir: {e}"))
                })?;
            }

            // Retrieve and decrypt file bytes
            let plaintext = self.blob_store.get_blob(
                vfs.project_id(),
                &self.encryption_key,
                &entry.blob_digest,
            )?;

            if entry.is_symlink {
                #[cfg(unix)]
                {
                    if let Some(target) = &entry.symlink_target {
                        std::os::unix::fs::symlink(target, &target_path).map_err(|e| {
                            VfsError::InvalidPath(format!("Failed to create symlink: {e}"))
                        })?;
                    }
                }
                #[cfg(windows)]
                {
                    // On Windows without elevated privileges, write symlink target text as file fallback
                    if let Some(target) = &entry.symlink_target {
                        fs::write(&target_path, target.as_bytes()).map_err(|e| {
                            VfsError::InvalidPath(format!(
                                "Failed to write symlink placeholder: {e}"
                            ))
                        })?;
                    }
                }
            } else {
                fs::write(&target_path, &plaintext).map_err(|e| {
                    VfsError::InvalidPath(format!("Failed to write shadow file: {e}"))
                })?;

                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        fs::set_permissions(&target_path, fs::Permissions::from_mode(entry.mode));
                }
            }
        }

        Ok(())
    }

    /// Verifies that the on-disk shadow directory matches byte-for-byte with the VFS view.
    pub fn verify_integrity(&self, vfs: &BatchVfs) -> Result<bool, VfsError> {
        if !self.shadow_root.exists() {
            return Ok(false);
        }

        for entry in vfs.list_files() {
            let target_path = self.shadow_root.join(&entry.relative_path);
            if !target_path.exists() {
                return Ok(false);
            }

            let plaintext = self.blob_store.get_blob(
                vfs.project_id(),
                &self.encryption_key,
                &entry.blob_digest,
            )?;

            if entry.is_symlink {
                #[cfg(unix)]
                {
                    let link_target = fs::read_link(&target_path)
                        .map_err(|e| VfsError::InvalidPath(e.to_string()))?;
                    if Some(link_target.to_string_lossy().to_string()) != entry.symlink_target {
                        return Ok(false);
                    }
                }
            } else {
                let disk_bytes =
                    fs::read(&target_path).map_err(|e| VfsError::InvalidPath(e.to_string()))?;
                if disk_bytes != plaintext {
                    return Ok(false);
                }
            }
        }

        Ok(true)
    }

    /// Deletes the shadow workspace directory completely (simulating eviction / disposal).
    pub fn purge(&self) -> Result<(), VfsError> {
        if self.shadow_root.exists() {
            fs::remove_dir_all(&self.shadow_root).map_err(|e| {
                VfsError::InvalidPath(format!("Failed to purge shadow workspace: {e}"))
            })?;
        }
        Ok(())
    }
}
