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

/// Linux Unix domain socket endpoint in a user-owned directory with 0600 mode and SO_PEERCRED (Spec §20).
pub struct LinuxUnixServer {
    socket_path: PathBuf,
    listener: UnixListener,
}

impl LinuxUnixServer {
    pub fn new(socket_path: impl AsRef<Path>) -> Result<Self, LinuxSocketError> {
        let path = socket_path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            // Ensure parent exists and is private to the user (0700).
            let _ = std::fs::create_dir_all(parent);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }

        let listener = UnixListener::bind(&path)?;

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
            let mut hasher = sha2::Sha256::new();
            use sha2::Digest;
            hasher.update(ucred.uid.to_le_bytes());
            let fp = hex::encode(hasher.finalize());

            PeerIdentity {
                pid: ucred.pid as u32,
                user_identifier: ucred.uid.to_string(),
                is_same_user_logon: is_same_user,
                fingerprint: fp,
                identity_verified: true,
            }
        };

        #[cfg(not(target_os = "linux"))]
        let identity = {
            // Non-Linux unix (e.g. macOS) — mark unverified so human-only methods fail closed.
            PeerIdentity::unverified(0)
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
