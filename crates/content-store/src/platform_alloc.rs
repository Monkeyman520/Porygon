use std::fs::File;
use std::io;

/// Preallocates physical disk space for the file up to `len` bytes,
/// ensuring actual physical block commitment on the filesystem (Spec §19).
/// If the platform API fails, returns an explicit error rather than silently degrading to sparse allocation.
#[cfg(windows)]
pub fn preallocate_file(file: &File, len: u64) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ALLOCATION_INFO, FileAllocationInfo, SetFileInformationByHandle,
    };

    // First ensure logical file pointer can reach len
    file.set_len(len)?;

    let handle = file.as_raw_handle() as HANDLE;
    let alloc_info = FILE_ALLOCATION_INFO {
        AllocationSize: len as i64,
    };

    let res = unsafe {
        SetFileInformationByHandle(
            handle,
            FileAllocationInfo,
            &alloc_info as *const _ as *const _,
            std::mem::size_of::<FILE_ALLOCATION_INFO>() as u32,
        )
    };

    if res == 0 {
        return Err(io::Error::last_os_error());
    }

    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
pub fn preallocate_file(file: &File, len: u64) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;

    // First ensure file length
    file.set_len(len)?;

    let fd = file.as_raw_fd();
    let ret = unsafe { libc::posix_fallocate(fd, 0, len as libc::off_t) };
    if ret != 0 {
        return Err(io::Error::from_raw_os_error(ret));
    }

    file.sync_all()?;
    Ok(())
}

#[cfg(not(any(windows, unix)))]
pub fn preallocate_file(file: &File, len: u64) -> io::Result<()> {
    file.set_len(len)?;
    file.sync_all()?;
    Ok(())
}
