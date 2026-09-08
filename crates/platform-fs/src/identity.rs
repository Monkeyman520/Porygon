use policy::RoleAudience;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthenticatedPeer {
    pub principal_id: String,
    pub audience: RoleAudience,
    pub is_same_user: bool,
}

pub trait OsIdentityProvider: Send + Sync {
    /// Extracts authenticated peer identity from the local transport connection
    /// (Windows Named Pipe client token / Linux Unix domain socket peer credentials).
    fn authenticate_caller(
        &self,
        peer_identifier: &str,
        is_control_endpoint: bool,
    ) -> Option<AuthenticatedPeer>;
}

/// Local identity verifier that validates whether the caller matches the current OS user identity.
pub struct LocalOsIdentityProvider;

impl OsIdentityProvider for LocalOsIdentityProvider {
    fn authenticate_caller(
        &self,
        peer_identifier: &str,
        is_control_endpoint: bool,
    ) -> Option<AuthenticatedPeer> {
        let current_identity = get_current_process_identity()?;

        let is_same_user = peer_identifier == current_identity;
        if !is_same_user {
            return None;
        }

        let audience = if is_control_endpoint {
            RoleAudience::TrustedControl
        } else {
            RoleAudience::Agent
        };

        Some(AuthenticatedPeer {
            principal_id: format!("os-user-{}", peer_identifier),
            audience,
            is_same_user: true,
        })
    }
}

#[cfg(windows)]
pub fn get_current_process_identity() -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::alloc::{Layout, alloc, dealloc};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetLengthSid, GetTokenInformation, IsValidSid, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token_handle: HANDLE = std::ptr::null_mut();
        let ok = OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_handle);
        if ok == 0 || token_handle.is_null() {
            return None;
        }

        // Query required buffer size first
        let mut returned = 0;
        GetTokenInformation(
            token_handle,
            TokenUser,
            std::ptr::null_mut(),
            0,
            &mut returned,
        );

        if returned == 0 {
            CloseHandle(token_handle);
            return None;
        }

        // Allocate buffer matching TOKEN_USER alignment and required length
        let align = std::mem::align_of::<TOKEN_USER>();
        let layout = match Layout::from_size_align(returned as usize, align) {
            Ok(l) => l,
            Err(_) => {
                CloseHandle(token_handle);
                return None;
            }
        };

        let buf = alloc(layout);
        if buf.is_null() {
            CloseHandle(token_handle);
            return None;
        }

        let info_ok = GetTokenInformation(
            token_handle,
            TokenUser,
            buf as *mut _,
            returned,
            &mut returned,
        );
        CloseHandle(token_handle);

        if info_ok == 0 {
            dealloc(buf, layout);
            return None;
        }

        let user_info = buf as *const TOKEN_USER;
        let sid = (*user_info).User.Sid;
        if IsValidSid(sid) == 0 {
            dealloc(buf, layout);
            return None;
        }

        let sid_len = GetLengthSid(sid) as usize;
        let sid_slice = std::slice::from_raw_parts(sid as *const u8, sid_len);

        let mut hasher = Sha256::new();
        hasher.update(sid_slice);
        let hash_hex = hex::encode(hasher.finalize());

        dealloc(buf, layout);
        Some(hash_hex)
    }
}

#[cfg(unix)]
pub fn get_current_process_identity() -> Option<String> {
    let uid = unsafe { libc::getuid() };
    Some(uid.to_string())
}
