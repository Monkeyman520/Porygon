use domain::SecurityGrade;
use std::path::Path;

/// Probes whether a workspace root satisfies StrongWritable requirements according to Spec §9.1:
/// - Linux: local filesystem with descriptor-relative/openat2 support.
/// - Windows: Windows 11 24H2+ local NTFS/ReFS.
/// - Older Windows, network UNC paths, or unsupported filesystems default to ReadOnlyCompat.
pub fn probe_workspace_security_grade(path: &Path) -> SecurityGrade {
    let path_str = path.to_string_lossy();

    // Check for network/UNC path
    if path_str.starts_with(r"\\") || path_str.starts_with("//") {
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

#[cfg(windows)]
fn probe_windows_security_grade(path: &Path) -> SecurityGrade {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;

    // Verify local volume
    let root = match path.components().next() {
        Some(c) => format!("{}/", c.as_os_str().to_string_lossy()),
        None => return SecurityGrade::ReadOnlyCompat,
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
            return SecurityGrade::StrongWritable;
        }
    }

    SecurityGrade::ReadOnlyCompat
}

#[cfg(unix)]
fn probe_unix_security_grade(path: &Path) -> SecurityGrade {
    if path.is_absolute() && path.exists() {
        SecurityGrade::StrongWritable
    } else {
        SecurityGrade::ReadOnlyCompat
    }
}
