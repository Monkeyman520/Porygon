use serde::{Deserialize, Serialize};
use state_store::CausalTraceRecord;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceTimelineItem {
    pub sequence: u64,
    pub title: String,
    pub detail: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceTimelineView {
    pub batch_id: String,
    pub project_id: String,
    pub workspace_id: String,
    pub batch_state: String,
    pub head_revision: u64,
    pub timeline: Vec<TraceTimelineItem>,
}

pub struct TraceVisualizer;

impl TraceVisualizer {
    /// Visualizes batch history, tool calls, ChangeBlobs, and audit events from a causal trace record.
    pub fn build_timeline(record: &CausalTraceRecord) -> TraceTimelineView {
        let mut timeline = Vec::new();
        let mut seq = 1;

        timeline.push(TraceTimelineItem {
            sequence: seq,
            title: format!("Batch Created (State: {})", record.batch_state),
            detail: format!(
                "Head Revision: {}, Base Commit: {:?}",
                record.head_revision, record.base_commit_hash
            ),
            kind: "BATCH_LIFECYCLE".to_string(),
        });
        seq += 1;

        for op in &record.operations {
            timeline.push(TraceTimelineItem {
                sequence: seq,
                title: format!("Operation {} ({})", op.operation_id, op.state),
                detail: format!("Client Request ID: {}", op.client_request_id),
                kind: "OPERATION".to_string(),
            });
            seq += 1;

            for change in &op.changes {
                timeline.push(TraceTimelineItem {
                    sequence: seq,
                    title: format!("Change {} on {}", change.change_type, change.resolved_path),
                    detail: format!(
                        "Original: {}, Before: {:?}, After: {:?}",
                        change.original_path, change.before_blob, change.after_blob
                    ),
                    kind: "CHANGE_BLOB".to_string(),
                });
                seq += 1;
            }
        }

        TraceTimelineView {
            batch_id: record.batch_id.to_string(),
            project_id: record.project_id.to_string(),
            workspace_id: record.workspace_id.to_string(),
            batch_state: record.batch_state.clone(),
            head_revision: record.head_revision,
            timeline,
        }
    }
}
