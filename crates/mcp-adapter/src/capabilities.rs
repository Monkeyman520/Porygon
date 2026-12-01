use serde::{Deserialize, Serialize};

/// Tool definition advertised via `tools/list` (Spec §20, §21.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: serde_json::Value,
}

/// Dynamic capability advertiser.
/// Explicitly omits `shell`, `exec`, `approve`, `reveal`, and `register_project`.
pub struct CapabilityRegistry;

impl CapabilityRegistry {
    /// Returns the list of permitted Agent tools.
    pub fn list_tools() -> Vec<ToolDefinition> {
        vec![
            ToolDefinition {
                name: "read_file".to_string(),
                description: "Read file content from the batch virtual filesystem".to_string(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Project-relative path" },
                        "batch_id": { "type": "string", "description": "Optional explicit batch UUID (defaults to active batch)" },
                        "byte_range": { "type": "array", "items": { "type": "integer" } },
                        "line_range": { "type": "array", "items": { "type": "integer" } }
                    },
                    "required": ["path"]
                }),
            },
            ToolDefinition {
                name: "write_file".to_string(),
                description: "Write or update file content in the batch virtual filesystem with optimistic concurrency".to_string(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Project-relative path" },
                        "batch_id": { "type": "string", "description": "Optional explicit batch UUID (defaults to active batch)" },
                        "expected_before_token": { "type": "string", "description": "Expected prior version token or 'nonexistent'" },
                        "content": { "type": "string", "description": "File text content" },
                        "action": { "type": "string", "enum": ["create", "replace", "patch", "delete"], "description": "Optional explicit write action" },
                        "search_content": { "type": "string", "description": "Unique search text when action is 'patch'" }
                    },
                    "required": ["path", "expected_before_token", "content"]
                }),
            },
            ToolDefinition {
                name: "git".to_string(),
                description: "Execute structured Git inspection and worktree commit operations".to_string(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["status", "diff", "head_commit", "log"] },
                        "batch_id": { "type": "string", "description": "Optional explicit batch UUID" }
                    },
                    "required": ["action"]
                }),
            },
            ToolDefinition {
                name: "monty".to_string(),
                description: "Dispatch generated code transformations to the daemon's sandboxed Monty worker pool".to_string(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "code": { "type": "string", "description": "Python-compatible transformation program" },
                        "inputs": { "type": "object", "description": "Key-value input parameters" }
                    },
                    "required": ["code"]
                }),
            },
            ToolDefinition {
                name: "batch".to_string(),
                description: "Manage batch lifecycle (create, status, prepare, seal, abort)".to_string(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["create", "status", "prepare", "seal", "abort"] },
                        "batch_id": { "type": "string" }
                    },
                    "required": ["action"]
                }),
            },
        ]
    }

    /// Checks if a tool is permitted. Returns false for shell/exec/approve/reveal/register_project.
    pub fn is_tool_permitted(name: &str) -> bool {
        matches!(name, "read_file" | "write_file" | "git" | "monty" | "batch")
    }
}
