use crate::render::{OutputFormat, render_table};
use state_store::CausalTraceRecord;


#[derive(Debug, clap::Args)]
pub struct QueryArgs {
    #[command(subcommand)]
    pub command: QuerySubcommand,
}

#[derive(Debug, clap::Subcommand)]
pub enum QuerySubcommand {
    /// Query and render the causal trace for a batch
    Trace {
        #[arg(long)]
        project_id: uuid::Uuid,
        #[arg(long)]
        batch_id: uuid::Uuid,
        #[arg(long, default_value = "table")]
        format: String,
        #[arg(long)]
        control_endpoint: Option<String>,
        #[arg(long, default_value = "control-operator")]
        principal: String,
    },
}

impl QueryArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        match &self.command {
            QuerySubcommand::Trace {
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
                let client = daemon::ipc::client::ControlClient::new(&endpoint, principal);
                let trace = client.query_batch_trace(
                    domain::ProjectId::from_uuid(*project_id),
                    domain::BatchId::from_uuid(*batch_id),
                )?;
                let output_fmt = match format.to_lowercase().as_str() {
                    "json" => OutputFormat::Json,
                    "jsonl" => OutputFormat::Jsonl,
                    "diff" => OutputFormat::Diff,
                    _ => OutputFormat::Table,
                };
                let rendered = QueryCommand::render_trace(&trace, output_fmt);
                println!("{rendered}");
                Ok(())
            }
        }
    }
}
pub struct QueryCommand;

impl QueryCommand {
    /// Renders a causal trace record into the requested output format (AE12).
    pub fn render_trace(trace: &CausalTraceRecord, format: OutputFormat) -> String {
        match format {
            OutputFormat::Json => serde_json::to_string_pretty(trace).unwrap_or_default(),
            OutputFormat::Jsonl => serde_json::to_string(trace).unwrap_or_default(),
            OutputFormat::Table | OutputFormat::Text | OutputFormat::Diff => {
                let headers = [
                    "OP ID", "STATE", "CHANGES", "ACTION", "PATH", "BEFORE", "AFTER",
                ];
                let mut rows = Vec::new();

                for op in &trace.operations {
                    if op.changes.is_empty() {
                        rows.push(vec![
                            op.operation_id.to_string(),
                            op.state.clone(),
                            "0".to_string(),
                            "-".to_string(),
                            "-".to_string(),
                            "-".to_string(),
                            "-".to_string(),
                        ]);
                    } else {
                        for (idx, ch) in op.changes.iter().enumerate() {
                            let op_cell = if idx == 0 {
                                op.operation_id.to_string()
                            } else {
                                String::new()
                            };
                            let state_cell = if idx == 0 {
                                op.state.clone()
                            } else {
                                String::new()
                            };
                            rows.push(vec![
                                op_cell,
                                state_cell,
                                ch.sequence.to_string(),
                                ch.change_type.clone(),
                                ch.original_path.clone(),
                                ch.before_blob.clone().unwrap_or_else(|| "-".to_string()),
                                ch.after_blob.clone().unwrap_or_else(|| "-".to_string()),
                            ]);
                        }
                    }
                }

                render_table(&headers, &rows)
            }
        }
    }
}
