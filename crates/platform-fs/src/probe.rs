use domain::SecurityGrade;
use std::path::Path;

/// Probes whether a workspace root satisfies StrongWritable requirements according to Spec §9.1:
/// - Linux: local filesystem with descriptor-relative/openat2 support.
/// - Windows: Windows 11 24H2+ local NTFS/ReFS.
/// - Older Windows, network UNC paths, or unsupported filesystems default to ReadOnlyCompat.
pub fn probe_workspace_security_grade(path: &Path) -> SecurityGrade {
    let path_str = path.to_string_lossy();

    // Check for network/UNC path
    if (path_str.starts_with(r"\\") || path_str.starts_with("//")) && !path_str.starts_with(r"\\?\")
    {
        return SecurityGrade::ReadOnlyCompat;
    }

    #[cfg(windows)]
    {
        probe_windows_security_grade(path)
    }

    #[cfg(unix)]
    {
        probe_unix_security_grade(path)
    }

    #[cfg(not(any(windows, unix)))]
    {
        SecurityGrade::ReadOnlyCompat
    }
}

/// Obtains the authentic hardware/filesystem volume identity string (Spec §9).
pub fn probe_volume_identity(path: &Path) -> std::io::Result<String> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandleEx, OPEN_EXISTING,
        };

        let wide_path: Vec<u16> = OsStr::new(path.as_os_str())
            .encode_wide()
            .chain(Some(0))
            .collect();

        let handle = unsafe {
            CreateFileW(
                wide_path.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };

        if handle != INVALID_HANDLE_VALUE {
            unsafe {
                let mut info: FILE_ID_INFO = std::mem::zeroed();
                let ok = GetFileInformationByHandleEx(
                    handle,
                    FileIdInfo,
                    &mut info as *mut _ as *mut _,
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                );
                CloseHandle(handle);

                if ok != 0 {
                    return Ok(format!("vol-{:016X}", info.VolumeSerialNumber));
                }
            }
        }

        Err(std::io::Error::last_os_error())
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path)?;
        Ok(format!("dev-{}", meta.dev()))
    }

    #[cfg(not(any(windows, unix)))]
    {
        Ok("vol-default".to_string())
    }
}

