#![allow(unused)]
use cli::{ApprovalCommand, ControlClient, OutputFormat, QueryCommand, escape_terminal_string};
use domain::{BatchId, OperationId, ProjectId, WorkspaceId};
use state_store::{CausalChangeRecord, CausalOperationTrace, CausalTraceRecord};

#[test]
fn test_query_formats_json_and_table_parity() {
    let trace = CausalTraceRecord {
        batch_id: BatchId::new_v7(),
        project_id: ProjectId::new_v7(),
        workspace_id: WorkspaceId::new_v7(),
        batch_state: "SEALED".to_string(),
        base_commit_hash: Some("commit-base".to_string()),
        head_revision: 2,
        operations: vec![CausalOperationTrace {
            operation_id: OperationId::new_v7(),
            state: "SUCCEEDED".to_string(),
            client_request_id: "cr-1".to_string(),
            changes: vec![CausalChangeRecord {
                change_id: "cb-1".to_string(),
                sequence: 1,
                change_type: "Replace".to_string(),
                original_path: "src/main.rs".to_string(),
                resolved_path: "src/main.rs".to_string(),
                before_blob: Some("hash-before".to_string()),
                after_blob: Some("hash-after".to_string()),
                format_decision_source: Some("editorconfig".to_string()),
                attempt_id: Some("att-1".to_string()),
            }],
        }],
        approvals: Vec::new(),
        audit_events: Vec::new(),
    };

    // 1. JSON format verification
    let json_output = QueryCommand::render_trace(&trace, OutputFormat::Json);
    let parsed: serde_json::Value = serde_json::from_str(&json_output).unwrap();
    assert_eq!(parsed["batch_state"], "SEALED");
    assert_eq!(parsed["operations"][0]["client_request_id"], "cr-1");

    // 2. JSONL format verification
    let jsonl_output = QueryCommand::render_trace(&trace, OutputFormat::Jsonl);
    assert!(!jsonl_output.contains('\n') || jsonl_output.lines().count() == 1);
    let parsed_l: serde_json::Value = serde_json::from_str(&jsonl_output).unwrap();
    assert_eq!(parsed_l["head_revision"], 2);

    // 3. Table format verification
    let table_output = QueryCommand::render_trace(&trace, OutputFormat::Table);
    assert!(table_output.contains("src/main.rs"));
    assert!(table_output.contains("SUCCEEDED"));
    assert!(table_output.contains("Replace"));
}

#[test]
fn test_terminal_escaping_neutralizes_ansi_and_bidi() {
    // Malicious input containing ANSI cursor/color codes and bidi override controls
    let malicious = "evil\x1b[31mred\x1b[0m_\u{202e}reversed\u{200e}_normal";
    let escaped = escape_terminal_string(malicious);

    // Verify ANSI escape characters are escaped
    assert!(!escaped.contains('\x1b'));
    assert!(escaped.contains("\\x1b["));

    // Verify bidi override characters are escaped
    assert!(!escaped.contains('\u{202e}'));
    assert!(escaped.contains("\\u{202e}"));
    assert!(escaped.contains("\\u{200e}"));
}
