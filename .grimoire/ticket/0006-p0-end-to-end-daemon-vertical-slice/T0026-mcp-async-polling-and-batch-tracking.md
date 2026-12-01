# MCP Adapter Async Operation Polling and Batch Tracking

**Ticket ID:** T0026
**Source:** [Spec 0002](../../spec/0002-p0-end-to-end-daemon-vertical-slice.md) (R3), [ADR 0002](../../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md)
**Status:** Done

## Goal

Update `crates/mcp-adapter` so MCP tool calls (`batch`, `read_file`, `write_file`, `git`) seamlessly wait for asynchronous daemon worker execution by polling `get_operation_status` until a terminal state, automatically track the active `batch_id` across tool calls, and preserve disconnect-safety and `client_request_id` idempotency.

## Affected Surfaces

- `crates/mcp-adapter/src/client.rs` — add `call_and_wait(...)` (admit via non-blocking Agent IPC, then poll `get_operation_status` with backoff and configurable timeout until `Succeeded`, `Failed`, `Cancelled`, or `RecoveryRequired`); refresh cached `SessionToken` cleanly if expired or if the daemon restarts.
- `crates/mcp-adapter/src/server.rs` — update `McpStdioServer` to record `self.current_batch_id` from completed `batch(action="create")` results and clear it on `batch(action="abort")`/`batch(action="seal")` as appropriate, while still allowing explicit per-call `batch_id` overrides.
- `crates/mcp-adapter/src/tools/{batch,read_file,write_file,git}.rs` & `crates/mcp-adapter/src/capabilities.rs` — add optional `batch_id` field to `read_file`, `write_file`, and `git` schemas/args; ensure `write_file` supports creating new files and replacing existing files cleanly; map terminal `Failed`/`RecoveryRequired`/timeout states to structured MCP `CallToolResult` with `isError: true`.

## Approach

- Keep Agent IPC admission completely non-blocking per ADR 0002: `AgentClient` sends the mutating/read tool request once with the preserved `client_request_id`, receives `operation_id`, and polls `get_operation_status` (short initial interval with bounded backoff up to configurable timeout).
- Never send `cancel_operation` on stdio EOF or client disconnect (preserving disconnect-safety per Architecture Spec §6/§8.1).
- Retain fast-fail behavior when the daemon returns `PROJECT_NOT_FOUND` (Spec 0001 Tier 2) without unnecessary polling.

## Dependencies and Coordination

- **Blocked by:** `T0024` (requires `Queued` admission semantics and durable operation status lookups).
- **Blocks:** `T0029` (dual-process E2E smoke test drives `porygon mcp serve` over stdio).
- **Coordination risks:** Shares Agent IPC tool result payload expectations with `T0025` (`batch_create` returning `batch_id`, `read_file` returning file content/before_token, `git` returning stdout/stderr); verify against `AgentRpcResponse` contract in `crates/daemon/src/ipc/agent_protocol.rs`.

## Acceptance

- [ ] An MCP `tools/call` for `batch(create)` polls until `Succeeded`, returns the created `batch_id`, and updates `McpStdioServer::current_batch_id`.
- [ ] Subsequent `read_file`, `write_file`, and `git` calls succeed using either the tracked `current_batch_id` or an explicit `batch_id` argument and return real worker outputs (not `Received` placeholders).
- [ ] Terminal worker errors (`Failed`) and polling timeouts return structured MCP `CallToolResult` with `isError: true` and actionable diagnostics without breaking JSON-RPC framing.
- [ ] Closing MCP stdin while an operation is `Queued`/`Running` does not cancel the operation in the daemon; retrying with the same `client_request_id` still deduplicates cleanly.
- [ ] Existing `Spec 0001` two-tier registration validation and idempotent retry tests continue to pass.

## Out of Scope

- Synchronous server-side `wait_operation` or multi-instance Windows Named Pipe changes (explicitly deferred per Spec 0002 Out of Scope).
- MCP transports other than stdio.
