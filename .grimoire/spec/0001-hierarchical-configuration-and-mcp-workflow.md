# Spec 0001: Hierarchical Configuration and Safe MCP Workflow

**Status:** Completed
**Date:** 2026-09-10
**ADR Reference:** `.grimoire/adr/0001-hierarchical-configuration-and-mcp-workflow.md`

## 1. Requirements

1. **R1: Hierarchical Configuration Resolution**
   - Provide a deterministic configuration hierarchy:
     $$\text{CLI Flags} > \text{Environment Variables} > \text{Project Config} > \text{Global Config} > \text{Default Values}$$
   - Global configuration resides at standard OS locations:
     - Windows: `%LOCALAPPDATA%\Porygon\config.toml`
     - Linux / macOS: `~/.config/porygon/config.toml` (XDG compliant)
   - Project configuration resides in the workspace root at `.porygon/config.toml` (primary) or `porygon.toml` (fallback).

2. **R2: Untrusted Project Configuration Hardening**
   - Project configurations are treated as untrusted input.
   - A strict typed allowlist (`#[serde(deny_unknown_fields)]`) governs project overrides: project configs MAY override `project.name`, `project.id` (UUIDv7), `mcp.allowed_tools`, and `mcp.disabled_tools`.
   - Project configs MUST NOT override daemon IPC endpoint paths, security grades, confinement roots, auth credentials, or sandbox resource quotas. Any unknown or forbidden key yields `ConfigError::SecurityViolation`.

3. **R3: Streamlined MCP Invocation & Two-Tier Registration Validation**
   - Eliminate requirement for users to manually supply UUID environment variables (`PROJECT_ID`, `WORKSPACE_ID`).
   - `mcp-adapter` MUST support an explicit `--project-root <path>` CLI argument (used by generated MCP client configurations) and fall back to upward directory discovery from `std::env::current_dir()`.
   - **Tier 1 (Startup Local Authority Fail-Fast):** If no local authoritative `project_id` is found in resolved config, `mcp-adapter` MUST terminate immediately on startup with exit code 1, emitting an actionable diagnostic to `stderr` directing the user to run `porygon project register`, and emitting strictly 0 bytes to `stdout`.
   - **Tier 2 (Per-Call Daemon Registration Verification):** In `state-store/src/handlers.rs`, `handlers::admit_operation` MUST explicitly verify project existence (`SELECT 1 FROM projects WHERE project_id = ?1`) and return typed `StateStoreError::ProjectNotFound(ProjectId)` if unregistered. Additionally, on SQLite connection initialization in `state-store/src/actor.rs`, `PRAGMA foreign_keys = ON;` MUST be executed as connection-level defense-in-depth. When an operation references an unregistered `project_id`, the coordinator maps this to `CoordinatorError::ProjectNotFound`, which the Agent dispatcher maps to an Agent IPC error with string code `code: "PROJECT_NOT_FOUND"` (never parsing human-readable error text). The MCP adapter intercepts this Agent IPC error to emit an actionable diagnostic to `stderr` and return an MCP CallToolResult with `isError: true` and `_meta.error_code = "PROJECT_NOT_FOUND"`.

4. **R4: Human-Only Project Registration & Client Configuration CLI**
   - The trusted CLI (`crates/cli`) MUST provide a unified executable (`porygon`, binary defined in `crates/cli/Cargo.toml` pointing to `src/main.rs`).
   - `porygon project register [path]` connects to the daemon's Trusted Control endpoint to probe workspace volume, record Git identity, register the project/workspace in the state store, and write the authoritative `project_id` to `.porygon/config.toml`.
   - `porygon mcp serve` dispatches directly to `mcp_adapter::server::McpStdioServer` (with dependency direction strictly `cli -> mcp-adapter`, avoiding duplicate protocol code).
   - `porygon mcp print-config [--client <name>] [--project-root <path>]` generates ready-to-use JSON blocks for Claude Desktop, Cursor, and Zed passing the explicit `--project-root` argument with fallback `cwd`.

