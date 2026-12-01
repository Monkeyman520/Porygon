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
    #[error("Failed to build current-user security descriptor: {0}")]
    SecurityDescriptor(String),
}

/// Owns a self-relative SECURITY_DESCRIPTOR + ACL granting access only to the current user.
struct CurrentUserSecurity {
    descriptor: Vec<u8>,
    #[allow(dead_code)]
    acl: Vec<u8>,
}

impl CurrentUserSecurity {
    fn build() -> Result<Self, WindowsPipeError> {
        use windows_sys::Win32::Foundation::CloseHandle as CloseH;
        use windows_sys::Win32::Security::{
            ACL_REVISION, AddAccessAllowedAce, GetLengthSid, GetTokenInformation, InitializeAcl,
            InitializeSecurityDescriptor, SetSecurityDescriptorDacl, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        };
        use windows_sys::Win32::System::SystemServices::SECURITY_DESCRIPTOR_REVISION;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(WindowsPipeError::SecurityDescriptor(
                    "OpenProcessToken failed".into(),
                ));
            }
            let mut needed: u32 = 0;
            let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
            let mut user_buf = vec![0u8; needed as usize];
            let ok = GetTokenInformation(
                token,
                TokenUser,
                user_buf.as_mut_ptr() as *mut _,
                needed,
                &mut needed,
            );
            CloseH(token);
            if ok == 0 {
                return Err(WindowsPipeError::SecurityDescriptor(
                    "GetTokenInformation failed".into(),
                ));
            }
            let user = &*(user_buf.as_ptr() as *const TOKEN_USER);
            let sid = user.User.Sid;
            let sid_len = GetLengthSid(sid);

            let acl_size = (8 + 8 + sid_len as u32 + 3) & !3;
            let mut acl = vec![0u8; acl_size as usize];
            if InitializeAcl(acl.as_mut_ptr() as *mut _, acl_size, ACL_REVISION) == 0 {
                return Err(WindowsPipeError::SecurityDescriptor(
                    "InitializeAcl failed".into(),
                ));
            }
            let access = FILE_GENERIC_READ | FILE_GENERIC_WRITE | 0x0010_0000;
            if AddAccessAllowedAce(acl.as_mut_ptr() as *mut _, ACL_REVISION, access, sid) == 0 {
                return Err(WindowsPipeError::SecurityDescriptor(
                    "AddAccessAllowedAce failed".into(),
                ));
            }

            // SECURITY_DESCRIPTOR is an opaque structure; allocate generously.
            let mut descriptor = vec![0u8; 64];
            let sd_ptr = descriptor.as_mut_ptr() as *mut std::ffi::c_void;
            if InitializeSecurityDescriptor(sd_ptr, SECURITY_DESCRIPTOR_REVISION) == 0 {
                return Err(WindowsPipeError::SecurityDescriptor(
                    "InitializeSecurityDescriptor failed".into(),
                ));
            }
            if SetSecurityDescriptorDacl(sd_ptr, 1, acl.as_mut_ptr() as *mut _, 0) == 0 {
                return Err(WindowsPipeError::SecurityDescriptor(
                    "SetSecurityDescriptorDacl failed".into(),
                ));
            }

            Ok(Self { descriptor, acl })
        }
    }

    fn security_attributes(&mut self) -> windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
        windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>()
                as u32,
            lpSecurityDescriptor: self.descriptor.as_mut_ptr() as *mut _,
            bInheritHandle: 0,
        }
    }
}

/// Windows Named Pipe server with current-user DACL and client-token verification (Spec §20).
pub struct WindowsPipeServer {
    #[allow(dead_code)]
    pipe_name: String,
    handle: HANDLE,
    _security: Option<Box<CurrentUserSecurity>>,
}

impl WindowsPipeServer {
    pub fn new(pipe_name: &str) -> Result<Self, WindowsPipeError> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;

        let name_wide: Vec<u16> = OsStr::new(pipe_name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let open_mode = PIPE_ACCESS_DUPLEX;
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;

        let mut security = Box::new(CurrentUserSecurity::build()?);
        let mut sa = security.security_attributes();

        let handle = unsafe {
            CreateNamedPipeW(
                name_wide.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                &mut sa,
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
            _security: Some(security),
        })
    }

    pub fn accept(&self) -> Result<WindowsPipeStream, WindowsPipeError> {
        let connected = unsafe { ConnectNamedPipe(self.handle, std::ptr::null_mut()) };
        if connected == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(535) {
                return Err(WindowsPipeError::Io(err));
            }
        }

        let mut client_pid: u32 = 0;
        if unsafe { GetNamedPipeClientProcessId(self.handle, &mut client_pid) } == 0 {
            return Err(WindowsPipeError::ClientValidationFailed(format!(
                "Failed to get client PID: {}",
                io::Error::last_os_error()
            )));
        }

        let identity = client_token_identity(client_pid).unwrap_or_else(|_| PeerIdentity {
            pid: client_pid,
            user_identifier: "unverified".into(),
            is_same_user_logon: false,
            fingerprint: format!("unverified:{client_pid}"),
            identity_verified: false,
        });

        Ok(WindowsPipeStream {
            handle: self.handle,
            identity,
        })
    }
}

fn client_token_identity(client_pid: u32) -> Result<PeerIdentity, String> {
    use sha2::Digest;
    use windows_sys::Win32::Foundation::CloseHandle as CloseH;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, client_pid);
        if process.is_null() {
            return Err(format!("OpenProcess({client_pid}) failed"));
        }
        let mut token: HANDLE = std::ptr::null_mut();
        let ok = OpenProcessToken(process, TOKEN_QUERY, &mut token);
        CloseH(process);
        if ok == 0 {
            return Err("OpenProcessToken(client) failed".into());
        }

        let mut needed: u32 = 0;
        let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut _,
            needed,
            &mut needed,
        );
        CloseH(token);
        if ok == 0 {
            return Err("GetTokenInformation(client) failed".into());
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let sid_string = sid_to_string(user.User.Sid)?;

        let mut my_token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut my_token) == 0 {
            return Err("OpenProcessToken(self) failed".into());
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(my_token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        let mut my_buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            my_token,
            TokenUser,
            my_buf.as_mut_ptr() as *mut _,
            needed,
            &mut needed,
        );
        CloseH(my_token);
        if ok == 0 {
            return Err("GetTokenInformation(self) failed".into());
        }
        let my_user = &*(my_buf.as_ptr() as *const TOKEN_USER);
        let my_sid = sid_to_string(my_user.User.Sid)?;

        let mut hasher = sha2::Sha256::new();
        hasher.update(sid_string.as_bytes());
        Ok(PeerIdentity {
            pid: client_pid,
            user_identifier: sid_string.clone(),
            is_same_user_logon: sid_string == my_sid,
            fingerprint: hex::encode(hasher.finalize()),
            identity_verified: true,
        })
    }
}

fn sid_to_string(sid: *mut std::ffi::c_void) -> Result<String, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    unsafe {
        let mut wide: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut wide) == 0 || wide.is_null() {
            return Err("ConvertSidToStringSidW failed".into());
        }
        let mut len = 0usize;
        while *wide.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(wide, len));
        LocalFree(wide as *mut _);
        Ok(s)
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

pub struct WindowsPipeStream {
    handle: HANDLE,
    identity: PeerIdentity,
}

impl WindowsPipeStream {
    pub fn identity(&self) -> &PeerIdentity {
        &self.identity
    }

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

pub fn connect_named_pipe(pipe_name: &str) -> io::Result<std::fs::File> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

    let name_wide: Vec<u16> = OsStr::new(pipe_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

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
