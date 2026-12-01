# P0 End-to-End Runnable Daemon Vertical Slice

**Source:** [Spec 0002](../../spec/0002-p0-end-to-end-daemon-vertical-slice.md), [ADR 0002](../../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md), [ADR 0001](../../adr/0001-hierarchical-configuration-and-mcp-workflow.md)
**Ticket folder:** `.grimoire/ticket/0006-p0-end-to-end-daemon-vertical-slice/`

## Overview

Close the gap between Porygon's tested library crates and a runnable local software system that Claude Desktop, Cursor, and terminal operators can use end-to-end:

- Durable operation payload persistence, fenced `QUEUED` claiming, durable approvals, and targeted runtime bug fixes (`T0024`).
- Lazy Git baseline fallback in `BatchVfs` and a fenced background worker loop executing `batch_*`, `read_file`, `write_file`, `git`, and `publish_batch` (`T0025`).
- Non-blocking async admission with `mcp-adapter` polling and automatic batch tracking (`T0026`).
- Complete Trusted Control RPC routes (`approve_batch`, `publish_batch`, `reveal_secret`, `backup`, `run_gc`, UI inspection) and full `porygon` CLI + live `ControlUiServer` wiring (`T0027`).
- Extended daemon configuration, persisted key bootstrap, ordered `daemon-lifecycle.md` startup/shutdown, and dual-entry executables `porygon-daemon` + `porygon daemon run` (`T0028`).
- Real dual-process end-to-end smoke suite verifying daemon boot, registration, MCP edits/seal, approval/publish disk flush, causal trace query, control commands, and restart/tamper integrity (`T0029`).

## Delivery Surfaces

- **Persistence & Recovery:** `crates/state-store` (Migration 10, `claim_next_queued_operation`, `approvals`, workspace/batch lookups, `wal_checkpoint`), `crates/publisher` (`PublishEngine` via `StateStoreWriter`), `crates/application` (`ActivePermit` release, `run_startup_sequence` workspace-root resolution, `verify_method_permission`).
- **Execution & VFS:** `crates/workspace-engine` (`BatchVfs` Lazy Git Baseline Fallback, fenced `BatchHeadCommitter`), `crates/scheduler` (`WorkerLoop` with `Arc<StateStoreWriter>`), `crates/daemon` (`ToolExecutor` wiring `workspace-engine`, `content-store`, `git-engine`, `publisher`, `project-registry`).
- **MCP Adapter:** `crates/mcp-adapter` (`AgentClient` `get_operation_status` polling, `McpStdioServer` `current_batch_id` tracking, optional `batch_id` tool args, `write_file` create/replace handling).
- **Control Plane, CLI & UI:** `crates/daemon/src/ipc/control_dispatcher.rs`, `crates/cli` (`main.rs` mounting `daemon`, `approval`, `backup`, `reveal`, `service`, `ui`, `gc`), `crates/control-ui` (live `ControlClient` data).
- **Config, Keys & Daemon Entrypoints:** `crates/config`, `crates/platform-fs` (persisted key store), `crates/daemon/src/runner.rs` + `crates/daemon/src/main.rs` (`porygon-daemon`).
- **E2E Verification:** Dual-process integration tests (`tests/` / `crates/conformance-tests`).

## Dependencies

| Producer | Consumer | Why consumer cannot proceed first |
| --- | --- | --- |
| T0024 | T0025 | Worker loop requires Migration 10 (`operations.method`/`payload_json`), `claim_next_queued_operation` CAS, and `PublishEngine` writer routing |
| T0024 | T0026 | MCP polling expects newly admitted tool operations to transition to `Queued` and retain stable status lookup semantics |
| T0024 | T0027 | Control RPCs (`approve_batch`/`publish_batch`/inspection) require persisted `approvals` table, workspace/batch queries, and `PublishEngine` writer path |
| T0024 | T0028 | Daemon startup/shutdown requires `wal_checkpoint`, `run_startup_sequence` workspace-root fix, and `ActivePermit` cleanup |
| T0025 | T0028 | Shared `daemon::run_daemon` composition root must launch and gracefully stop the background `WorkerLoop` |
| T0027 | T0028 | Shared `daemon::run_daemon` serves the completed Control RPC surface and `porygon daemon run` integrates into `crates/cli/src/main.rs` |
| T0025 | T0029 | E2E smoke test verifies real background execution of `batch_*`, `read_file`, `write_file`, `git`, and `publish_batch` |
| T0026 | T0029 | E2E smoke test drives `porygon mcp serve` over stdio and expects polled terminal tool responses |
| T0027 | T0029 | E2E smoke test exercises `porygon approval --publish`, `porygon backup`, `porygon gc`, `porygon reveal`, and `porygon ui` |
| T0028 | T0029 | E2E smoke test spawns the real `porygon-daemon` binary and tests graceful shutdown, restart, and `audit.anchor` tamper fail-closed |

