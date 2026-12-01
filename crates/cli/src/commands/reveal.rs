use crate::client::ControlClient;
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, clap::Args)]
pub struct RevealArgs {
    #[arg(long)]
    pub project_id: uuid::Uuid,
    #[arg(long)]
    pub batch_id: Option<uuid::Uuid>,
    #[arg(long)]
    pub blob_digest: Option<String>,
    #[arg(long)]
    pub path: Option<String>,
    /// Optional output file path for raw bytes (defaults to terminal-safe stdout)
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Confirm user presence non-interactively (for scripted/test runs)
    #[arg(long, default_value_t = false)]
    pub yes: bool,
    #[arg(long)]
    pub control_endpoint: Option<String>,
    #[arg(long, default_value = "control-operator")]
    pub principal: String,
}

impl RevealArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        let confirmed = if self.yes {
            true
        } else {
            eprint!("Confirm unredacted secret reveal? [y/N]: ");
            io::stderr().flush()?;
            let mut input = String::new();
            io::stdin().read_line(&mut input)?;
            let t = input.trim().to_ascii_lowercase();
            t == "y" || t == "yes"
        };
        if !confirmed {
            return Err(Box::new(RevealError::UserPresenceRequired));
        }

        let endpoint = self
            .control_endpoint
            .clone()
            .or_else(|| std::env::var("PORYGON_CONTROL_ENDPOINT").ok())
            .unwrap_or_else(crate::commands::project::default_control_endpoint);
        let client = ControlClient::new(&endpoint, &self.principal);
        let destination_sink = self
            .out
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "stdout".to_string());

        let (bytes, sha256, audit_event_id) = client.reveal_secret(
            domain::ProjectId::from_uuid(self.project_id),
            self.batch_id.map(domain::BatchId::from_uuid),
            self.blob_digest.as_deref(),
            self.path.as_deref(),
            &destination_sink,
            confirmed,
        )?;

        if let Some(ref out_path) = self.out {
            let file = std::fs::File::create(out_path)?;
            let _ = RevealCommand::reveal_to_sink(
                &client,
                self.blob_digest
                    .as_deref()
                    .or(self.path.as_deref())
                    .unwrap_or("secret"),
                &bytes,
                &destination_sink,
                confirmed,
                file,
            )?;
            println!(
                "{}",
                serde_json::json!({
                    "revealed_to": out_path.to_string_lossy(),
                    "secret_sha256": sha256,
                    "audit_event_id": audit_event_id,
                })
            );
        } else {
            let safe = crate::render::escape_terminal_string(&String::from_utf8_lossy(&bytes));
            println!("{safe}");
            eprintln!("[reveal] audit_event_id={audit_event_id} sha256={sha256}");
        }
        Ok(())
    }
}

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
            operator_principal: client.operator_principal().to_string(),
            secret_identifier: secret_identifier.to_string(),
            secret_sha256,
            destination_sink: destination_label.to_string(),
            timestamp: time::OffsetDateTime::now_utc().to_string(),
        };

        Ok(event)
    }
}
