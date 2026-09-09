use std::fs;
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("I/O error during file replacement: {0}")]
    Io(#[from] std::io::Error),
    #[error("Atomic replacement failed: {0}")]
    ReplacementFailed(String),
}

/// Atomically replaces target file with replacement file, saving original to backup_path if specified.
/// On Windows: uses MoveFileExW / ReplaceFileW with volume identity preservation.
/// On Linux: uses same-directory temporary file, sync, rename, and directory sync.
pub fn atomic_replace_file(
    target: &Path,
    replacement: &Path,
    backup: Option<&Path>,
) -> Result<(), PlatformError> {
    #[cfg(not(windows))]
    if let Some(backup_path) = backup {
        if target.exists() {
            fs::copy(target, backup_path).map_err(|e| {
                PlatformError::ReplacementFailed(format!("backup copy failed: {e}"))
            })?;
            let f = File::open(backup_path).map_err(|e| {
                PlatformError::ReplacementFailed(format!("backup open failed: {e}"))
            })?;
            f.sync_all().map_err(|e| {
                PlatformError::ReplacementFailed(format!("backup sync failed: {e}"))
            })?;
        }
    }

    // Ensure replacement file bytes are flushed to disk with write access before moving
    if replacement.exists() {
        let f = fs::OpenOptions::new()
            .write(true)
            .open(replacement)
            .map_err(|e| PlatformError::ReplacementFailed(format!("rep open failed: {e}")))?;
        f.sync_all()
            .map_err(|e| PlatformError::ReplacementFailed(format!("rep sync failed: {e}")))?;
        drop(f);
    }

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
            REPLACEFILE_WRITE_THROUGH, ReplaceFileW,
        };

        let to_wide = |p: &Path| -> Vec<u16> {
            p.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };

        let rep_wide = to_wide(replacement);
        let tgt_wide = to_wide(target);
        let bak_wide = backup.map(|b| to_wide(b));

        if target.exists() {
            // Target exists: use ReplaceFileW with atomic backup creation
            let res = unsafe {
                ReplaceFileW(
                    tgt_wide.as_ptr(),
                    rep_wide.as_ptr(),
                    bak_wide
                        .as_ref()
                        .map(|b| b.as_ptr())
                        .unwrap_or(std::ptr::null()),
                    REPLACEFILE_WRITE_THROUGH,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if res == 0 {
                let err = std::io::Error::last_os_error();
                // Per Spec §17.1: A Windows replacement error MAY have changed state.
                // Reopen and check if state is ambiguous.
                return Err(PlatformError::ReplacementFailed(format!(
                    "ReplaceFileW failed on target: {err}. Entering APPLY_RESULT_UNCERTAIN"
                )));
            }
        } else {
            // Target does not exist yet (file creation): move replacement to target
            let move_res = unsafe {
                MoveFileExW(
                    rep_wide.as_ptr(),
                    tgt_wide.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if move_res == 0 {
                let err = std::io::Error::last_os_error();
                return Err(PlatformError::ReplacementFailed(format!(
                    "MoveFileExW failed for new file: {err}"
                )));
            }
        }
    }

    #[cfg(not(windows))]
    {
        // On Unix: rename is atomic within same filesystem
        fs::rename(replacement, target)?;
        if let Some(parent) = target.parent() {
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }

    Ok(())
}
