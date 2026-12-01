# P0 End-to-End Runnable Daemon Vertical Slice

**Spec ID:** 0002
**Status:** Implemented
**Date:** 2026-12-01
**Sources:** User P0 vertical-slice request (2026-12-01); [ADR 0001](../adr/0001-hierarchical-configuration-and-mcp-workflow.md); [ADR 0002](../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md); [Spec 0001](./0001-hierarchical-configuration-and-mcp-workflow.md); [daemon-lifecycle.md](../../docs/operations/daemon-lifecycle.md); [publish-recovery.md](../../docs/operations/publish-recovery.md); [backup-restore.md](../../docs/operations/backup-restore.md); [storage-and-recovery.md](../../docs/operations/storage-and-recovery.md)

## Requirements

### R1: Dual-Entry Daemon Executable & Ordered Lifecycle
- Provide a standalone `porygon-daemon` binary in `crates/daemon` and a `porygon daemon run` subcommand in `crates/cli`, both executing one shared library runner (`daemon::run_daemon(...)`).
- Extend `crates/config` global/CLI/env configuration (`GlobalConfig` / `ResolvedConfig`) with daemon server settings (`control_endpoint`, `data_dir`, `quota_bytes`, `recovery_reserve_bytes`, `worker_concurrency`, `ui_port`). Untrusted project configs (`.porygon/config.toml`, `porygon.toml`) MUST retain ADR 0001's strict allowlist and MUST continue to reject any daemon/quota/endpoint override with `ConfigError::SecurityViolation`.
- Enforce the `docs/operations/daemon-lifecycle.md` startup order strictly **before** accepting IPC mutations:
  1. Load resolved configuration and load or initialize persisted daemon keys (master encryption seed + audit HMAC key; Windows DPAPI-protected file, Linux `0600` keyfile or OS Secret Service);
  2. Open `StateStoreWriter` (forward migrations, `PRAGMA foreign_keys = ON`, WAL, `synchronous = FULL`, `PRAGMA integrity_check` must be `ok`);
  3. Verify external `audit.anchor` beside `state.db` against live audit chain tip and database epoch (initialize only on first start of an empty database; halt startup on missing/mismatched anchor or rollback);
  4. Run `StartupReconciliation`: reclaim stale leases, clean dangling temporary blobs, and run publish recovery using each pending batch's real `workspace.canonical_root` resolved from SQLite (correcting the existing bug where `blob_root` was passed as `workspace_root`);
  5. Start the background fenced worker loop and simultaneously bind both Agent IPC and Trusted Control IPC listeners.
- Handle OS termination signals (`Ctrl+C` / `SIGTERM`) with ordered graceful shutdown: stop accepting new IPC mutations → drain/reclaim unclaimed work → stop worker loop & cooperatively cancel transient tasks → release active permits → checkpoint SQLite WAL (`PRAGMA wal_checkpoint(TRUNCATE)`) and flush `audit.anchor` → close SQLite cleanly.
- Keep `DaemonCoordinator::new` free of implicit background worker spawning so existing unit and conformance tests asserting immediate `OperationState::Received` behavior remain green.

### R2: Durable Operation Queueing & Fenced Background Worker Loop
- Persist operation `method` and `payload_json` in `state-store` (new SQLite migration) and persist durable `approvals` records.
- Newly admitted tool operations transition to `Queued` before Agent IPC returns acceptance, preserving idempotent `client_request_id` deduplication.
- Implement a background worker claim/execute loop (`crates/scheduler` + `crates/daemon` / `crates/application`) that:
  - Atomically claims the next `Queued` operation (`WHERE state = 'QUEUED'`) under monotonic `claim_generation` fencing and a bounded lease duration;
  - Transitions `Claimed -> Running` and verifies `expected_generation` on every output stream chunk, `ChangeBlob` linearization commit, and terminal state update (`Succeeded` / `Failed` / `RecoveryRequired`);
  - Always releases the operation's `ActivePermit` upon terminal completion or cleanup (fixing the existing permit leak in `crates/application/src/runtime.rs`).
