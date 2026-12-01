use std::fs;
use std::path::Path;
use thiserror::Error;

/// Observed identity of a publish target before mutation (Spec §17).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ObservedTargetIdentity {
    pub volume_id: Option<String>,
    pub file_id: Option<String>,
    pub content_hash: Option<String>,
    pub existed: bool,
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

/// Observes target existence, content hash, and (best-effort) volume/file identity.
pub fn observe_target_identity(path: &Path) -> Result<ObservedTargetIdentity, PlatformError> {
    if !path.exists() {
        return Ok(ObservedTargetIdentity {
            existed: false,
            ..Default::default()
        });
    }

    let bytes = fs::read(path)?;
    let content_hash = Some(sha256_hex(&bytes));

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path)?;
        let volume_id = Some(meta.dev().to_string());
        let file_id = Some(format!("{}:{}", meta.dev(), meta.ino()));
        return Ok(ObservedTargetIdentity {
            volume_id,
            file_id,
            content_hash,
            existed: true,
        });
    }

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
        };

        let file = fs::File::open(path)?;
        let handle = file.as_raw_handle() as HANDLE;
        let mut info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                &mut info as *mut _ as *mut _,
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if ok != 0 {
            let volume_id = Some(format!("{:016x}", info.VolumeSerialNumber));
            let file_id = Some(hex::encode(info.FileId.Identifier));
            return Ok(ObservedTargetIdentity {
                volume_id,
                file_id,
                content_hash,
                existed: true,
            });
        }
        // Fall through to hash-only if handle query fails
        Ok(ObservedTargetIdentity {
            volume_id: None,
            file_id: None,
            content_hash,
            existed: true,
        })
    }

    #[cfg(not(any(unix, windows)))]
    {
        Ok(ObservedTargetIdentity {
            volume_id: None,
            file_id: None,
            content_hash,
            existed: true,
        })
    }
}

/// Reopens target/backup/temp after a failed replacement and records which of them still exist.
fn probe_replace_artifacts(target: &Path, replacement: &Path, backup: Option<&Path>) -> String {
    let t = if target.exists() {
        "target=present"
    } else {
        "target=absent"
    };
    let r = if replacement.exists() {
        "temp=present"
    } else {
        "temp=absent"
    };
    let b = match backup {
        Some(p) if p.exists() => "backup=present",
        Some(_) => "backup=absent",
        None => "backup=none",
    };
    format!("{t},{r},{b}")
}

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
                // Spec §17.1: a Windows replacement error MAY have changed state.
                // Reopen and classify target/backup/temp before declaring uncertainty.
                let observed = probe_replace_artifacts(target, replacement, backup);
                return Err(PlatformError::ReplacementFailed(format!(
                    "ReplaceFileW failed on target: {err}. Observed: {observed}. \
                     APPLY_RESULT_UNCERTAIN"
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
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }

    Ok(())
}
