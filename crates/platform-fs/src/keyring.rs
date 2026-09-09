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

#[cfg(windows)]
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
/// On Unix, master seeds are stored in and retrieved from native D-Bus Secret Service (org.freedesktop.secrets).
pub struct PlatformKeyProvider {
    #[cfg(windows)]
    protected_master_seed: Vec<u8>,
    #[cfg(not(windows))]
    item_path: Option<String>,
    #[cfg(not(windows))]
    fallback_seed: Option<Vec<u8>>,
    cache: RwLock<HashMap<ProjectId, Vec<u8>>>,
}

impl PlatformKeyProvider {
    pub fn new(raw_seed: &[u8]) -> Result<Self, PortError> {
        let allow_test_fallback =
            std::env::var("UNIX_ALLOW_INSECURE_TEST_KEYRING").is_ok() || cfg!(test);
        Self::new_with_policy(raw_seed, allow_test_fallback)
    }

    pub fn new_with_policy(
        raw_seed: &[u8],
        allow_insecure_fallback: bool,
    ) -> Result<Self, PortError> {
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
            let unique_item_id = format!("seed_{}", uuid::Uuid::now_v7());
            // First attempt native D-Bus Secret Service connection & storage
            match crate::secret_service::SecretServiceBackend::store_seed(&unique_item_id, raw_seed)
            {
                Ok(()) => Ok(Self {
                    item_path: Some(unique_item_id),
                    fallback_seed: None,
                    cache: RwLock::new(HashMap::new()),
                }),
                Err(e) => {
                    if allow_insecure_fallback {
                        Ok(Self {
                            item_path: None,
                            fallback_seed: Some(raw_seed.to_vec()),
                            cache: RwLock::new(HashMap::new()),
                        })
                    } else {
                        Err(PortError::Crypto(format!(
                            "Unix platform KeyProvider: Native D-Bus Secret Service (org.freedesktop.secrets) unavailable; fail-closed per Spec §2, §4. Error: {e}"
                        )))
                    }
                }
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
            if let Some(ref item_id) = self.item_path {
                crate::secret_service::SecretServiceBackend::lookup_seed(item_id)
            } else if let Some(ref seed) = self.fallback_seed {
                Ok(seed.clone())
            } else {
                Err(PortError::Crypto(
                    "No master seed available in KeyProvider".to_string(),
                ))
            }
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
