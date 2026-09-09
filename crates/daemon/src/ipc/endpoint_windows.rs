use crate::ipc::auth::PeerIdentity;
use std::io::{self, Read, Write};
use std::os::windows::io::FromRawHandle;
use thiserror::Error;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_GENERIC_READ, FILE_GENERIC_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
#[derive(Debug, Error)]
pub enum WindowsPipeError {
    #[error("I/O error on Windows Named Pipe: {0}")]
    Io(#[from] io::Error),
    #[error("Failed to create named pipe {name}: OS error {os_error}")]
    CreateFailed { name: String, os_error: u32 },
    #[error("Client process validation failed: {0}")]
    ClientValidationFailed(String),
}

/// Windows Named Pipe server endpoint enforcing local connection security (Spec §20).
/// Flags: `PIPE_REJECT_REMOTE_CLIENTS` (blocks all network calls).
pub struct WindowsPipeServer {
    #[allow(dead_code)]
    pipe_name: String,
    handle: HANDLE,
}
impl WindowsPipeServer {
    pub fn new(pipe_name: &str) -> Result<Self, WindowsPipeError> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;

        let name_wide: Vec<u16> = OsStr::new(pipe_name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // Enforce PIPE_ACCESS_DUPLEX and PIPE_REJECT_REMOTE_CLIENTS
        let open_mode = PIPE_ACCESS_DUPLEX;
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;

        let handle = unsafe {
            CreateNamedPipeW(
                name_wide.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                std::ptr::null_mut(),
            )
        };

        if handle == INVALID_HANDLE_VALUE {
            let err = io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
            return Err(WindowsPipeError::CreateFailed {
                name: pipe_name.to_string(),
                os_error: err,
            });
        }

        Ok(Self {
            pipe_name: pipe_name.to_string(),
            handle,
        })
    }

    /// Waits synchronously for an incoming connection from a client.
    pub fn accept(&self) -> Result<WindowsPipeStream, WindowsPipeError> {
        let connected = unsafe { ConnectNamedPipe(self.handle, std::ptr::null_mut()) };
        if connected == 0 {
            let err = io::Error::last_os_error();
            // ERROR_PIPE_CONNECTED (535) is expected when client already connected between create and connect
            if err.raw_os_error() != Some(535) {
                return Err(WindowsPipeError::Io(err));
            }
        }

        // Query client process ID
        let mut client_pid: u32 = 0;
        let pid_res = unsafe { GetNamedPipeClientProcessId(self.handle, &mut client_pid) };
        if pid_res == 0 {
            let err = io::Error::last_os_error();
            return Err(WindowsPipeError::ClientValidationFailed(format!(
                "Failed to get client PID: {err}"
            )));
        }

        let identity = PeerIdentity {
            pid: client_pid,
            user_identifier: "current_user_session".to_string(),
            is_same_user_logon: true,
        };

        Ok(WindowsPipeStream {
            handle: self.handle,
            identity,
        })
    }
}

impl Drop for WindowsPipeServer {
    fn drop(&mut self) {
        unsafe {
            if self.handle != INVALID_HANDLE_VALUE {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Active duplex connection stream on a Windows Named Pipe.
pub struct WindowsPipeStream {
    handle: HANDLE,
    identity: PeerIdentity,
}

impl WindowsPipeStream {
    pub fn identity(&self) -> &PeerIdentity {
        &self.identity
    }

    /// Disconnects the client from this pipe instance so it can listen again.
    pub fn disconnect(&mut self) {
        unsafe {
            let _ = DisconnectNamedPipe(self.handle);
        }
    }
}

impl Read for WindowsPipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use windows_sys::Win32::Storage::FileSystem::ReadFile;
        let mut bytes_read: u32 = 0;
        let res = unsafe {
            ReadFile(
                self.handle,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut bytes_read,
                std::ptr::null_mut(),
            )
        };

        if res == 0 {
            let err = io::Error::last_os_error();
            // ERROR_BROKEN_PIPE (109) means client disconnected cleanly
            if err.raw_os_error() == Some(109) {
                return Ok(0);
            }
            return Err(err);
        }

        Ok(bytes_read as usize)
    }
}

impl Write for WindowsPipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use windows_sys::Win32::Storage::FileSystem::WriteFile;
        let mut bytes_written: u32 = 0;
        let res = unsafe {
            WriteFile(
                self.handle,
                buf.as_ptr() as *const _,
                buf.len() as u32,
                &mut bytes_written,
                std::ptr::null_mut(),
            )
        };

        if res == 0 {
            return Err(io::Error::last_os_error());
        }

        Ok(bytes_written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::FlushFileBuffers;
        let res = unsafe { FlushFileBuffers(self.handle) };
        if res == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Connects a client to a local Windows named pipe.
pub fn connect_named_pipe(pipe_name: &str) -> io::Result<std::fs::File> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

    let name_wide: Vec<u16> = OsStr::new(pipe_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // Loop with bounded retry for ERROR_PIPE_BUSY (code 231)
    let start = std::time::Instant::now();
    let timeout = std::time::Duration::from_secs(5);

    loop {
        let handle = unsafe {
            CreateFileW(
                name_wide.as_ptr(),
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };

        if handle != INVALID_HANDLE_VALUE {
            return unsafe { Ok(std::fs::File::from_raw_handle(handle as _)) };
        }

        let err = io::Error::last_os_error();
        // 231 = ERROR_PIPE_BUSY, 2 = ERROR_FILE_NOT_FOUND (briefly while re-listening)
        let raw_err = err.raw_os_error().unwrap_or(0);
        if (raw_err == 231 || raw_err == 2) && start.elapsed() < timeout {
            unsafe {
                WaitNamedPipeW(name_wide.as_ptr(), 100);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            continue;
        }

        return Err(err);
    }
}
