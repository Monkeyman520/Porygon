use crate::client::ControlClient;
use crate::render::{OutputFormat, render_table};
use publisher::HumanApprovalRecord;
use std::io::{self, Write};
use thiserror::Error;

#[derive(Debug, clap::Args)]
pub struct ApprovalArgs {
    #[command(subcommand)]
    pub command: ApprovalSubcommand,
}

#[derive(Debug, clap::Subcommand)]
pub enum ApprovalSubcommand {
    /// List batches tracked by the daemon
    List {
        #[arg(long)]
        project_id: Option<uuid::Uuid>,
        #[arg(long, default_value = "table")]
        format: String,
        #[arg(long)]
        control_endpoint: Option<String>,
        #[arg(long, default_value = "control-operator")]
        principal: String,
    },
    /// Grant human approval for a sealed batch (optionally publishing immediately with --publish)
    Grant {
        #[arg(long)]
        project_id: uuid::Uuid,
        #[arg(long)]
        batch_id: uuid::Uuid,
        /// Optional explicit canonical review artifact digest (auto-fetched from daemon if omitted)
        #[arg(long)]
        digest: Option<String>,
        /// Also invoke publish_batch immediately after recording durable approval
        #[arg(long, default_value_t = false)]
        publish: bool,
        /// Acknowledge truncated/binary review items explicitly
        #[arg(long, default_value_t = false)]
        ack_truncation: bool,
        /// Confirm user presence non-interactively (for scripted/test runs)
        #[arg(long, default_value_t = false)]
        yes: bool,
        #[arg(long, default_value = "table")]
        format: String,
        #[arg(long)]
        control_endpoint: Option<String>,
        #[arg(long, default_value = "control-operator")]
        principal: String,
    },
    /// Publish an already-approved sealed batch to the real workspace
    Publish {
        #[arg(long)]
        project_id: uuid::Uuid,
        #[arg(long)]
        batch_id: uuid::Uuid,
        #[arg(long, default_value = "json")]
        format: String,
        #[arg(long)]
        control_endpoint: Option<String>,
        #[arg(long, default_value = "control-operator")]
        principal: String,
    },
}

fn confirm_user_presence(prompt: &str, non_interactive_yes: bool) -> Result<bool, io::Error> {
    if non_interactive_yes {
        return Ok(true);
    }
    eprint!("{prompt} [y/N]: ");
    io::stderr().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let trimmed = input.trim().to_ascii_lowercase();
    Ok(trimmed == "y" || trimmed == "yes")
}

impl ApprovalArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        match &self.command {
            ApprovalSubcommand::List {
                project_id,
                format,
                control_endpoint,
                principal,
            } => {
                let endpoint = control_endpoint
                    .clone()
                    .or_else(|| std::env::var("PORYGON_CONTROL_ENDPOINT").ok())
                    .unwrap_or_else(crate::commands::project::default_control_endpoint);
                let client = ControlClient::new(&endpoint, principal);
                let pid = project_id.map(domain::ProjectId::from_uuid);
                let batches = client.list_batches(pid)?;
                if format.eq_ignore_ascii_case("json") {
                    println!("{}", serde_json::to_string_pretty(&batches)?);
                } else {
                    let headers = ["BATCH ID", "PROJECT ID", "STATE", "HEAD REV"];
                    let rows: Vec<Vec<String>> = batches
                        .iter()
                        .map(|b| {
                            vec![
                                b.batch_id.to_string(),
                                b.project_id.to_string(),
                                b.state.as_db_str().to_string(),
                                b.head_revision.to_string(),
                            ]
                        })
                        .collect();
                    println!("{}", render_table(&headers, &rows));
                }
                Ok(())
            }
            ApprovalSubcommand::Grant {
                project_id,
                batch_id,
                digest,
                publish,
                ack_truncation,
                yes,
                format,
                control_endpoint,
                principal,
            } => {
                let endpoint = control_endpoint
                    .clone()
                    .or_else(|| std::env::var("PORYGON_CONTROL_ENDPOINT").ok())
                    .unwrap_or_else(crate::commands::project::default_control_endpoint);
                let client = ControlClient::new(&endpoint, principal);
                let proj = domain::ProjectId::from_uuid(*project_id);
                let batch = domain::BatchId::from_uuid(*batch_id);

                let resolved_digest = match digest {
                    Some(d) => d.clone(),
                    None => {
                        let (_art, computed) = client.get_review_artifact(proj, batch)?;
                        computed
                    }
                };

                let confirmed = confirm_user_presence(
                    &format!("Approve batch {batch_id} (digest {resolved_digest})?"),
                    *yes,
                )?;
                let (approval, _op_id) = ApprovalCommand::grant_approval(
                    &client,
                    proj,
                    batch,
                    &resolved_digest,
                    &resolved_digest,
                    *ack_truncation,
                    confirmed,
                )?;

                let publish_res = if *publish {
                    Some(client.publish_batch(proj, batch)?)
                } else {
                    None
                };

                let output_fmt = match format.to_lowercase().as_str() {
                    "json" => OutputFormat::Json,
                    "jsonl" => OutputFormat::Jsonl,
                    "diff" => OutputFormat::Diff,
                    _ => OutputFormat::Table,
                };
                if matches!(output_fmt, OutputFormat::Json | OutputFormat::Jsonl) {
                    let combined = serde_json::json!({
                        "approval": approval,
                        "published": publish_res,
                    });
                    if matches!(output_fmt, OutputFormat::Json) {
                        println!("{}", serde_json::to_string_pretty(&combined)?);
                    } else {
                        println!("{}", serde_json::to_string(&combined)?);
                    }
                } else {
                    println!(
                        "{}",
                        ApprovalCommand::render_approval(&approval, output_fmt)
                    );
                    if let Some(pub_val) = publish_res {
                        println!("Published: {pub_val}");
                    }
                }
                Ok(())
            }
            ApprovalSubcommand::Publish {
                project_id,
                batch_id,
                format,
                control_endpoint,
                principal,
            } => {
                let endpoint = control_endpoint
                    .clone()
                    .or_else(|| std::env::var("PORYGON_CONTROL_ENDPOINT").ok())
                    .unwrap_or_else(crate::commands::project::default_control_endpoint);
                let client = ControlClient::new(&endpoint, principal);
                let res = client.publish_batch(
                    domain::ProjectId::from_uuid(*project_id),
                    domain::BatchId::from_uuid(*batch_id),
                )?;
                if format.eq_ignore_ascii_case("json") {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!("Published batch {batch_id}: {res}");
                }
                Ok(())
            }
        }
    }
}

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
            client.operator_principal(),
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
