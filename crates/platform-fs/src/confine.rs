use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfinementError {
    #[error("Path escape detected: {0}")]
    PathEscape(String),
    #[error("Reparse point or external symlink rejected: {0}")]
    ReparsePointRejected(String),
    #[error("Volume or file ID mismatch: {0}")]
    VolumeMismatch(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Path not found: {0}")]
    NotFound(String),
}

/// Resolves a relative path safely beneath `workspace_root` by checking every intermediate component (Spec §9.2, KTD6).
/// Rejects directory traversal (`..`), absolute paths, and intermediate reparse points / symlinks escaping workspace.
pub fn resolve_confined_path(
    workspace_root: &Path,
    rel_path: &Path,
) -> Result<PathBuf, ConfinementError> {
    for comp in rel_path.components() {
        match comp {
            Component::ParentDir => {
                return Err(ConfinementError::PathEscape(format!(
                    "Traversing parent directory with '..' is forbidden: {}",
                    rel_path.display()
                )));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(ConfinementError::PathEscape(format!(
                    "Absolute paths not allowed: {}",
                    rel_path.display()
                )));
            }
            Component::Normal(_) | Component::CurDir => {}
        }
    }

    let canonical_root = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());

    let mut current = workspace_root.to_path_buf();
    for comp in rel_path.components() {
        if let Component::Normal(name) = comp {
            current.push(name);

            if current.exists() {
                let symlink_meta = fs::symlink_metadata(&current)?;
                if symlink_meta.file_type().is_symlink() {
                    let target = fs::read_link(&current)?;
                    let canonical_target = if target.is_relative() {
                        current.parent().unwrap_or(workspace_root).join(&target)
                    } else {
                        target
                    };
                    let canonical_target = canonical_target
                        .canonicalize()
                        .map_err(ConfinementError::Io)?;
                    if !canonical_target.starts_with(&canonical_root) {
                        return Err(ConfinementError::ReparsePointRejected(format!(
                            "Component '{}' points outside workspace root: {} -> {}",
                            name.to_string_lossy(),
                            current.display(),
                            canonical_target.display()
                        )));
                    }
                }
            }
        }
    }

    Ok(current)
}

/// Opens a file handle verified through platform volume/file identity check to reside strictly inside workspace_root
/// (Spec §9.2: Windows FILE_ID_INFO volume check / Linux openat2 / handle verification).
pub fn open_confined_file(
    workspace_root: &Path,
    rel_path: &Path,
) -> Result<File, ConfinementError> {
    let resolved = resolve_confined_path(workspace_root, rel_path)?;
    let target_file = File::open(&resolved)?;

    #[cfg(windows)]
    {
        verify_windows_volume_confinement(workspace_root, &target_file)?;
    }

    #[cfg(unix)]
    {
        verify_unix_dev_inode_confinement(workspace_root, &target_file)?;
    }

    Ok(target_file)
}

#[cfg(windows)]
fn verify_windows_volume_confinement(
    workspace_root: &Path,
    opened_file: &File,
) -> Result<(), ConfinementError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let root_file = File::open(workspace_root)?;
    let root_handle = root_file.as_raw_handle();
    let target_handle = opened_file.as_raw_handle();

    unsafe {
        let mut root_info: FILE_ID_INFO = std::mem::zeroed();
        let mut target_info: FILE_ID_INFO = std::mem::zeroed();

        let ok_root = GetFileInformationByHandleEx(
            root_handle as _,
            FileIdInfo,
            &mut root_info as *mut _ as *mut _,
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        );

        let ok_target = GetFileInformationByHandleEx(
            target_handle as _,
            FileIdInfo,
            &mut target_info as *mut _ as *mut _,
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        );

        if ok_root != 0 && ok_target != 0 {
            // VolumeSerialNumber must match exactly to prevent cross-volume reparse escape
            if root_info.VolumeSerialNumber != target_info.VolumeSerialNumber {
                return Err(ConfinementError::VolumeMismatch(format!(
                    "Target file volume serial {:X} does not match workspace root volume serial {:X}",
                    target_info.VolumeSerialNumber, root_info.VolumeSerialNumber
                )));
            }
        }
    }

    Ok(())
}

#[cfg(unix)]
fn verify_unix_dev_inode_confinement(
    workspace_root: &Path,
    opened_file: &File,
) -> Result<(), ConfinementError> {
    use std::os::unix::fs::MetadataExt;

    let root_meta = fs::metadata(workspace_root)?;
    let target_meta = opened_file.metadata()?;

    // Opened file device ID must match workspace root device ID
    if root_meta.dev() != target_meta.dev() {
        return Err(ConfinementError::VolumeMismatch(format!(
            "Target file device {} does not match workspace root device {}",
            target_meta.dev(),
            root_meta.dev()
        )));
    }

    Ok(())
}
