use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum KeyWrapError {
    #[error("Encryption failed: {0}")]
    Encryption(String),
    #[error("Decryption failed: incorrect passphrase or corrupted key bundle")]
    DecryptionFailed,
    #[error("KDF error: {0}")]
    Kdf(String),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Wrapped portable key bundle containing encrypted project master keys (Spec §16.2, §19, R25).
/// Enables disaster recovery on fresh hosts where OS credential stores (DPAPI/Secret Service) are absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedKeyBundle {
    pub algorithm: String,
    pub kdf_iterations: u32,
    pub kdf_salt_hex: String,
    pub nonce_hex: String,
    pub wrapped_keys_hex: String,
}

impl WrappedKeyBundle {
    pub const ALGORITHM: &'static str = "PBKDF2-HMAC-SHA256-ChaCha20Poly1305";
    pub const DEFAULT_KDF_ITERATIONS: u32 = 100_000;

    /// Wraps plain master keys using a passphrase-derived key.
    pub fn wrap_keys(keys_plaintext: &[u8], passphrase: &str) -> Result<Self, KeyWrapError> {
        let mut salt = [0u8; 16];
        getrandom::getrandom(&mut salt).map_err(|e| KeyWrapError::Kdf(e.to_string()))?;

        let derived_key = derive_passphrase_key(passphrase, &salt, Self::DEFAULT_KDF_ITERATIONS);

        let cipher = ChaCha20Poly1305::new_from_slice(&derived_key)
            .map_err(|e| KeyWrapError::Encryption(e.to_string()))?;

        let mut nonce_bytes = [0u8; 12];
        getrandom::getrandom(&mut nonce_bytes)
            .map_err(|e| KeyWrapError::Encryption(e.to_string()))?;
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = cipher
            .encrypt(nonce, keys_plaintext)
            .map_err(|e| KeyWrapError::Encryption(e.to_string()))?;

        Ok(Self {
            algorithm: Self::ALGORITHM.to_string(),
            kdf_iterations: Self::DEFAULT_KDF_ITERATIONS,
            kdf_salt_hex: hex::encode(salt),
            nonce_hex: hex::encode(nonce_bytes),
            wrapped_keys_hex: hex::encode(ciphertext),
        })
    }

    /// Unwraps the master keys using the recovery passphrase.
    pub fn unwrap_keys(&self, passphrase: &str) -> Result<Vec<u8>, KeyWrapError> {
        let salt = hex::decode(&self.kdf_salt_hex).map_err(|e| KeyWrapError::Kdf(e.to_string()))?;
        let nonce_bytes =
            hex::decode(&self.nonce_hex).map_err(|e| KeyWrapError::Kdf(e.to_string()))?;
        let ciphertext =
            hex::decode(&self.wrapped_keys_hex).map_err(|e| KeyWrapError::Kdf(e.to_string()))?;

        let derived_key = derive_passphrase_key(passphrase, &salt, self.kdf_iterations);

        let cipher = ChaCha20Poly1305::new_from_slice(&derived_key)
            .map_err(|e| KeyWrapError::Encryption(e.to_string()))?;
        let nonce = Nonce::from_slice(&nonce_bytes);

        let plaintext = cipher
            .decrypt(nonce, ciphertext.as_ref())
            .map_err(|_| KeyWrapError::DecryptionFailed)?;

        Ok(plaintext)
    }
}

/// PBKDF2-HMAC-SHA256 key derivation function.
fn derive_passphrase_key(passphrase: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), salt, iterations, &mut key);
    key
}
