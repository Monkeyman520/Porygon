use domain::{AuditEventId, OperationId, OperationState, ProjectId};
use protocol::{ErrorCategory, ProtocolError, ResultEnvelope, RiskGrade};
use serde_json::json;
use time::OffsetDateTime;

#[test]
fn test_result_envelope_serialization_roundtrip() {
    let now = OffsetDateTime::now_utc();
    let op_id = OperationId::new_v7();
    let proj_id = ProjectId::new_v7();
    let audit_id = AuditEventId::new_v7();

    let mut envelope = ResultEnvelope::new(
        "req-12345",
        op_id,
        proj_id,
        "write_file",
        OperationState::Succeeded,
        now,
        "sha256-input-digest",
    );
    envelope.finished_at = Some(now);
    envelope.risk = RiskGrade::Medium;
    envelope.outputs = json!({ "bytes_written": 42 });
    envelope.audit_event_ids.push(audit_id);
    envelope.warnings.push("soft-warning".to_string());

    let serialized = serde_json::to_string_pretty(&envelope).unwrap();
    let deserialized: ResultEnvelope = serde_json::from_str(&serialized).unwrap();

    assert_eq!(deserialized.schema_version, "1.0");
    assert_eq!(deserialized.request_id, "req-12345");
    assert_eq!(deserialized.operation_id, op_id);
    assert_eq!(deserialized.project_id, proj_id);
    assert_eq!(deserialized.status, OperationState::Succeeded);
    assert_eq!(deserialized.risk, RiskGrade::Medium);
    assert_eq!(deserialized.audit_event_ids, vec![audit_id]);
}

#[test]
fn test_protocol_error_retryability() {
    let transient =
        ProtocolError::new("ERR_IO_TIMEOUT", ErrorCategory::TransientFailure, "timeout");
    assert!(transient.retryable);

    let permanent = ProtocolError::new("ERR_INVALID_PATH", ErrorCategory::InvalidInput, "bad path");
    assert!(!permanent.retryable);
}
