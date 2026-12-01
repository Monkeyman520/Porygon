use domain::KeyProvider;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum KeyStoreError {
    #[error("I/O error loading or storing daemon keys: {0}")]
    Io(#[from] std::io::Error),
    #[error("Key protection error: {0}")]
    Protection(String),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Random generation error: {0}")]
    Random(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredKeyMaterial {
    master_seed_hex: String,
    audit_hmac_key_hex: String,
}

/// Persisted daemon master encryption seed and audit HMAC key loaded across restarts.
#[derive(Debug, Clone)]
pub struct PersistedDaemonKeys {
    pub master_seed: Vec<u8>,
    pub audit_hmac_key: Vec<u8>,
}

impl PersistedDaemonKeys {
    /// Builds a `KeyProvider` backed by the loaded master seed.
    pub fn build_key_provider(&self) -> Result<Arc<dyn KeyProvider>, KeyStoreError> {
        #[cfg(windows)]
        {
            let provider = platform_fs::PlatformKeyProvider::new(&self.master_seed)
                .map_err(|e| KeyStoreError::Protection(e.to_string()))?;
            Ok(Arc::new(provider))
        }
        #[cfg(not(windows))]
        {
            // Try native OS Secret Service first; fall back to persisted 0600-file seed when headless.
            match platform_fs::PlatformKeyProvider::new_with_policy(&self.master_seed, false) {
                Ok(p) => Ok(Arc::new(p)),
                Err(_) => Ok(Arc::new(platform_fs::SeedKeyProvider::new(
                    self.master_seed.clone(),
                ))),
            }
        }
    }
}

/// Loads persisted daemon keys from `data_dir` or initializes and persists fresh 256-bit keys
/// on first start (Windows DPAPI-protected file; Unix `0600` key file).
pub fn load_or_init_keys(data_dir: &Path) -> Result<PersistedDaemonKeys, KeyStoreError> {
    fs::create_dir_all(data_dir)?;

    #[cfg(windows)]
    let key_file = data_dir.join("daemon_keys.dpapi");
    #[cfg(not(windows))]
    let key_file = data_dir.join("daemon_keys.json");

    if key_file.exists() {
        let raw_bytes = fs::read(&key_file)?;
        #[cfg(windows)]
        let plaintext = platform_fs::dpapi::unprotect_data(&raw_bytes)
            .map_err(|e| KeyStoreError::Protection(e.to_string()))?;
        #[cfg(not(windows))]
        let plaintext = raw_bytes;

        let stored: StoredKeyMaterial = serde_json::from_slice(&plaintext)?;
        let master_seed = hex::decode(&stored.master_seed_hex)
            .map_err(|e| KeyStoreError::Protection(format!("Invalid master_seed_hex: {e}")))?;
        let audit_hmac_key = hex::decode(&stored.audit_hmac_key_hex)
            .map_err(|e| KeyStoreError::Protection(format!("Invalid audit_hmac_key_hex: {e}")))?;
        return Ok(PersistedDaemonKeys {
            master_seed,
            audit_hmac_key,
        });
    }

    let mut master_seed = vec![0u8; 32];
    let mut audit_hmac_key = vec![0u8; 32];
    getrandom::getrandom(&mut master_seed).map_err(|e| KeyStoreError::Random(e.to_string()))?;
    getrandom::getrandom(&mut audit_hmac_key).map_err(|e| KeyStoreError::Random(e.to_string()))?;

    let stored = StoredKeyMaterial {
        master_seed_hex: hex::encode(&master_seed),
        audit_hmac_key_hex: hex::encode(&audit_hmac_key),
    };
    let plaintext = serde_json::to_vec_pretty(&stored)?;

    #[cfg(windows)]
    let disk_bytes = platform_fs::dpapi::protect_data(&plaintext)
        .map_err(|e| KeyStoreError::Protection(e.to_string()))?;
    #[cfg(not(windows))]
    let disk_bytes = plaintext;

    let tmp_path = key_file.with_extension("tmp");
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(&disk_bytes)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp_path, &disk_bytes)?;
    }
    fs::rename(&tmp_path, &key_file)?;

    Ok(PersistedDaemonKeys {
        master_seed,
        audit_hmac_key,
    })
}
