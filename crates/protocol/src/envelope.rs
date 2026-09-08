use crate::error::ProtocolError;
use domain::{AuditEventId, BatchId, OperationId, OperationState, ProjectId, WorkspaceId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

/// Security risk rating associated with an admitted operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RiskGrade {
    Low,
    Medium,
    High,
    Critical,
}

/// Versioned result envelope returned for all tool operations according to Spec §21.3.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultEnvelope {
    pub schema_version: String,
    pub request_id: String,
    pub operation_id: OperationId,
    pub batch_id: Option<BatchId>,
    pub project_id: ProjectId,
    pub workspace_id: Option<WorkspaceId>,
    pub tool: String,
    pub status: OperationState,
    pub risk: RiskGrade,
    pub attempt: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option", default)]
    pub finished_at: Option<OffsetDateTime>,
    pub inputs_digest: String,
    pub outputs: Value,
    pub artifacts: Vec<String>,
    pub audit_event_ids: Vec<AuditEventId>,
    pub warnings: Vec<String>,
    pub error: Option<ProtocolError>,
    pub recovery_action: Option<String>,
}

impl ResultEnvelope {
    pub const CURRENT_SCHEMA_VERSION: &'static str = "1.0";

    pub fn new(
        request_id: impl Into<String>,
        operation_id: OperationId,
        project_id: ProjectId,
        tool: impl Into<String>,
        status: OperationState,
        started_at: OffsetDateTime,
        inputs_digest: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION.to_string(),
            request_id: request_id.into(),
            operation_id,
            batch_id: None,
            project_id,
            workspace_id: None,
            tool: tool.into(),
            status,
            risk: RiskGrade::Low,
            attempt: 1,
            started_at,
            finished_at: None,
            inputs_digest: inputs_digest.into(),
            outputs: Value::Null,
            artifacts: Vec::new(),
            audit_event_ids: Vec::new(),
            warnings: Vec::new(),
            error: None,
            recovery_action: None,
        }
    }
}