- Wire the P0 core execution handlers:
  - `batch_create` → create immutable-baseline batch via `project-registry` (`BaselineCaptureEngine`) and `state-store`, resolving the default `workspace_id` from SQLite via `project_id` whenever `workspace_id` is omitted;
  - `read_file` → `workspace-engine` (`BatchVfs` + `BatchHeadCommitter::read_file`) with **Lazy Git Baseline Fallback** via `ConstrainedGitRunner` against `base_commit_hash` whenever a path is absent from both `change_blobs` and dirty `baseline_entries`;
  - `write_file` → `workspace-engine` (`BatchVfs` + `BatchHeadCommitter::commit_batch_writes` with `expected_generation` fencing) + `content-store`, persisting encrypted blobs and `ChangeBlob`s;
  - `batch_prepare`, `batch_seal`, `batch_abort` → transition batch lifecycle states in `state-store` (validating sealed manifest readiness);
  - `git` / `git_inspect` → `git-engine` (`ConstrainedGitRunner`) returning structured stdout/stderr/exit status;
  - `publish_batch` → `publisher::PublishEngine`, routing `publish_journal` and `publish_barriers` writes through `StateStoreWriter` (eliminating secondary raw `rusqlite::Connection` lock contention).
- Persist per-attempt output streams (`stdout`/`stderr`), `ChangeBlob`s, and terminal `result_json` / `error_json` in `state-store`.

### R3: Async Admission & Polling Contract in `mcp-adapter`
- Agent IPC stays non-blocking: admitting an operation commits it as `Queued` and immediately returns `operation_id`.
- `mcp-adapter` (`AgentClient` and tool handlers) polls `get_operation_status` until the operation reaches a terminal state (`Succeeded`, `Failed`, `Cancelled`, `RecoveryRequired`) or hits a configurable timeout, preserving disconnect-safety (adapter exit/EOF never cancels an admitted operation) and `client_request_id` retry idempotency.
- `McpStdioServer` automatically captures `current_batch_id` when `batch(action="create")` completes and accepts an optional explicit `batch_id` parameter on `read_file`, `write_file`, and `git` tool schemas.
- `write_file` supports creating new files and replacing existing files cleanly via the MCP schema (inferring `Create` when `expected_before_token` indicates nonexistent or explicit action).

### R4: Complete Trusted Control RPC Surface & CLI / UI Wiring
- Extend `crates/daemon/src/ipc/control_dispatcher.rs` and `verify_method_permission` (`crates/application/src/auth.rs`) with full Trusted Control routes:
  - `approve_batch`: constructs/verifies the `CanonicalReviewArtifact` from the sealed batch snapshot, enforces user-presence confirmation metadata, and persists a durable `HumanApprovalRecord` bound to project, workspace, sealed manifest digest, review artifact digest, and expiry;
  - `publish_batch`: verifies a valid, unexpired `HumanApprovalRecord` matching the exact sealed manifest digest, then invokes `PublishEngine` to atomically apply approved changes to the real workspace and transition the batch to `Published`;
  - `reveal` (`reveal_secret`): validates user-presence confirmation and exact artifact/blob scope, decrypts authorized bytes via `content-store`, and appends a `SecretRevealEvent` audit record (never storing revealed plaintext in audit logs);
  - `backup` (`backup_create` / `backup_verify`): invokes `daemon::backup::BackupManager` over Control IPC (while offline `porygon backup restore` executes against an offline target directory per `docs/operations/backup-restore.md`);
  - `gc` (`run_gc`): executes user-directed safe garbage collection of eligible unreferenced/expired artifacts and refreshes quota accounting;
  - Inspection routes needed by CLI & Control UI (`get_review_artifact`, `list_batches`, `storage_status`) so UI/CLI read real daemon state instead of hardcoded values.
- Mount all operator subcommands in `crates/cli/src/main.rs`:
  - `porygon daemon run` (shares `daemon::run_daemon` with `porygon-daemon`);
  - `porygon approval` (inspect/grant approval with interactive CLI confirmation as P0 user-presence gate, plus `--publish` flag to chain `approve_batch` → `publish_batch`, and an explicit confirmation option for automated/non-interactive tests);
  - `porygon backup` (`create` / `verify` / `restore`);
  - `porygon reveal` (interactive user-presence gate, terminal-safe rendering or file sink output);
  - `porygon service` (`install` / `uninstall` / `status` / `start` / `stop`, targeting `porygon-daemon`);
  - `porygon ui` (launches `ControlUiServer` wired to live `ControlClient` and real Control RPC data);
  - `porygon gc` (invokes Control RPC `run_gc`).