5. **R5: Request ID Preservation for Stdio Tool Call Deduplication**
   - `mcp-adapter/src/server.rs` MUST inspect MCP `tools/call` parameters for a client-provided `client_request_id` (or `_meta.client_request_id`) before generating a fallback token.
   - Retried tool calls bearing the same request ID MUST be forwarded to the daemon Agent dispatcher with the identical `ClientRequestId` to satisfy the idempotent retry acceptance requirement.

---

## 2. Solution Architecture

### 2.1 Configuration Schema and Merging
Shared configuration engine (`crates/config`):
```rust
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GlobalConfig {
    pub daemon: DaemonConfig,
    pub mcp: GlobalMcpConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    pub project: ProjectMetaConfig,
    pub mcp: ProjectMcpConfig,
}

#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub daemon_endpoint: String,
    pub operator_principal: String,
    pub project_id: Option<ProjectId>,
    pub workspace_id: Option<WorkspaceId>,
    pub project_root: Option<PathBuf>,
    pub allowed_tools: Vec<String>,
}
```

### 2.2 Daemon Registration and Stable Protocol Error
In `crates/state-store/src/actor.rs`:
```rust
// Explicitly enforce foreign keys on long-lived actor connection
conn.execute_batch("PRAGMA foreign_keys = ON;")?;
```
In `crates/daemon/src/ipc/agent_dispatcher.rs`:
```rust
match self.coordinator.handle_admit_operation(...) {
    Ok((op_id, state)) => AgentRpcResponse::ok(...),
    Err(CoordinatorError::ProjectNotFound(id)) => {
        AgentRpcResponse::err(
            req_id,
            "PROJECT_NOT_FOUND",
            format!("Project '{id}' is not registered with the daemon"),
            false,
        )
    }
    Err(e) => AgentRpcResponse::err(req_id, "ADMISSION_FAILED", e.to_string(), false),
}
```

### 2.3 Protocol Separation: Agent IPC vs MCP Tool Execution
- **Agent IPC Protocol (Daemon <-> Adapter):**
  Uses `AgentRpcResponse` with `error: Some(AgentRpcError { code: "PROJECT_NOT_FOUND", message, retryable: false })`. The error code is a stable `String`.
- **MCP Protocol (Adapter <-> LLM Host):**
  - Tool execution failure: Returns a JSON-RPC success response whose `result` is an MCP CallToolResult object preserving the structural error code in `_meta`:

```json
{
  "content": [
    {
      "type": "text",
      "text": "Error: Project '...' is not registered with the Porygon daemon. Run 'porygon project register' to register this workspace."
    }
  ],
  "_meta": {
    "error_code": "PROJECT_NOT_FOUND"
  },
  "isError": true
}
```

  - Standard JSON-RPC protocol error: Reserved for framing/transport/method-dispatch failures, using numeric `code: i64` (e.g. `-32601` method not found).
  - Wire Shape Testing: The test suite MUST test both wire shapes independently:
    1. Agent IPC stream asserts `AgentRpcResponse` carries `error.code = "PROJECT_NOT_FOUND"`.
    2. Stdio MCP stream asserts JSON-RPC result carries `isError = true` and `_meta.error_code = "PROJECT_NOT_FOUND"`.

### 2.4 Idempotency in MCP `tools/call`
In `mcp-adapter/src/server.rs`:
```rust
let client_req_id = if let Some(id) = arguments.get("client_request_id").and_then(|v| v.as_str()) {
    ClientRequestId::new(id)
} else if let Some(id) = meta.get("client_request_id").and_then(|v| v.as_str()) {
    ClientRequestId::new(id)
} else {
    ClientRequestId::new(format!("mcp-call-{}", uuid::Uuid::now_v7()))
};
```

---

## 3. End-to-End Test Cases

1. **E2E-1: Configuration Precedence**
   - Assert `CLI > Env > Project > Global > Defaults` independently per field.
