use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use domain::{BlobDigest, ProjectId};
use hmac::Mac;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

type HmacSha256 = hmac::Hmac<Sha256>;

pub const ENVELOPE_MAGIC: &[u8; 4] = b"CBLB";
pub const CURRENT_FORMAT_VERSION: u16 = 1;
pub const CURRENT_KEY_VERSION: u16 = 1;

#[derive(Debug, Error)]
pub enum EnvelopeError {
    #[error("Encryption error: {0}")]
    Encryption(String),
    #[error("Decryption/Authentication failed: ciphertext corrupted or wrong key")]
    AuthenticationFailed,
    #[error("Invalid envelope magic or format version")]
    InvalidEnvelopeFormat,
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Authenticated metadata bound to the AEAD envelope via Associated Data (Spec §16.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssociatedData {
    pub project_id: ProjectId,
    pub blob_digest: BlobDigest,
    pub plaintext_len: u64,
    pub content_kind: String,
    pub compression: String,
    pub key_version: u16,
}

impl AssociatedData {
    pub fn to_bytes(&self) -> Result<Vec<u8>, EnvelopeError> {
        serde_json::to_vec(self).map_err(EnvelopeError::from)
    }
}

/// Encrypted blob envelope persisted to physical disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedEnvelope {
    pub magic: [u8; 4],
    pub format_version: u16,
    pub key_version: u16,
    pub nonce: [u8; 12],
    pub plaintext_len: u64,
    pub associated_data: AssociatedData,
    pub ciphertext: Vec<u8>,
}

impl EncryptedEnvelope {
    pub fn encrypt(
        key: &[u8],
        project_id: ProjectId,
        plaintext: &[u8],
        content_kind: impl Into<String>,
    ) -> Result<(Self, BlobDigest), EnvelopeError> {
        // Compute project-keyed digest using HMAC-SHA256(project_key, plaintext) per Spec §16.2
        let mut mac = <HmacSha256 as hmac::Mac>::new_from_slice(key)
            .map_err(|e| EnvelopeError::Encryption(e.to_string()))?;
        mac.update(plaintext);
        let digest_hex = hex::encode(mac.finalize().into_bytes());
        let blob_digest = BlobDigest::new(digest_hex);

        let ad = AssociatedData {
            project_id,
            blob_digest: blob_digest.clone(),
            plaintext_len: plaintext.len() as u64,
            content_kind: content_kind.into(),
            compression: "none".to_string(),
            key_version: CURRENT_KEY_VERSION,
        };
        let ad_bytes = ad.to_bytes()?;

        // Cryptographically secure random 12-byte nonce for AEAD envelope
        let mut nonce_bytes = [0u8; 12];
        getrandom::getrandom(&mut nonce_bytes)
            .map_err(|e| EnvelopeError::Encryption(e.to_string()))?;
        let nonce = Nonce::from_slice(&nonce_bytes);

        // Ensure key is 32 bytes for ChaCha20Poly1305
        let cipher_key = if key.len() >= 32 {
            &key[..32]
        } else {
            let padded = Sha256::digest(key);
            return Self::encrypt(&padded, project_id, plaintext, ad.content_kind);
        };

        let cipher = ChaCha20Poly1305::new_from_slice(cipher_key)
            .map_err(|e| EnvelopeError::Encryption(e.to_string()))?;

        let payload = Payload {
            msg: plaintext,
            aad: &ad_bytes,
        };

        let ciphertext = cipher
            .encrypt(nonce, payload)
            .map_err(|e| EnvelopeError::Encryption(e.to_string()))?;

        let envelope = Self {
            magic: *ENVELOPE_MAGIC,
            format_version: CURRENT_FORMAT_VERSION,
            key_version: CURRENT_KEY_VERSION,
            nonce: nonce_bytes,
            plaintext_len: plaintext.len() as u64,
            associated_data: ad,
            ciphertext,
        };

        Ok((envelope, blob_digest))
    }

    pub fn decrypt(&self, key: &[u8]) -> Result<Vec<u8>, EnvelopeError> {
        if self.magic != *ENVELOPE_MAGIC || self.format_version != CURRENT_FORMAT_VERSION {
            return Err(EnvelopeError::InvalidEnvelopeFormat);
        }

        let ad_bytes = self.associated_data.to_bytes()?;
        let nonce = Nonce::from_slice(&self.nonce);

        let cipher_key = if key.len() >= 32 {
            &key[..32]
        } else {
            let padded = Sha256::digest(key);
            return self.decrypt(&padded);
        };

        let cipher = ChaCha20Poly1305::new_from_slice(cipher_key)
            .map_err(|e| EnvelopeError::Encryption(e.to_string()))?;

        let payload = Payload {
            msg: &self.ciphertext,
            aad: &ad_bytes,
        };

        let plaintext = cipher
            .decrypt(nonce, payload)
            .map_err(|_| EnvelopeError::AuthenticationFailed)?;

        Ok(plaintext)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, EnvelopeError> {
        serde_json::to_vec(self).map_err(EnvelopeError::from)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, EnvelopeError> {
        serde_json::from_slice(bytes).map_err(EnvelopeError::from)
    }
}
