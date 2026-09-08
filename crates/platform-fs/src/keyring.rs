use domain::{KeyProvider, PortError, ProjectId};
use parking_lot::RwLock;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// Seed-backed KeyProvider implementation used for tests and fallback.
pub struct SeedKeyProvider {
    master_seed: Vec<u8>,
    cache: RwLock<HashMap<ProjectId, Vec<u8>>>,
}

impl SeedKeyProvider {
    pub fn new(master_seed: impl Into<Vec<u8>>) -> Self {
        Self {
            master_seed: master_seed.into(),
            cache: RwLock::new(HashMap::new()),
        }
    }

    fn derive_key(&self, project_id: &ProjectId) -> Vec<u8> {
        let mut hasher = Sha256::new();
        hasher.update(&self.master_seed);
        hasher.update(project_id.to_string().as_bytes());
        hasher.finalize().to_vec()
    }
}

impl KeyProvider for SeedKeyProvider {
    fn get_project_key(&self, project_id: &ProjectId) -> Result<Vec<u8>, PortError> {
        {
            let cache = self.cache.read();
            if let Some(key) = cache.get(project_id) {
                return Ok(key.clone());
            }
        }

        let key = self.derive_key(project_id);
        let mut cache = self.cache.write();
        cache.insert(*project_id, key.clone());
        Ok(key)
    }
}


pub mod dpapi {
    use domain::PortError;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
    };

    pub fn protect_data(data: &[u8]) -> Result<Vec<u8>, PortError> {
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };

        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut out_blob,
            )
        };

        if ok == 0 {
            return Err(PortError::Crypto(format!(
                "DPAPI CryptProtectData failed: os error {}",
                std::io::Error::last_os_error()
            )));
        }

        if out_blob.pbData.is_null() {
            return Ok(Vec::new());
        }

        let slice =
            unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
        let result = slice.to_vec();
        unsafe { LocalFree(out_blob.pbData as _) };
        Ok(result)
    }

    pub fn unprotect_data(encrypted: &[u8]) -> Result<Vec<u8>, PortError> {
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: encrypted.len() as u32,
            pbData: encrypted.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };

        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut out_blob,
            )
        };

        if ok == 0 {
            return Err(PortError::Crypto(format!(
                "DPAPI CryptUnprotectData failed: os error {}",
                std::io::Error::last_os_error()
            )));
        }

        if out_blob.pbData.is_null() {
            return Ok(Vec::new());
        }

        let slice =
            unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
        let result = slice.to_vec();
        unsafe { LocalFree(out_blob.pbData as _) };
        Ok(result)
    }
}

/// OS-native PlatformKeyProvider (Spec §16.2).
/// On Windows, master seeds/keys are protected via DPAPI (CryptProtectData).
/// On Unix, master seeds are stored in memory pending Secret Service integration.
pub struct PlatformKeyProvider {
    protected_master_seed: Vec<u8>,
    cache: RwLock<HashMap<ProjectId, Vec<u8>>>,
}

impl PlatformKeyProvider {
    pub fn new(raw_seed: &[u8]) -> Result<Self, PortError> {
        let allow_test_fallback = std::env::var("UNIX_ALLOW_INSECURE_TEST_KEYRING").is_ok() || cfg!(test);
        Self::new_with_policy(raw_seed, allow_test_fallback)
    }

    pub fn new_with_policy(raw_seed: &[u8], allow_insecure_fallback: bool) -> Result<Self, PortError> {
        #[cfg(windows)]
        {
            let _ = allow_insecure_fallback;
            let protected = dpapi::protect_data(raw_seed)?;
            Ok(Self {
                protected_master_seed: protected,
                cache: RwLock::new(HashMap::new()),
            })
        }

        #[cfg(not(windows))]
        {
            // Per Spec §2, §4, §16.2: Unix KeyProvider requires OS Secret Service integration (org.freedesktop.secrets).
            // In-memory plaintext seed fallback is strictly prohibited in non-test environments to prevent unencrypted key leakage.
            if allow_insecure_fallback {
                Ok(Self {
                    protected_master_seed: raw_seed.to_vec(),
                    cache: RwLock::new(HashMap::new()),
                })
            } else {
                Err(PortError::Crypto(
                    "Unix platform KeyProvider: Native D-Bus Secret Service (org.freedesktop.secrets) unavailable; fail-closed per Spec §2, §4".to_string(),
                ))
            }
        }
    }

    fn get_unwrapped_seed(&self) -> Result<Vec<u8>, PortError> {
        #[cfg(windows)]
        {
            dpapi::unprotect_data(&self.protected_master_seed)
        }

        #[cfg(not(windows))]
        {
            Ok(self.protected_master_seed.clone())
        }
    }
}

impl KeyProvider for PlatformKeyProvider {
    fn get_project_key(&self, project_id: &ProjectId) -> Result<Vec<u8>, PortError> {
        {
            let cache = self.cache.read();
            if let Some(key) = cache.get(project_id) {
                return Ok(key.clone());
            }
        }

        let seed = self.get_unwrapped_seed()?;
        let mut hasher = Sha256::new();
        hasher.update(&seed);
        hasher.update(project_id.to_string().as_bytes());
        let derived = hasher.finalize().to_vec();

        let mut cache = self.cache.write();
        cache.insert(*project_id, derived.clone());
        Ok(derived)
    }
}