2. **E2E-2: Untrusted Project Override Rejection**
   - Untrusted `.porygon/config.toml` specifying `[daemon] endpoint = ...` triggers `ConfigError::SecurityViolation`.
3. **E2E-3: Two-Tier Registration Validation**
   - Tier 1: Launch in unconfigured directory without local project ID -> fails fast at startup with exit code 1, stderr diagnostic, 0 bytes on stdout.
   - Tier 2: Launch with un-registered UUID in TOML -> first `tools/call` receives Agent IPC `"PROJECT_NOT_FOUND"`, logs remediation to stderr, and returns MCP result with `isError: true` and `_meta.error_code = "PROJECT_NOT_FOUND"`.
4. **E2E-4: True Stdio Idempotent Retry via MCP `tools/call`**
   - Send two sequential MCP `tools/call` requests over stdio stream with identical `client_request_id`.
   - Assert daemon dispatcher receives identical `ClientRequestId` on both calls and state store admits exactly one operation.

---

## 4. Seams and Propagation Layers

- **Layer 1 (Configuration Engine - `crates/config`):**
  - Public API: `resolve_config(cli: &CliOptions, root: Option<&Path>) -> Result<ResolvedConfig, ConfigError>`.
  - Path resolution: `%LOCALAPPDATA%\Porygon\config.toml` (Windows) and `~/.config/porygon/config.toml` (Unix/macOS).
  - Hardening: Untrusted project configs strictly reject forbidden/unknown keys (`deny_unknown_fields`), returning `ConfigError::SecurityViolation`.
- **Layer 2 (State Store - `crates/state-store`):**
  - Actor connection: `run_actor` in `actor.rs` executes `PRAGMA foreign_keys = ON;` on the writer SQLite connection.
  - Explicit existence verification: `handlers::admit_operation` executes `SELECT 1 FROM projects WHERE project_id = ?1`. If absent, returns typed `StateStoreError::ProjectNotFound(ProjectId)`.
  - Verification: Automated test proves the writer connection rejects operations referencing non-existent projects with `ProjectNotFound`.
- **Layer 3 (Daemon Coordinator & Dispatcher - `crates/daemon`):**
  - Coordinator: `handle_admit_operation` maps `StateStoreError::ProjectNotFound(id)` to typed `CoordinatorError::ProjectNotFound(id)`.
  - Dispatcher: `agent_dispatcher.rs` maps `CoordinatorError::ProjectNotFound` to stable Agent IPC string error code `"PROJECT_NOT_FOUND"`.
- **Layer 4 (MCP Adapter - `crates/mcp-adapter`):**
  - Startup (Tier 1): Inspects `resolved.project_id`. If absent, immediately exits with code 1, emitting diagnostic to `stderr` and 0 bytes to `stdout`.
  - Per-Call (Tier 2): Intercepts Agent IPC `"PROJECT_NOT_FOUND"`, logs remediation message to `stderr`, and returns a clean MCP tool result with `isError: true` and `_meta.error_code = "PROJECT_NOT_FOUND"`.
  - Deduplication: Extracts `client_request_id` from `arguments` or `_meta` before generating fallback UUIDs.
- **Layer 5 (Trusted CLI - `crates/cli`):**
  - Executable: `porygon` binary defined in `crates/cli/Cargo.toml` (`src/main.rs`).
  - Dependency direction: Strictly `cli -> mcp-adapter` (never reverse).
  - Subcommands: `project register` writes `.porygon/config.toml`; `mcp serve` delegates directly to `mcp-adapter`; `mcp print-config` emits client JSON with explicit `--project-root` and `cwd`.
- **Layer 6 (Conformance & Test Suite - `crates/mcp-adapter/tests`):**
  - Verifies precedence matrix, untrusted override rejection, actor FK enforcement, startup fail-fast purity, and true stdio dual-call idempotent deduplication.

---

## 5. Out of Scope

- Dynamic daemon reconfiguration without process reload.
- MCP transport protocols other than Stdio (e.g. SSE).
- Direct Agent-side project auto-registration.
