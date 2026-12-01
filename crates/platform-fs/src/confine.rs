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
    #[error("Security failure: could not obtain verified handle information: {0}")]
    VerificationFailed(String),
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
            Component::Normal(name) => {
                let name_str = name.to_string_lossy();
                // Reject NTFS alternate data streams and reserved device names (Spec §9.2).
                #[cfg(windows)]
                {
                    if name_str.contains(':') {
                        return Err(ConfinementError::PathEscape(format!(
                            "Alternate data stream or colon in path component rejected: {name_str}"
                        )));
                    }
                    let base = name_str
                        .split('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_uppercase();
                    const RESERVED: &[&str] = &[
                        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6",
                        "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
                        "LPT7", "LPT8", "LPT9",
                    ];
                    if RESERVED.contains(&base.as_str()) {
                        return Err(ConfinementError::PathEscape(format!(
                            "Reserved device name rejected: {name_str}"
                        )));
                    }
                }
                let _ = &name_str;
            }
            Component::CurDir => {}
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
                            "Component '{}' is a symlink pointing outside workspace root: {} -> {}",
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
    // 1. Initial defensive path component walk
    let resolved = resolve_confined_path(workspace_root, rel_path)?;

    #[cfg(target_os = "linux")]
    {
        open_confined_file_linux(workspace_root, rel_path, &resolved)
    }

    #[cfg(windows)]
    {
        open_confined_file_windows(workspace_root, rel_path, &resolved)
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Err(ConfinementError::VerificationFailed(
            "Platform does not support OS-enforced descriptor/handle confinement; fail-closed per Spec §2".to_string()
        ))
    }
}

