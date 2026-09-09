use crate::client::ControlClient;
use crate::render::{OutputFormat, render_table};
use publisher::HumanApprovalRecord;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CommandError {
    #[error("Client IPC error: {0}")]
    Client(#[from] crate::client::ClientError),
    #[error("Approval error: {0}")]
    Approval(String),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("User presence proof failed or cancelled")]
    UserPresenceDenied,
}

pub struct ApprovalCommand;

impl ApprovalCommand {
    /// Grants approval for a batch publication bound to exact canonical review artifact digest (Spec §18).
    /// Requires verified user presence, constructs the HumanApprovalRecord, and submits it to the daemon.
    pub fn grant_approval(
        client: &ControlClient,
        project_id: domain::ProjectId,
        batch_id: domain::BatchId,
        canonical_artifact_digest: &str,
        manifest_digest: &str,
        explicit_truncation_acknowledged: bool,
        user_presence_confirmed: bool,
    ) -> Result<(HumanApprovalRecord, domain::OperationId), CommandError> {
        if !user_presence_confirmed {
            return Err(CommandError::UserPresenceDenied);
        }

        let approval_id = format!("appr-{}", uuid::Uuid::now_v7());
        let approval = HumanApprovalRecord::new(
            &approval_id,
            batch_id.to_string(),
            &client.session_token().principal,
            canonical_artifact_digest,
            manifest_digest,
            3600, // 1 hour approval validity
            explicit_truncation_acknowledged,
        );

        // Submit approval request to daemon coordinator over Trusted Control IPC endpoint (Spec §18, §21.2)
        let (op_id, _state) = client.submit_control_approval(
            project_id,
            batch_id,
            &approval_id,
            canonical_artifact_digest,
        )?;
        Ok((approval, op_id))
    }

    /// Renders an approval record in the requested output format.
    pub fn render_approval(approval: &HumanApprovalRecord, format: OutputFormat) -> String {
        match format {
            OutputFormat::Json => serde_json::to_string_pretty(approval).unwrap_or_default(),
            OutputFormat::Jsonl => serde_json::to_string(approval).unwrap_or_default(),
            OutputFormat::Table | OutputFormat::Text | OutputFormat::Diff => {
                let headers = ["FIELD", "VALUE"];
                let rows = vec![
                    vec!["Approval ID".to_string(), approval.approval_id.clone()],
                    vec!["Batch ID".to_string(), approval.batch_id.clone()],
                    vec!["Principal".to_string(), approval.user_principal.clone()],
                    vec![
                        "Artifact Digest".to_string(),
                        approval.canonical_artifact_digest.clone(),
                    ],
                    vec![
                        "Manifest Digest".to_string(),
                        approval.manifest_digest.clone(),
                    ],
                    vec![
                        "Truncation Ack".to_string(),
                        approval.explicit_truncation_acknowledged.to_string(),
                    ],
                    vec!["Expires At".to_string(), approval.expires_at.to_string()],
                ];
                render_table(&headers, &rows)
            }
        }
    }
}