### R5: Dual-Process End-to-End Smoke Test
- Add an automated integration test executing real spawned child processes (`porygon-daemon`, `porygon`, `porygon mcp serve`) against an isolated temp `data_dir`, unique IPC endpoints, test-sized quota/reserve config, and a real temporary Git repository containing committed tracked files:
  1. Launch `porygon-daemon`, verify startup succeeds and `audit.anchor` is created;
  2. Run `porygon project register <repo>` and verify `.porygon/config.toml` is written;
  3. Launch `porygon mcp serve --project-root <repo>`, execute JSON-RPC `initialize` and `tools/call` for `batch(create)`, `read_file` (on a clean committed file), `write_file`, `git(status)`, and `batch(seal)` over real stdin/stdout;
  4. Run `porygon approval` with `--publish` to approve and publish the sealed batch;
  5. Assert the real Git workspace file on disk contains the exact updated bytes;
  6. Run `porygon query trace --project-id <id> --batch-id <id> --format json` and assert the causal chain links batch, operations, `ChangeBlob`, approval, publish, and audit events;
  7. Gracefully terminate `porygon-daemon`, verify clean exit, and restart `porygon-daemon` against the same `data_dir` to confirm `audit.anchor` verification and startup reconciliation succeed on restart.

## Solution

### Architecture Overview
1. **Shared Daemon Runner (`crates/daemon/src/runner.rs` + `crates/daemon/src/main.rs`)**: Both `porygon-daemon` and `porygon daemon run` parse CLI/env/global config into a `DaemonRunConfig`, initialize persisted keys (`PlatformKeyProvider` / keyfile store), open `StateStoreWriter` and `BlobStore`/`QuotaManager`, run `DaemonCoordinator::startup()`, spawn the background `WorkerLoop`, bind `AgentEndpointListener` and `ControlEndpointListener`, await `Ctrl+C` / `SIGTERM`, and run ordered graceful shutdown (`stop listeners → stop worker → drain permits → WAL checkpoint + audit anchor flush`).
2. **Fenced Worker Loop (`crates/scheduler/src/worker.rs` + `crates/daemon/src/executor.rs`)**: `StateStoreWriter` exposes `claim_next_queued_operation(lease_secs)` (CAS on `state = 'QUEUED'`, incrementing `claim_generation`). The worker polls/wakes on newly admitted operations, runs a `ToolExecutor` dispatching `batch_create`, `read_file`, `write_file`, `batch_prepare`, `batch_seal`, `batch_abort`, `git`/`git_inspect`, and `publish_batch`, persists output streams and `ChangeBlob`s under `claim_generation` fencing, writes terminal state, and releases `ActivePermit`.
3. **Lazy Git Baseline Fallback (`crates/workspace-engine/src/vfs.rs`)**: `BatchVfs` retains `base_commit_hash` and `workspace_root`; when `read_file` or `write_file` targets a clean tracked path absent from `change_blobs` and `baseline_entries`, it resolves the exact object from `base_commit_hash` using `ConstrainedGitRunner` (`git show <base_commit>:<path>` / `git cat-file`) without touching mutable working-tree files.
4. **Control Plane & CLI Integration**: `state-store` gains Migration 10 (`operations.method`, `operations.payload_json`, `approvals` table) plus workspace/batch lookup queries; `PublishEngine` executes journal/barrier updates via `StateStoreWriter`; `control_dispatcher.rs` implements `approve_batch`, `publish_batch`, `reveal_secret`, `backup`, `run_gc`, `get_review_artifact`, `list_batches`, and `storage_status`; `crates/cli/src/main.rs` wires all subcommands and `porygon ui`.

### Seams

