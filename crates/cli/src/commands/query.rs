use crate::render::{OutputFormat, render_table};
use state_store::CausalTraceRecord;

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