## Coordination

| Tickets | Risk | Strategy |
| --- | --- | --- |
| T0025, T0026 | Agent IPC `get_operation_status` response schema & `write_file` payload contract | Pin JSON payload shapes (`batch_id`, `result`, `error`) in `crates/daemon/src/ipc/agent_protocol.rs` per Spec 0002 before parallel edits |
| T0025, T0027 | Shared edits in `crates/daemon/src/coordinator.rs` and `crates/application/src/auth.rs` | `T0025` owns worker/executor wiring; `T0027` owns `control_dispatcher.rs` routes and control method allowlist |
| T0027, T0028 | Shared edits in `crates/cli/src/main.rs` and `crates/cli/Cargo.toml` | Sequence `T0028` CLI `daemon run` registration after `T0027` mounts operator subcommands (already reflected in dependencies) |

## Recommended Order

1. **Wave 1 (Foundation):** `T0024`
2. **Wave 2 (Parallel Core Tracks):** `T0025`, `T0026`, and `T0027` (with the interface coordination above)
3. **Wave 3 (Daemon Runtime & Entrypoints):** `T0028`
4. **Wave 4 (Dual-Process E2E Verification):** `T0029`

```mermaid
flowchart TD
    T0024[T0024 State Store Queue, Approvals & Runtime Fixes] --> T0025[T0025 Lazy Git VFS & Fenced Worker Loop]
    T0024 --> T0026[T0026 MCP Async Polling & Batch Tracking]
    T0024 --> T0027[T0027 Control RPC Routes, CLI & Live UI]
    T0024 --> T0028[T0028 Daemon Config, Keys & Dual-Entry Lifecycle]
    T0025 --> T0028
    T0027 --> T0028
    T0025 --> T0029[T0029 Dual-Process E2E Smoke Suite]
    T0026 --> T0029
    T0027 --> T0029
    T0028 --> T0029
```

## Ticket Index

| Ticket | File | Outcome |
| --- | --- | --- |
| T0024 | [T0024-state-store-queue-approvals-and-runtime-fixes.md](./T0024-state-store-queue-approvals-and-runtime-fixes.md) | Persist operation payloads & approvals, add fenced `QUEUED` claim CAS, fix permit leak, startup workspace-root resolution, and `PublishEngine` writer routing |
| T0025 | [T0025-lazy-git-vfs-and-fenced-worker-loop.md](./T0025-lazy-git-vfs-and-fenced-worker-loop.md) | Add Lazy Git Baseline Fallback to `BatchVfs` and implement fenced background Worker loop for `batch_*`, `read_file`, `write_file`, `git`, and `publish_batch` |
| T0026 | [T0026-mcp-async-polling-and-batch-tracking.md](./T0026-mcp-async-polling-and-batch-tracking.md) | Implement `get_operation_status` polling with timeout in `mcp-adapter`, automatic `current_batch_id` tracking, and `write_file` create/replace support |
| T0027 | [T0027-control-rpc-cli-and-live-ui-wiring.md](./T0027-control-rpc-cli-and-live-ui-wiring.md) | Complete Control RPC routes (`approve_batch`, `publish_batch`, `reveal`, `backup`, `gc`, inspection), mount all `porygon` CLI subcommands, and wire live `ControlUiServer` |
| T0028 | [T0028-daemon-config-keys-and-dual-entry-lifecycle.md](./T0028-daemon-config-keys-and-dual-entry-lifecycle.md) | Extend global daemon config, persist master/HMAC keys, build shared `daemon::run_daemon` lifecycle, and ship `porygon-daemon` + `porygon daemon run` |
| T0029 | [T0029-dual-process-e2e-smoke-suite.md](./T0029-dual-process-e2e-smoke-suite.md) | Verify real dual-process flow (`porygon-daemon`, `project register`, `mcp serve`, `approval --publish`, workspace disk flush, `query trace`, control commands, restart/tamper) |