| Seam | Connects | Expects | Provides |
| --- | --- | --- | --- |
| Daemon Bootstrap | `porygon-daemon` / `porygon daemon run` → `daemon::run_daemon` | `ResolvedConfig` + server overrides (`data_dir`, endpoints, quota) | Verified startup (`integrity_check`, `audit.anchor`, reconciliation), dual IPC + worker runtime, signal-driven ordered shutdown |
| Operation Persistence & Fencing | `AgentRpcDispatcher` / `ControlRpcDispatcher` → `StateStoreWriter` ↔ `WorkerLoop` | `AdmissionRequest` with `method`, `payload_json`, `client_request_id` | Durable `Queued` row, atomic `claim_next_queued_operation` with `claim_generation`, fenced stream/ChangeBlob/result writes |
| Lazy Baseline VFS | `WorkerLoop` → `BatchVfs` / `BatchHeadCommitter` → `ConstrainedGitRunner` + `BlobStore` | `batch_id`, `base_commit_hash`, `workspace_root`, `expected_generation` | Immutable baseline reads (dirty snapshot + lazy Git object fallback), encrypted `ChangeBlob` commits |
| Async MCP Polling | `mcp-adapter` (`McpStdioServer` / `AgentClient`) → `AgentEndpointListener` | Tool call with `client_request_id` + optional/tracked `batch_id` | Non-blocking `operation_id` admission + `get_operation_status` polling to terminal result with disconnect-safety |
| Approval & Publish Control | `porygon approval` / `ControlUiServer` → `ControlEndpointListener` → `PublishEngine` | Authenticated Control session, user-presence confirmation, sealed `batch_id` | Durable `HumanApprovalRecord` (`approve_batch`), verified workspace disk flush (`publish_batch`), causal trace & audit records |
| Operator Control Surfaces | `porygon backup\|reveal\|gc\|service\|ui` → `ControlEndpointListener` / `BackupManager` / `ControlUiServer` | Trusted Control identity + CLI flags | Live backup/verify, audited secret reveal, user-directed GC, OS service management, live local Control UI |

## End-to-End Tests

### E2E-1: Full Dual-Process Vertical Slice (Register → MCP Edit/Seal → Approve & Publish → Query Trace)
- **Given:** A freshly spawned `porygon-daemon` process with isolated `data_dir`, unique Agent/Control IPC endpoints, and a temp Git repository with an initial committed file `hello.txt`.
- **When:**
  1. `porygon project register <repo>` registers the project and writes `.porygon/config.toml`;
  2. A separate `porygon mcp serve --project-root <repo>` process receives MCP `tools/call` requests for `batch(create)`, `read_file("hello.txt")`, `write_file("hello.txt", ...)`, `git(status)`, and `batch(seal)`;
  3. `porygon approval` runs with `--publish` for the sealed batch;
  4. `porygon query trace --project-id <id> --batch-id <id> --format json` is invoked.
- **Then:**
  - `read_file` returns the committed content of `hello.txt` via Lazy Git Baseline Fallback;
  - `write_file` and `batch(seal)` complete with `Succeeded` status and persist encrypted `ChangeBlob`s without modifying the real workspace before publish;
  - After `porygon approval --publish`, `<repo>/hello.txt` on disk matches the written content byte-for-byte;
  - `porygon query trace` returns the complete causal chain covering batch, operations, `ChangeBlob`, approval, publish, and audit events.

### E2E-2: Graceful Shutdown & Restart Audit Anchor / Reconciliation Verification
- **Given:** The running `porygon-daemon` process from E2E-1 with persisted state, `ChangeBlob`s, and `audit.anchor`.
- **When:** `porygon-daemon` receives a graceful shutdown signal (`Ctrl+C` / `SIGTERM`), exits, and is started a second time against the same `data_dir`.
- **Then:** First shutdown exits cleanly with SQLite WAL checkpointed and `audit.anchor` updated; second startup passes `integrity_check`, `audit.anchor` verification, and startup reconciliation, and `porygon query trace` still returns the persisted history.

### E2E-3: Audit Anchor Tamper / Rollback Fail-Closed
- **Given:** A `data_dir` initialized by `porygon-daemon` with a valid `audit.anchor`.
- **When:** `audit.anchor` is altered to an inconsistent hash/epoch (or removed after a non-empty DB exists) and `porygon-daemon` starts.
- **Then:** Startup fails closed with a non-zero exit code and diagnostic message, and IPC listeners are never opened.

