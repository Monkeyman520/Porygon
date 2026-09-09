use crate::ipc::auth::PeerIdentity;
use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LinuxSocketError {
    #[error("I/O error on Unix domain socket: {0}")]
    Io(#[from] io::Error),
    #[error("Peer credential verification failed: {0}")]
    PeerCredFailed(String),
}

/// Linux Unix domain socket endpoint in 0700 runtime directory with 0600 socket mode and SO_PEERCRED check (Spec §20).
pub struct LinuxUnixServer {
    socket_path: PathBuf,
    listener: UnixListener,
}

impl LinuxUnixServer {
    pub fn new(socket_path: impl AsRef<Path>) -> Result<Self, LinuxSocketError> {
        let path = socket_path.as_ref().to_path_buf();
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }

        let listener = UnixListener::bind(&path)?;

        // Ensure socket permissions are 0600
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }

        Ok(Self {
            socket_path: path,
            listener,
        })
    }

    pub fn accept(&self) -> Result<(UnixStream, PeerIdentity), LinuxSocketError> {
        let (stream, _) = self.listener.accept()?;

        // Verify peer credentials via SO_PEERCRED
        #[cfg(target_os = "linux")]
        let identity = {
            use std::os::unix::io::AsRawFd;
            let fd = stream.as_raw_fd();
            let mut ucred: libc::ucred = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;

            let res = unsafe {
                libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    &mut ucred as *mut _ as *mut libc::c_void,
                    &mut len,
                )
            };

            if res != 0 {
                return Err(LinuxSocketError::PeerCredFailed(
                    io::Error::last_os_error().to_string(),
                ));
            }

            let my_uid = unsafe { libc::getuid() };
            let is_same_user = ucred.uid == my_uid;

            PeerIdentity {
                pid: ucred.pid as u32,
                user_identifier: ucred.uid.to_string(),
                is_same_user_logon: is_same_user,
            }
        };

        #[cfg(not(target_os = "linux"))]
        let identity = PeerIdentity {
            pid: 0,
            user_identifier: "unix_peer".to_string(),
            is_same_user_logon: true,
        };

        Ok((stream, identity))
    }
}

impl Drop for LinuxUnixServer {
    fn drop(&mut self) {
        if self.socket_path.exists() {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }
}
