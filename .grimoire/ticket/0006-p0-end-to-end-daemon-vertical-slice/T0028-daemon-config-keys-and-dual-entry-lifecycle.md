# Daemon Config Extensions, Key Persistence, and Dual-Entry Lifecycle Runtime

**Ticket ID:** T0028
**Source:** [Spec 0002](../../spec/0002-p0-end-to-end-daemon-vertical-slice.md) (R1), [ADR 0002](../../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md), [ADR 0001](../../adr/0001-hierarchical-configuration-and-mcp-workflow.md), [daemon-lifecycle.md](../../../docs/operations/daemon-lifecycle.md)
**Status:** Done

## Goal

Ship the runnable daemon runtime as both a standalone `porygon-daemon` binary (`crates/daemon`) and `porygon daemon run` (`crates/cli`), sharing one library runner that enforces the full `daemon-lifecycle.md` startup sequence, key persistence, `audit.anchor` fail-closed verification, dual IPC + worker execution, and signal-driven graceful shutdown.

## Affected Surfaces

- `crates/config/src/{schema,resolve}.rs` — extend `GlobalConfig`, `CliOptions`, `PORYGON_*` env handling, and `ResolvedConfig` with daemon server fields (`control_endpoint`, `data_dir`, `quota_bytes`, `recovery_reserve_bytes`, `worker_concurrency`, `ui_port`) while keeping `ProjectConfig` (`#[serde(deny_unknown_fields)]`) strictly locked to ADR 0001's allowlist.
- `crates/platform-fs/src/keys.rs` (or `crates/daemon/src/keys.rs`) — load or auto-generate persisted master encryption seed and audit HMAC key across restarts (Windows DPAPI-protected keyfile; Linux `0600` keyfile or OS Secret Service); replace the weak Windows timestamp+PID fallback in `crates/application/src/auth.rs` with `getrandom`.
- `crates/daemon/src/runner.rs` (new) — shared `run_daemon(config, shutdown_signal)` implementing:
  1. Resolve config & load/initialize persisted keys;
  2. Open `StateStoreWriter` (migrations, `PRAGMA foreign_keys = ON`, WAL, `synchronous = FULL`, `PRAGMA integrity_check`);
  3. Verify external `audit.anchor` (initialize only on first start of an empty DB; fail closed on missing/mismatched anchor or epoch downgrade);
  4. Initialize `QuotaManager` + `BlobStore` with configured `quota_bytes`/`recovery_reserve_bytes` and run `DaemonCoordinator::startup()` (`StartupReconciliation`);
  5. Spawn `WorkerLoop` (`T0025`) and bind `AgentEndpointListener` + `ControlEndpointListener` simultaneously;
  6. On `Ctrl+C` / `SIGTERM`: stop accepting IPC mutations → stop `WorkerLoop` & drain permits → checkpoint SQLite WAL (`PRAGMA wal_checkpoint(TRUNCATE)`) & flush `audit.anchor` → close SQLite cleanly.
- `crates/daemon/Cargo.toml` & `crates/daemon/src/main.rs` — add `[[bin]] name = "porygon-daemon"` accepting CLI/env flags (including `--background --no-console` compatibility for `WindowsServiceManager`).
- `crates/cli/src/main.rs` & `crates/cli/src/commands/daemon.rs` — mount `porygon daemon run` delegating directly to `daemon::run_daemon(...)`.

## Approach

- Follow `docs/operations/daemon-lifecycle.md` strictly: never bind IPC listeners before `integrity_check`, `audit.anchor`, and `StartupReconciliation` all succeed.
- Distinguish "first start on empty database" (no `audit.anchor` AND zero audit events / initial epoch → create `audit.anchor`) from "tampered or deleted anchor" (non-empty audit chain with missing or mismatched `audit.anchor` → abort startup with non-zero exit code).
- Keep `QuotaManager` configurable so production defaults preserve the `max(5% quota, 2 GiB)` reserve while tests and local dev can supply smaller `quota_bytes` and `recovery_reserve_bytes` via CLI/env/global config.
- Keep `DaemonCoordinator::new` unchanged in behavior so existing in-process unit tests do not auto-spawn background workers.

## Dependencies and Coordination

- **Blocked by:** `T0024` (needs `wal_checkpoint` & `run_startup_sequence` workspace-root fix), `T0025` (needs `WorkerLoop` & `DaemonToolExecutor`), `T0027` (needs completed Control RPC routes and `crates/cli/src/main.rs` subcommand layout).
- **Blocks:** `T0029` (E2E smoke suite spawns the real `porygon-daemon` binary).
- **Coordination risks:** Touches `crates/cli/src/main.rs` after `T0027`; merges cleanly by adding the `Daemon` subcommand variant.

## Acceptance

- [ ] `cargo build --bins` produces both `porygon-daemon` and `porygon` executables; both `porygon-daemon` and `porygon daemon run` execute the same `daemon::run_daemon` lifecycle.
- [ ] Untrusted `.porygon/config.toml` attempting to set `control_endpoint`, `data_dir`, `quota_bytes`, `recovery_reserve_bytes`, or `worker_concurrency` is rejected with `ConfigError::SecurityViolation`.
- [ ] First start against an empty `data_dir` generates persisted keys, passes `integrity_check`, creates `audit.anchor`, completes `StartupReconciliation`, and binds both Agent and Control IPC endpoints.
- [ ] Tampering with or deleting `audit.anchor` against a non-empty `state.db` aborts startup with a non-zero exit code before any IPC listener opens.
- [ ] Sending `Ctrl+C` / `SIGTERM` stops IPC listeners, drains the worker loop, checkpoints SQLite WAL, updates `audit.anchor`, and exits with code 0; restarting against the same `data_dir` succeeds cleanly.

## Out of Scope

- Multi-instance overlapped Windows Named Pipe I/O.
- Platform packaging/installers beyond existing `crates/cli/src/service/` wrappers.
