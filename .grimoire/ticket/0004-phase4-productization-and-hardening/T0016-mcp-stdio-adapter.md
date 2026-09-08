# T0016: Disposable MCP Stdio Adapter

**Folder:** `.grimoire/ticket/0004-phase4-productization-and-hardening/`  
**Unit reference:** U10 (Part 1, `docs/unified-tool-runtime-plan.md`), Spec §20, §21.1  
**Execution profile:** Protocol adapter, stdio transport

## Goal

Implement the Model Context Protocol (MCP) server over standard I/O as a lightweight, disposable translation layer bridging Agent tool calls to the per-user daemon's Agent IPC endpoint.

## Surfaces

- `crates/mcp-adapter/src/`:
  - `main.rs`: Stdio loop reading JSON-RPC from stdin and writing responses to stdout (logging exclusively to stderr).
  - `client.rs`: Lightweight client connecting to the daemon's local Agent IPC endpoint.
  - `tools/`:
    - `read_file.rs`: Map MCP `read_file` request to daemon `read_file` API.
    - `write_file.rs`: Map MCP `write_file` request with expected prior hash to daemon `write_file` API.
    - `git.rs`: Expose structured Git inspection and worktree commit operations.
    - `monty.rs`: Dispatch generated code transformations to the daemon's Monty pool.
    - `batch.rs`: Batch management (`create`, `status`, `prepare`, `seal`, `abort`).
  - `capabilities.rs`: Advertise tool capabilities, explicitly omitting `shell`, `exec`, and privileged control methods.
- `crates/mcp-adapter/tests/`:
  - `disconnect_and_capabilities.rs`: Verify that closing stdin (EOF) does not terminate or cancel in-flight daemon operations.
  - `protocol_stdout_purity.rs`: Ensure stdout contains zero log lines or non-JSON-RPC text.

## Approach

1. **Strict Stdio Separation:** Stdout is reserved 100% for MCP JSON-RPC protocol messages. All diagnostics, traces, and internal errors must be routed to stderr.
2. **Disposable Lifecycle:** The adapter holds zero durable state. If the Agent terminates the adapter process, the daemon continues executing any admitted operations.
3. **Cancellation Semantics:** An MCP client cancellation message only signals the adapter to stop waiting on the response. The underlying durable operation is not cancelled unless an explicit `cancel_operation` RPC is issued.
4. **Clean Capability Discovery:** The adapter filters capability discovery dynamically, ensuring that human-only control methods and shell execution tools are never advertised to the Agent.

## Dependencies and Coordination

- **Depends on:** Phase 3 (`T0012` Agent IPC, `T0014` Daemon Coordinator).
- **Coordinates with:** `T0019` for cross-adapter conformance testing.

## Acceptance

1. **Disconnect Survival:** Killing the MCP adapter while a 5-second Monty transformation is running does not interrupt daemon execution; a newly spawned adapter can discover the completed operation.
2. **Stdout Purity:** Zero non-JSON bytes appear on stdout across any failure mode (e.g. daemon unreachable, serialization errors, timeouts).
3. **Capability Filtering:** MCP `tools/list` returns only `read_file`, `write_file`, `git`, `monty`, and batch tools; `shell`, `approve`, `reveal`, and `register_project` are absent.
4. **Idempotent Retry:** If the adapter retries a tool call with the same `client_request_id` following a transport glitch, the daemon returns the original operation without duplicate execution.

## Out of Scope

- Hosting the daemon in-process inside the MCP adapter.
- Transport protocols other than stdio (e.g. SSE) in this ticket.
