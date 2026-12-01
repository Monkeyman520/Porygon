use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use thiserror::Error;
use time::OffsetDateTime;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Error)]
pub enum CursorError {
    #[error("Cursor has expired at {0}")]
    Expired(String),
    #[error("Cursor MAC verification failed (tampering or invalid key)")]
    InvalidMac,
    #[error("Cursor serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Base64 decoding error: {0}")]
    Base64(String),
    #[error("Cursor authorization scope mismatch: expected {expected}, actual {actual}")]
    ScopeMismatch { expected: String, actual: String },
}

/// Cryptographically MACed query cursor binding query filters, sort order, schema, authorization scope, and event sequence watermark (Spec §5.1, §22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuerySnapshotCursor {
    pub query_fingerprint: String,
    pub auth_scope: String,
    pub schema_version: u32,
    pub last_seen_id: Option<String>,
    pub watermark_sequence: u64,
    pub page_size: usize,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    pub mac: String,
}

impl QuerySnapshotCursor {
    /// Constructs and cryptographically signs a new QuerySnapshotCursor.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hmac_key: &[u8],
        query_fingerprint: impl Into<String>,
        auth_scope: impl Into<String>,
        schema_version: u32,
        last_seen_id: Option<String>,
        watermark_sequence: u64,
        page_size: usize,
        valid_seconds: u64,
    ) -> Self {
        let qf = query_fingerprint.into();
        let scope = auth_scope.into();
        let expires_at = OffsetDateTime::now_utc() + time::Duration::seconds(valid_seconds as i64);

        let payload_to_sign = format!(
            "{}:{}:{}:{}:{}:{}",
            qf,
            scope,
            schema_version,
            last_seen_id.as_deref().unwrap_or(""),
            watermark_sequence,
            page_size
        );

        let mut mac_signer = HmacSha256::new_from_slice(hmac_key).expect("Valid HMAC key slice");
        mac_signer.update(payload_to_sign.as_bytes());
        let mac = hex::encode(mac_signer.finalize().into_bytes());

        Self {
            query_fingerprint: qf,
            auth_scope: scope,
            schema_version,
            last_seen_id,
            watermark_sequence,
            page_size,
            expires_at,
            mac,
        }
    }

    /// Verifies cursor signature, authorization scope, and expiration.
    pub fn verify(
        &self,
        hmac_key: &[u8],
        expected_query_fingerprint: &str,
        expected_auth_scope: &str,
    ) -> Result<(), CursorError> {
        let now = OffsetDateTime::now_utc();
        if now > self.expires_at {
            return Err(CursorError::Expired(self.expires_at.to_string()));
        }

        if self.auth_scope != expected_auth_scope {
            return Err(CursorError::ScopeMismatch {
                expected: expected_auth_scope.to_string(),
                actual: self.auth_scope.clone(),
            });
        }

        if self.query_fingerprint != expected_query_fingerprint {
            return Err(CursorError::InvalidMac);
        }

        let payload_to_sign = format!(
            "{}:{}:{}:{}:{}:{}",
            self.query_fingerprint,
            self.auth_scope,
            self.schema_version,
            self.last_seen_id.as_deref().unwrap_or(""),
            self.watermark_sequence,
            self.page_size
        );

        let mut mac_verifier = HmacSha256::new_from_slice(hmac_key).expect("Valid HMAC key slice");
        mac_verifier.update(payload_to_sign.as_bytes());
        let expected_mac = hex::encode(mac_verifier.finalize().into_bytes());

        if self.mac != expected_mac {
            return Err(CursorError::InvalidMac);
        }

        Ok(())
    }

    /// Serializes to an opaque base64 string.
    pub fn encode(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_default();
        hex::encode(json.as_bytes())
    }

    /// Deserializes from an opaque base64 string.
    pub fn decode(hex_str: &str) -> Result<Self, CursorError> {
        let bytes = hex::decode(hex_str).map_err(|e| CursorError::Base64(e.to_string()))?;
        let cursor: Self = serde_json::from_slice(&bytes)?;
        Ok(cursor)
    }
}
