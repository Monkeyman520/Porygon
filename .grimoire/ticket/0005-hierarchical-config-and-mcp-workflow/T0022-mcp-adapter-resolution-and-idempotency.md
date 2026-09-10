# T0022: MCP Adapter Resolution, Registration Validation, and Idempotency

**Folder:** `.grimoire/ticket/0005-hierarchical-config-and-mcp-workflow/`
**Spec:** `.grimoire/spec/0001-hierarchical-configuration-and-mcp-workflow.md` (R3, R5)
**ADR:** `.grimoire/adr/0001-hierarchical-configuration-and-mcp-workflow.md`
**Status:** Completed

## Goal

Provide robust project resolution and two-tier registration validation for MCP workflows: enable SQLite foreign keys and explicit project existence checks in `state-store` returning typed `ProjectNotFound` errors mapped to `"PROJECT_NOT_FOUND"` protocol codes in `agent_dispatcher`; implement startup local authority fail-fast in `mcp-adapter`; and preserve caller-supplied `client_request_id` in `tools/call` for daemon deduplication.

## Surfaces

- `crates/state-store/`:
  - `src/actor.rs`:
    - In `run_actor` after `Connection::open(&db_path)` (line 447), execute `conn.execute_batch("PRAGMA foreign_keys = ON;")?;` to guarantee connection-local foreign key enforcement.
    - Add `StateStoreError::ProjectNotFound(ProjectId)` variant.
  - `src/handlers.rs`:
    - In `admit_operation`, explicitly query `SELECT 1 FROM projects WHERE project_id = ?1`. If absent, return `Err(StateStoreError::ProjectNotFound(request.project_id))`.
- `crates/daemon/`:
  - `src/coordinator.rs`: Add `CoordinatorError::ProjectNotFound(ProjectId)` variant, mapped from `StateStoreError::ProjectNotFound`.
  - `src/ipc/agent_dispatcher.rs`: In `handle_request`, match on `CoordinatorError::ProjectNotFound(id)` and return `AgentRpcResponse::err(req_id, "PROJECT_NOT_FOUND", format!("Project '{id}' is not registered with the daemon"), false)`.
- `crates/mcp-adapter/`:
  - `src/main.rs`: Parse CLI arguments (`--project-root`, `--endpoint`, `--principal`), call `crates/config::resolve_config`, fail fast on missing local authority (`resolved.project_id.is_none()`).
  - `src/lib.rs`: Expose `run_server(config: ResolvedConfig, stdin, stdout) -> io::Result<()>`.
  - `src/server.rs`:
    - In `tools/call` handler, extract `client_request_id` from `arguments` or `params._meta` before generating a fallback UUID; forward preserved ID to tool handlers.
    - Catch daemon error `AgentClientError::Daemon { code, message }`, log actionable diagnostic to `stderr` on `"PROJECT_NOT_FOUND"` (`"[mcp-adapter] Error: Project '{}' is not registered in the daemon. Run 'porygon project register' to register this workspace."`), and return an MCP CallToolResult with `isError: true`, preserving the error code structurally in `_meta.error_code = code`.
  - `src/client.rs`: Ensure `AgentClient::call` receives and transmits caller-provided `ClientRequestId`.
  - `Cargo.toml`: Add dependency on `config = { path = "../config" }`.

## Approach

1. **Explicit Project Existence in State Store & Daemon Dispatcher:**
   - Add `PRAGMA foreign_keys = ON;` to `actor.rs` connection initialization.
   - In `handlers::admit_operation`, explicitly verify that `request.project_id` exists in the `projects` table before insertion. Return typed `StateStoreError::ProjectNotFound`.
   - In `agent_dispatcher.rs`, return stable Agent IPC error code (`AgentRpcError.code: String = "PROJECT_NOT_FOUND"`) (avoiding human-readable string parsing).
2. **Two-Tier Validation in `mcp-adapter`:**
   - **Tier 1 (Startup Local Authority Fail-Fast):** Startup inspects `resolved.project_id`. If `None`, exit immediately with code 1, emitting diagnostic to `stderr` and 0 bytes to `stdout`.
   - **Tier 2 (Per-Call Daemon Registration Verification):** On receiving `"PROJECT_NOT_FOUND"` from the daemon during tool execution, emit remediation diagnostic to `stderr` and return a clean MCP tool result with `isError: true` and `_meta.error_code = "PROJECT_NOT_FOUND"`.
3. **Idempotent Request ID Extraction:**
   - In `server.rs`, inspect `arguments.client_request_id` then `params._meta.client_request_id`. If present, forward it as `ClientRequestId`. Only generate a fallback UUID if neither is present.

## Dependencies and Coordination

- **Depends on:** `T0020` (uses `crates/config` for shared resolution, never re-parsing TOML manually).
- **Coordinates with:** `crates/daemon` and `crates/state-store`.

## Acceptance

1. **Explicit Project Check in State Store:** Submitting an `admit_operation` request with an unregistered `project_id` returns `StateStoreError::ProjectNotFound`.
2. **Typed Agent IPC Error & MCP Tool Result:** Daemon's `AgentRpcDispatcher` returns an Agent IPC error with string code `code: "PROJECT_NOT_FOUND"` when an operation specifies an unregistered project, and the MCP adapter returns a tool execution result with `isError: true` and `_meta.error_code = "PROJECT_NOT_FOUND"`.
3. **Local Authority Fail-Fast:** Running `mcp-adapter` in an unconfigured directory exits with status 1, writes diagnostic text to `stderr`, and writes zero bytes to `stdout`.
4. **Idempotency Preservation:** A tool call containing `client_request_id: "test-dedup-1"` forwards `"test-dedup-1"` to the daemon Agent dispatcher.

## Out of Scope

- Implementing Agent-side project auto-registration.
