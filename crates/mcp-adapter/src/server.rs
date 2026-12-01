use crate::capabilities::CapabilityRegistry;
use crate::client::AgentClient;
use crate::protocol::{JsonRpcRequest, JsonRpcResponse};
use crate::tools::{batch, git, monty, read_file, write_file};
use domain::{BatchId, ClientRequestId};
use std::io::{BufRead, Write};

/// Stdio JSON-RPC server processing MCP requests.
/// Strict requirement: logs exclusively to stderr; stdout is 100% reserved for protocol messages.
pub struct McpStdioServer {
    client: AgentClient,
    current_batch_id: Option<BatchId>,
}

impl McpStdioServer {
    pub fn new(client: AgentClient) -> Self {
        Self {
            client,
            current_batch_id: None,
        }
    }

    pub fn with_batch(mut self, batch_id: BatchId) -> Self {
        self.current_batch_id = Some(batch_id);
        self
    }

    /// Handles a single MCP JSON-RPC request and returns the JSON-RPC response, or None if it's a notification.
    pub fn handle_request(&mut self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        let req_id = match &req.id {
            Some(id) => id.clone(),
            None => {
                // MCP notification (e.g. notifications/cancelled or initialized)
                eprintln!("[mcp-adapter] received notification: {}", req.method);
                return None;
            }
        };

        match req.method.as_str() {
            "initialize" => {
                let result = serde_json::json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "porygon-mcp-adapter",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                });
                Some(JsonRpcResponse::success(req_id, result))
            }
            "tools/list" => {
                let tools = CapabilityRegistry::list_tools();
                let result = serde_json::json!({
                    "tools": tools
                });
                Some(JsonRpcResponse::success(req_id, result))
            }
            "tools/call" => {
                let params = req.params.unwrap_or(serde_json::Value::Null);
                let tool_name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);

                // Disallow unadvertised / forbidden tools
                if !CapabilityRegistry::is_tool_permitted(tool_name) {
                    eprintln!("[mcp-adapter] rejected call to unadvertised tool: {tool_name}");
                    return Some(JsonRpcResponse::error(
                        req_id,
                        -32601,
                        format!("Tool '{tool_name}' not found or capability not permitted"),
                    ));
                }

                let client_req_id = arguments
                    .get("client_request_id")
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        params
                            .get("_meta")
                            .and_then(|m| m.get("client_request_id"))
                            .and_then(|v| v.as_str())
                    })
                    .map(|s| ClientRequestId::new(s.to_string()))
                    .unwrap_or_else(|| {
                        ClientRequestId::new(format!("mcp-call-{}", uuid::Uuid::now_v7()))
                    });

                let batch_action = if tool_name == "batch" {
                    arguments
                        .get("action")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                } else {
                    None
                };

                let call_res = match tool_name {
                    "read_file" => read_file::handle_read_file(
                        &self.client,
                        self.current_batch_id,
                        client_req_id,
                        arguments,
                    ),
                    "write_file" => write_file::handle_write_file(
                        &self.client,
                        self.current_batch_id,
                        client_req_id,
                        arguments,
                    ),
                    "git" => git::handle_git(
                        &self.client,
                        self.current_batch_id,
                        client_req_id,
                        arguments,
                    ),
                    "monty" => monty::handle_monty(
                        &self.client,
                        self.current_batch_id,
                        client_req_id,
                        arguments,
                    ),
                    "batch" => batch::handle_batch(
                        &self.client,
                        self.current_batch_id,
                        client_req_id,
                        arguments,
                    ),
                    _ => unreachable!(),
                };

                match call_res {
                    Ok(val) => {
                        if let Some(ref action) = batch_action {
                            if action == "create" {
                                if let Some(bid_str) = val
                                    .get("result")
                                    .and_then(|r| r.get("batch_id"))
                                    .and_then(|v| v.as_str())
                                {
                                    if let Ok(u) = uuid::Uuid::parse_str(bid_str) {
                                        self.current_batch_id = Some(BatchId::from_uuid(u));
                                    }
                                }
                            } else if action == "abort" {
                                self.current_batch_id = None;
                            }
                        }
                        let result = serde_json::json!({
                            "content": [
                                {
                                    "type": "text",
                                    "text": serde_json::to_string_pretty(&val).unwrap_or_default()
                                }
                            ],
                            "isError": false
                        });
                        Some(JsonRpcResponse::success(req_id, result))
                    }
                    Err(e) => {
                        eprintln!("[mcp-adapter] tool execution error for '{tool_name}': {e}");
                        let (error_text, error_code) = match &e {
                            crate::client::AgentClientError::Daemon { code, message } => {
                                if code == "PROJECT_NOT_FOUND" {
                                    eprintln!(
                                        "[mcp-adapter] Error: Project '{}' is not registered in the daemon. Run 'porygon project register' to register this workspace.",
                                        self.client.project_id()
                                    );
                                }
                                (message.clone(), Some(code.clone()))
                            }
                            _ => (e.to_string(), None),
                        };

                        let mut result = serde_json::json!({
                            "content": [
                                {
                                    "type": "text",
                                    "text": format!("Error executing {tool_name}: {error_text}")
                                }
                            ],
                            "isError": true
                        });

                        if let Some(code) = error_code {
                            result["_meta"] = serde_json::json!({ "error_code": code });
                        }

                        Some(JsonRpcResponse::success(req_id, result))
                    }
                }
            }
            "ping" => Some(JsonRpcResponse::success(req_id, serde_json::json!({}))),
            other => {
                eprintln!("[mcp-adapter] unsupported JSON-RPC method: {other}");
                Some(JsonRpcResponse::error(
                    req_id,
                    -32601,
                    format!("Method not found: {other}"),
                ))
            }
        }
    }

    /// Serves lines from `reader` and writes responses to `writer`.
    /// Exits cleanly on EOF without terminating daemon operations.
    pub fn run_stdio<R: BufRead, W: Write>(
        &mut self,
        reader: R,
        mut writer: W,
    ) -> std::io::Result<()> {
        for line in reader.lines() {
            let line = match line {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("[mcp-adapter] read error on stdin: {e}");
                    break;
                }
            };

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("[mcp-adapter] parse error: {e} for line: {trimmed}");
                    let err_resp = JsonRpcResponse::error(
                        serde_json::Value::Null,
                        -32700,
                        format!("Parse error: {e}"),
                    );
                    let mut serialized = serde_json::to_string(&err_resp).unwrap_or_default();
                    serialized.push('\n');
                    writer.write_all(serialized.as_bytes())?;
                    writer.flush()?;
                    continue;
                }
            };

            if let Some(resp) = self.handle_request(req) {
                let mut serialized = serde_json::to_string(&resp).unwrap_or_default();
                serialized.push('\n');
                writer.write_all(serialized.as_bytes())?;
                writer.flush()?;
            }
        }

        eprintln!("[mcp-adapter] stdin EOF reached, adapter shutting down");
        Ok(())
    }
}