### E2E-4: Control Plane Operations (`reveal`, `backup`, `gc`, `ui`)
- **Given:** A running `porygon-daemon` with a published batch and stored blobs.
- **When:** The operator runs `porygon backup create`, `porygon backup verify`, `porygon gc`, `porygon reveal` (with confirmed user presence), and launches `porygon ui` (verifying HTTP response from live `ControlUiServer`).
- **Then:** Backup archive verifies cleanly, `gc` reports reconciled storage metrics without deleting referenced blobs, `reveal` streams authorized plaintext while appending a `SecretRevealEvent` without plaintext in the audit log, and `porygon ui` serves live daemon batch/storage state.

## Decisions

- **Choice:** Dual-entry daemon (`porygon-daemon` binary + `porygon daemon run` subcommand) sharing one library runner.
  - **Reason/source:** User decision; preserves compatibility with existing `crates/cli/src/service/{systemd,windows_service}.rs` while offering unified CLI startup ([ADR 0002](../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md)).
- **Choice:** Non-blocking async Agent IPC admission (`Queued`) + `mcp-adapter` client polling via `get_operation_status`.
  - **Reason/source:** User decision; upholds disconnect-safety and avoids blocking single-instance Windows Named Pipes ([ADR 0002](../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md)).
- **Choice:** Lazy read-only Git baseline fallback in `BatchVfs` via `ConstrainedGitRunner` against `base_commit_hash`.
  - **Reason/source:** User decision; resolves clean tracked file reads without full-repo snapshotting ([ADR 0002](../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md)).
- **Choice:** Separated `approve_batch` and `publish_batch` Control RPCs + full P0 wiring of `reveal`, `backup`, `gc`, `service`, and `ui` with CLI interactive confirmation as P0 user-presence gate.
  - **Reason/source:** User decision; preserves audit/recovery boundary between consent and disk mutation while delivering a usable P0 control surface ([ADR 0002](../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md)).

### Explicit Assumptions (Reversible)
- `DaemonCoordinator::new` does not auto-spawn workers so existing unit/conformance tests asserting `OperationState::Received` stay unmodified.
- Master encryption seed and audit HMAC key auto-generate and persist on first daemon start (DPAPI file on Windows, `0600` keyfile / Secret Service on Linux); `quota_bytes` and `recovery_reserve_bytes` are configurable in global/CLI/env config so tests do not preallocate 2 GiB.
- `PublishEngine` is updated to write `publish_journal`/`publish_barriers` via `StateStoreWriter` rather than opening a second raw SQLite connection.

## Test Plan

- **Unit / Integration Tests:**
  - Migration 10 round-trip (`operations.method`, `payload_json`, `approvals`) and `claim_next_queued_operation` CAS fencing (verify already-claimed/succeeded ops cannot be double-claimed and stale `claim_generation` writes fail with `FencingViolation`).
  - `ActivePermit` release verification under repeated requests exceeding `agent_limit`.
  - `BatchVfs` lazy Git baseline read + `write_file` replace/create on clean committed files, dirty files, and untracked files.
  - `StartupReconciliation` publish recovery resolving real `workspace.canonical_root` from SQLite.
  - `mcp-adapter` polling loop timeout, disconnect-safety, and automatic `current_batch_id` tracking.
  - Control RPC auth enforcement (Agent token rejected on `publish_batch`/`reveal`/`backup`/`gc`).
- **Dual-Process E2E Smoke Suite:** `E2E-1` through `E2E-4` passing via `cargo test` on Windows and Linux.

## Out of Scope

- Upgrading `WindowsPipeServer` from single-instance sequential connections to multi-instance overlapped concurrent I/O (not required once Agent IPC stays non-blocking async admission + polling).
- Hardware/OS biometric or WebAuthn user-presence broker beyond CLI interactive confirmation.
- Remote/networked IPC transport, MCP SSE transport, or Monty sandbox worker pool execution (already tested independently in `monty-adapter`; P0 worker focus is `batch_*`, `read_file`, `write_file`, `git`, and `publish_batch`).
- Auto-GC or background retention deletion (GC remains strictly user-directed per Architecture Spec §19).

## Future Evolution

- Multi-instance concurrent Windows Named Pipe listener + optional `wait_operation` push/long-poll if high-concurrency multi-agent hosts exhibit polling overhead.
- OS-native user-presence broker (Windows Hello / polkit) replacing or augmenting CLI interactive confirmation for `approve_batch` and `reveal_secret`.
- Wiring `monty_transform` and `command-runner` trusted validation profiles into the same `WorkerLoop` dispatcher in P1.