/// Returns the volume filesystem name (e.g. "NTFS", "ReFS") for the volume containing `path`.
#[cfg(windows)]
pub fn probe_volume_fs_type(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};

    let abs = path.canonicalize().ok()?;
    let abs_wide: Vec<u16> = abs
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut vol_root = vec![0u16; 32768];
    let ok = unsafe {
        GetVolumePathNameW(
            abs_wide.as_ptr(),
            vol_root.as_mut_ptr(),
            vol_root.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }

    let mut fs_name = [0u16; 261];
    let ok = unsafe {
        GetVolumeInformationW(
            vol_root.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = fs_name
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(fs_name.len());
    Some(String::from_utf16_lossy(&fs_name[..len]))
}

#[cfg(not(windows))]
pub fn probe_volume_fs_type(_path: &Path) -> Option<String> {
    None
}

#[cfg(windows)]
/// Returns the filesystem name (e.g. "NTFS", "ReFS") for the volume containing `path`.
pub fn probe_volume_fs_name(path: &Path) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;

    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let path_str = canonical.to_string_lossy();
    let root = if let Some(trimmed) = path_str.strip_prefix(r"\\?\") {
        if let Some(colon) = trimmed.find(':') {
            format!("{}:\\", &trimmed[..colon])
        } else {
            return None;
        }
    } else if let Some(colon) = path_str.find(':') {
        format!("{}:\\", &path_str[..colon])
    } else {
        return None;
    };
    let root_wide: Vec<u16> = OsStr::new(&root).encode_wide().chain(Some(0)).collect();
    let mut fs_name = [0u16; 256];
    let ok = unsafe {
        GetVolumeInformationW(
            root_wide.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let name_len = fs_name
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(fs_name.len());
    Some(String::from_utf16_lossy(&fs_name[..name_len]))
}

#[cfg(windows)]
fn probe_windows_security_grade(path: &Path) -> SecurityGrade {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;

    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let path_str = canonical.to_string_lossy();

    // Parse root volume e.g. "C:\"
    let root = if let Some(trimmed) = path_str.strip_prefix(r"\\?\") {
        if let Some(colon) = trimmed.find(':') {
            format!("{}:\\", &trimmed[..colon])
        } else {
            return SecurityGrade::ReadOnlyCompat;
        }
    } else if let Some(colon) = path_str.find(':') {
        format!("{}:\\", &path_str[..colon])
    } else {
        return SecurityGrade::ReadOnlyCompat;
    };

    let root_wide: Vec<u16> = OsStr::new(&root).encode_wide().chain(Some(0)).collect();

    let mut fs_name = [0u16; 256];
    let ok = unsafe {
        GetVolumeInformationW(
            root_wide.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };

    if ok != 0 {
        let name_len = fs_name
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(fs_name.len());
        let fs_type = String::from_utf16_lossy(&fs_name[..name_len]);
        if fs_type == "NTFS" || fs_type == "ReFS" {
            // Real dynamic capability probe on the target volume (Spec §9.1):
            // 1. Test isolated sub-directory creation and NtCreateFile parent-relative opening + content reading.
            if let Ok(temp_sub) = tempfile::Builder::new()
                .prefix(".porygon_probe_")
                .tempdir_in(path)
            {
                let probe_file = temp_sub.path().join("probe.bin");
                let probe_bytes = b"porygon-handle-probe-verification-bytes";
                if std::fs::write(&probe_file, probe_bytes).is_ok()
                    && let Ok(rel_probe) = probe_file.strip_prefix(path)
                    && let Ok(mut opened) = crate::open_confined_file(path, rel_probe)
                {
                    use std::io::Read;
                    let mut read_buf = Vec::new();
                    if opened.read_to_end(&mut read_buf).is_ok() && read_buf == probe_bytes {
                        // 2. Mandatory negative probe: verify that intermediate reparse points / symlinks
                        // are strictly rejected by the parent-handle relative traversal per Spec §9.2.
                        // If current process cannot create symlinks to test reparse rejection, fail-closed to ReadOnlyCompat.
                        let link_sub = temp_sub.path().join("probe_link");
                        match std::os::windows::fs::symlink_dir(temp_sub.path(), &link_sub) {
                            Ok(_) => {
                                let neg_rel = link_sub.join("probe.bin");
                                if let Ok(rel_neg) = neg_rel.strip_prefix(path)
                                    && crate::open_confined_file(path, rel_neg).is_ok()
                                {
                                    // Reparse defense violated! Fail-closed to ReadOnlyCompat
                                    return SecurityGrade::ReadOnlyCompat;
                                }
                                return SecurityGrade::StrongWritable;
                            }
                            Err(_) => {
                                // Cannot prove reparse rejection capability in unprivileged Windows token; fail-closed per Spec §2, §9.1
                                return SecurityGrade::ReadOnlyCompat;
                            }
                        }
                    }
                }
            }
        }
    }
    SecurityGrade::ReadOnlyCompat
}

#[cfg(unix)]
fn probe_unix_security_grade(path: &Path) -> SecurityGrade {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    if !path.is_absolute() || !path.exists() {
        return SecurityGrade::ReadOnlyCompat;
    }

    // 1. Filesystem type probe via statfs/statvfs: reject network filesystems (NFS, SMB, CIFS, FUSE)
    let c_path = match CString::new(path.as_os_str().as_bytes()) {
        Ok(c) => c,
        Err(_) => return SecurityGrade::ReadOnlyCompat,
    };

    #[cfg(target_os = "linux")]
    {
        unsafe {
            let mut statfs_buf: libc::statfs = std::mem::zeroed();
            if libc::statfs(c_path.as_ptr(), &mut statfs_buf) != 0 {
                return SecurityGrade::ReadOnlyCompat;
            }

            // Known network filesystem magic constants:
            // NFS_SUPER_MAGIC = 0x6969
            // CIFS_MAGIC_NUMBER = 0xFF534D42
            // SMB_SUPER_MAGIC = 0x517B
            // FUSE_SUPER_MAGIC = 0x65735546
            let f_type = statfs_buf.f_type as u64;
            if f_type == 0x6969 || f_type == 0xFF534D42 || f_type == 0x517B || f_type == 0x65735546
            {
                return SecurityGrade::ReadOnlyCompat;
            }

            // Supported local filesystems with robust confinement guarantees:
            // EXT4_SUPER_MAGIC = 0xEF53
            // BTRFS_SUPER_MAGIC = 0x9123683E
            // XFS_SUPER_MAGIC = 0x58465342
            // TMPFS_MAGIC = 0x01021994
            let is_supported_local = f_type == 0xEF53
                || f_type == 0x9123683E
                || f_type == 0x58465342
                || f_type == 0x01021994;
            if !is_supported_local {
                return SecurityGrade::ReadOnlyCompat;
            }
            // Check openat2 syscall number using libc::SYS_openat2 if available or standard architecture syscall number
            #[cfg(target_arch = "x86_64")]
            let sys_openat2 = 437;
            #[cfg(target_arch = "aarch64")]
            let sys_openat2 = 437;
            #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
            let sys_openat2 = -1;

            if sys_openat2 < 0 {
                return SecurityGrade::ReadOnlyCompat;
            }

            let ret = libc::syscall(
                sys_openat2,
                -1,
                std::ptr::null::<libc::c_char>(),
                std::ptr::null::<libc::c_void>(),
                0usize,
            );
            if ret == -1 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ENOSYS) {
                    return SecurityGrade::ReadOnlyCompat;
                }
            }
            SecurityGrade::StrongWritable
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        // Non-Linux Unix systems do not have openat2 descriptor confinement in v1.0, fail-closed to ReadOnlyCompat
        SecurityGrade::ReadOnlyCompat
    }
}