#[cfg(windows)]
fn open_confined_file_windows(
    workspace_root: &Path,
    rel_path: &Path,
    _resolved_path: &Path,
) -> Result<File, ConfinementError> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Component;
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, UNICODE_STRING};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo,
        GetFileInformationByHandleEx, OPEN_EXISTING,
    };

    // NT Native Definitions for handle-relative open
    type NtCreateFileFn = unsafe extern "system" fn(
        file_handle: *mut HANDLE,
        desired_access: u32,
        object_attributes: *const OBJECT_ATTRIBUTES,
        io_status_block: *mut IO_STATUS_BLOCK,
        allocation_size: *const i64,
        file_attributes: u32,
        share_access: u32,
        create_disposition: u32,
        create_options: u32,
        ea_buffer: *const std::ffi::c_void,
        ea_length: u32,
    ) -> i32;

    #[repr(C)]
    struct OBJECT_ATTRIBUTES {
        length: u32,
        root_directory: HANDLE,
        object_name: *const UNICODE_STRING,
        attributes: u32,
        security_descriptor: *const std::ffi::c_void,
        security_quality_of_service: *const std::ffi::c_void,
    }

    #[repr(C)]
    struct IO_STATUS_BLOCK {
        status: i32,
        information: usize,
    }

    const OBJ_CASE_INSENSITIVE: u32 = 0x00000040;
    const FILE_OPEN: u32 = 0x00000001;
    const FILE_OPEN_REPARSE_POINT_OPT: u32 = 0x00200000;
    const FILE_NON_DIRECTORY_FILE: u32 = 0x00000040;
    const FILE_DIRECTORY_FILE: u32 = 0x00000001;
    const SYNCHRONIZE: u32 = 0x00100000;
    const FILE_GENERIC_READ_NT: u32 = 0x00120089 | SYNCHRONIZE;
    const FILE_READ_ATTRIBUTES_NT: u32 = 0x00000080 | SYNCHRONIZE;
    const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x00000020;
    const FILE_SHARE_READ_NT: u32 = 0x00000001;
    const FILE_SHARE_WRITE_NT: u32 = 0x00000002;

    // Dynamically resolve NtCreateFile from ntdll.dll
    let ntdll = unsafe {
        windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(windows_sys::w!("ntdll.dll"))
    };
    if ntdll.is_null() {
        return Err(ConfinementError::VerificationFailed(
            "Could not obtain ntdll.dll handle for NtCreateFile root-relative traversal; fail-closed per Spec §2".to_string(),
        ));
    }

    let nt_create_file_addr = unsafe {
        windows_sys::Win32::System::LibraryLoader::GetProcAddress(
            ntdll,
            c"NtCreateFile".as_ptr() as *const u8,
        )
    };
    let nt_create_file: NtCreateFileFn = match nt_create_file_addr {
        Some(addr) => unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, NtCreateFileFn>(addr)
        },
        None => {
            return Err(ConfinementError::VerificationFailed(
                "NtCreateFile symbol missing in ntdll; fail-closed per Spec §2".to_string(),
            ));
        }
    };

    // 1. Open the trusted root directory handle with FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    let wide_root: Vec<u16> = OsStr::new(workspace_root.as_os_str())
        .encode_wide()
        .chain(Some(0))
        .collect();

    let root_handle = unsafe {
        CreateFileW(
            wide_root.as_ptr(),
            0, // query metadata
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };

    if root_handle == INVALID_HANDLE_VALUE {
        return Err(ConfinementError::VerificationFailed(format!(
            "Failed to open workspace root directory handle: os error {}",
            std::io::Error::last_os_error()
        )));
    }
    let _scoped_root = ScopedHandle(root_handle);

    let mut root_info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    let ok_root = unsafe {
        GetFileInformationByHandleEx(
            root_handle,
            FileIdInfo,
            &mut root_info as *mut _ as *mut _,
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok_root == 0 {
        return Err(ConfinementError::VerificationFailed(format!(
            "Failed to query root FILE_ID_INFO: os error {}",
            std::io::Error::last_os_error()
        )));
    }

    // 2. Step component-by-component using NtCreateFile with OBJECT_ATTRIBUTES.RootDirectory pointing
    // directly to parent handle, completely immune to path-redirection and intermediate reparse races (Spec §9.2, KTD6)
    let mut current_parent = root_handle;
    let mut handles_stack: Vec<ScopedHandle> = Vec::new();

    let components: Vec<_> = rel_path.components().collect();
    if components.is_empty() {
        return Err(ConfinementError::NotFound(
            "Empty relative path".to_string(),
        ));
    }

    for (idx, comp) in components.iter().enumerate() {
        let name = match comp {
            Component::Normal(n) => n,
            _ => {
                return Err(ConfinementError::PathEscape(format!(
                    "Invalid component in relative path: {:?}",
                    comp
                )));
            }
        };

        let is_last = idx == components.len() - 1;

        let wide_name: Vec<u16> = OsStr::new(name).encode_wide().collect();

        let uni_name = UNICODE_STRING {
            Length: (wide_name.len() * 2) as u16,
            MaximumLength: (wide_name.len() * 2) as u16,
            Buffer: wide_name.as_ptr() as *mut _,
        };

        let obj_attrs = OBJECT_ATTRIBUTES {
            length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            root_directory: current_parent,
            object_name: &uni_name,
            attributes: OBJ_CASE_INSENSITIVE,
            security_descriptor: std::ptr::null(),
            security_quality_of_service: std::ptr::null(),
        };

        let mut io_status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let mut child_handle: HANDLE = std::ptr::null_mut();

        let desired_access = if is_last {
            FILE_GENERIC_READ_NT
        } else {
            FILE_READ_ATTRIBUTES_NT
        };
        let create_options = if is_last {
            FILE_OPEN_REPARSE_POINT_OPT | FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT
        } else {
            FILE_OPEN_REPARSE_POINT_OPT | FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT
        };

        let status = unsafe {
            nt_create_file(
                &mut child_handle,
                desired_access,
                &obj_attrs,
                &mut io_status,
                std::ptr::null(),
                0,
                FILE_SHARE_READ_NT | FILE_SHARE_WRITE_NT,
                FILE_OPEN,
                create_options,
                std::ptr::null(),
                0,
            )
        };

        if status < 0 || child_handle.is_null() {
            let ustatus = status as u32;
            // STATUS_OBJECT_NAME_NOT_FOUND (0xC0000034) / STATUS_OBJECT_PATH_NOT_FOUND (0xC000003A)
            if ustatus == 0xC000_0034 || ustatus == 0xC000_003A {
                return Err(ConfinementError::NotFound(rel_path.display().to_string()));
            }
            return Err(ConfinementError::VerificationFailed(format!(
                "NtCreateFile parent-relative traversal failed for component '{}': NTSTATUS {:#X}",
                name.to_string_lossy(),
                ustatus
            )));
        }

        // Verify child handle FILE_ID_INFO to confirm volume match
        let mut child_info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        let ok_child = unsafe {
            GetFileInformationByHandleEx(
                child_handle,
                FileIdInfo,
                &mut child_info as *mut _ as *mut _,
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };

        if ok_child == 0 {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(child_handle) };
            return Err(ConfinementError::VerificationFailed(format!(
                "Failed to query child FILE_ID_INFO for '{}': os error {}",
                name.to_string_lossy(),
                std::io::Error::last_os_error()
            )));
        }

        if child_info.VolumeSerialNumber != root_info.VolumeSerialNumber {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(child_handle) };
            return Err(ConfinementError::VolumeMismatch(format!(
                "Component '{}' volume {:X} does not match root volume {:X}",
                name.to_string_lossy(),
                child_info.VolumeSerialNumber,
                root_info.VolumeSerialNumber
            )));
        }

        // Check attributes: intermediate and final objects opened with FILE_OPEN_REPARSE_POINT_OPT must not be reparse points
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut by_handle: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok_bh = unsafe { GetFileInformationByHandle(child_handle, &mut by_handle) };
        if ok_bh != 0 && (by_handle.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(child_handle) };
            return Err(ConfinementError::ReparsePointRejected(format!(
                "Component '{}' is a reparse point (junction/symlink); rejected per Spec §9.2",
                name.to_string_lossy()
            )));
        }

        if is_last {
            let target_file = unsafe { File::from_raw_handle(child_handle as _) };
            verify_windows_volume_confinement(workspace_root, &target_file)?;
            return Ok(target_file);
        } else {
            current_parent = child_handle;
            handles_stack.push(ScopedHandle(child_handle));
        }
    }

    Err(ConfinementError::NotFound(rel_path.display().to_string()))
}
#[cfg(target_os = "linux")]
fn open_confined_file_linux(
    workspace_root: &Path,
    rel_path: &Path,
    _resolved_path: &Path,
) -> Result<File, ConfinementError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::FromRawFd;

    // 1. Open workspace_root as directory file descriptor with O_PATH | O_DIRECTORY | O_CLOEXEC
    let root_c = CString::new(workspace_root.as_os_str().as_bytes())
        .map_err(|e| ConfinementError::VerificationFailed(e.to_string()))?;

    let dir_fd = unsafe {
        libc::open(
            root_c.as_ptr(),
            libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if dir_fd < 0 {
        return Err(ConfinementError::VerificationFailed(format!(
            "Failed to open workspace root directory fd: os error {}",
            std::io::Error::last_os_error()
        )));
    }

    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            unsafe { libc::close(self.0) };
        }
    }
    let _guard = FdGuard(dir_fd);

    // 2. Open file descriptor using openat2 with RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS
    let rel_c = CString::new(rel_path.as_os_str().as_bytes())
        .map_err(|e| ConfinementError::VerificationFailed(e.to_string()))?;

    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }

    const RESOLVE_NO_XDEV: u64 = 0x01;
    const RESOLVE_NO_MAGICLINKS: u64 = 0x02;
    const RESOLVE_NO_SYMLINKS: u64 = 0x04;
    const RESOLVE_BENEATH: u64 = 0x08;

    let how = OpenHow {
        flags: (libc::O_RDONLY | libc::O_CLOEXEC) as u64,
        mode: 0,
        resolve: RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS | RESOLVE_NO_XDEV | RESOLVE_NO_SYMLINKS,
    };

    #[cfg(target_arch = "x86_64")]
    let sys_openat2 = 437;
    #[cfg(target_arch = "aarch64")]
    let sys_openat2 = 437;
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let sys_openat2 = -1;

    if sys_openat2 < 0 {
        return Err(ConfinementError::VerificationFailed(
            "openat2 syscall unsupported on this architecture; fail-closed per Spec §2".to_string(),
        ));
    }

    let file_fd = unsafe {
        libc::syscall(
            sys_openat2,
            dir_fd,
            rel_c.as_ptr(),
            &how as *const _ as *const libc::c_void,
            std::mem::size_of::<OpenHow>(),
        )
    };

    if file_fd < 0 {
        let err = std::io::Error::last_os_error();
        return Err(ConfinementError::VerificationFailed(format!(
            "openat2 descriptor confinement failed for '{}': os error {}",
            rel_path.display(),
            err
        )));
    }

    let target_file = unsafe { File::from_raw_fd(file_fd as libc::c_int) };
    verify_unix_dev_inode_confinement(workspace_root, &target_file)?;
    Ok(target_file)
}

