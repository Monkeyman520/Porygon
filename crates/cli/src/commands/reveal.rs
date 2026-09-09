use crate::client::ControlClient;
use sha2::{Digest, Sha256};
use std::io::Write;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RevealError {
    #[error("User presence confirmation required for secret reveal")]
    UserPresenceRequired,
    #[error("I/O error streaming secret: {0}")]
    Io(#[from] std::io::Error),
    #[error("Audit log error: {0}")]
    Audit(String),
}

/// Durable audit record generated when a secret or unredacted content is revealed (Spec §22).
/// Invariant: The audit record NEVER contains the revealed secret bytes!
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SecretRevealAuditEvent {
    pub event_id: String,
    pub operator_principal: String,
    pub secret_identifier: String,
    pub secret_sha256: String,
    pub destination_sink: String,
    pub timestamp: String,
}

pub struct RevealCommand;

impl RevealCommand {
    /// Reveals unredacted secret bytes directly to an explicit writer sink (e.g. stdout or dedicated file).
    /// Requires fresh user presence confirmation and records an audit event without storing raw bytes.
    pub fn reveal_to_sink<W: Write>(
        client: &ControlClient,
        secret_identifier: &str,
        secret_bytes: &[u8],
        destination_label: &str,
        user_presence_confirmed: bool,
        mut sink: W,
    ) -> Result<SecretRevealAuditEvent, RevealError> {
        if !user_presence_confirmed {
            return Err(RevealError::UserPresenceRequired);
        }

        // Compute hash of the revealed bytes for the audit record
        let mut hasher = Sha256::new();
        hasher.update(secret_bytes);
        let secret_sha256 = hex::encode(hasher.finalize());

        // Stream raw bytes directly to chosen sink without intermediate caching
        sink.write_all(secret_bytes)?;
        sink.flush()?;

        let event = SecretRevealAuditEvent {
            event_id: format!("audit-rev-{}", uuid::Uuid::now_v7()),
            operator_principal: client.session_token().principal.clone(),
            secret_identifier: secret_identifier.to_string(),
            secret_sha256,
            destination_sink: destination_label.to_string(),
            timestamp: time::OffsetDateTime::now_utc().to_string(),
        };

        Ok(event)
    }
}