#[cfg(windows)]
struct ScopedHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for ScopedHandle {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(windows)]
fn verify_windows_volume_confinement(
    workspace_root: &Path,
    opened_file: &File,
) -> Result<(), ConfinementError> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileIdInfo, GetFileInformationByHandleEx, OPEN_EXISTING,
    };

    let target_handle = opened_file.as_raw_handle();

    // Open directory handle with FILE_FLAG_BACKUP_SEMANTICS
    let wide_root: Vec<u16> = OsStr::new(workspace_root.as_os_str())
        .encode_wide()
        .chain(Some(0))
        .collect();

    let raw_handle = unsafe {
        CreateFileW(
            wide_root.as_ptr(),
            0, // metadata query
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };

    if raw_handle == INVALID_HANDLE_VALUE {
        return Err(ConfinementError::VerificationFailed(format!(
            "Failed to open workspace root handle for confinement verification: os error {}",
            std::io::Error::last_os_error()
        )));
    }

    let _scoped_root = ScopedHandle(raw_handle);

    unsafe {
        let mut root_info: FILE_ID_INFO = std::mem::zeroed();
        let mut target_info: FILE_ID_INFO = std::mem::zeroed();

        let ok_root = GetFileInformationByHandleEx(
            raw_handle,
            FileIdInfo,
            &mut root_info as *mut _ as *mut _,
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        );

        if ok_root == 0 {
            return Err(ConfinementError::VerificationFailed(format!(
                "Failed to query root FILE_ID_INFO: os error {}",
                std::io::Error::last_os_error()
            )));
        }

        let ok_target = GetFileInformationByHandleEx(
            target_handle as _,
            FileIdInfo,
            &mut target_info as *mut _ as *mut _,
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        );

        if ok_target == 0 {
            return Err(ConfinementError::VerificationFailed(format!(
                "Failed to query target FILE_ID_INFO: os error {}",
                std::io::Error::last_os_error()
            )));
        }

        // VolumeSerialNumber must match exactly to prevent cross-volume reparse escape
        if root_info.VolumeSerialNumber != target_info.VolumeSerialNumber {
            return Err(ConfinementError::VolumeMismatch(format!(
                "Target file volume serial {:X} does not match workspace root volume serial {:X}",
                target_info.VolumeSerialNumber, root_info.VolumeSerialNumber
            )));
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
