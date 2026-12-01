# Control RPC Routes, Full CLI Subcommands, and Live Control UI Wiring

**Ticket ID:** T0027
**Source:** [Spec 0002](../../spec/0002-p0-end-to-end-daemon-vertical-slice.md) (R4), [ADR 0002](../../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md)
**Status:** Done

## Goal

Expose the complete Trusted Control RPC surface (`approve_batch`, `publish_batch`, `reveal_secret`, `backup`, `run_gc`, plus batch/review/storage inspection routes), mount all operator CLI subcommands in `crates/cli/src/main.rs` (`approval`, `backup`, `reveal`, `service`, `ui`, `gc`), and connect `ControlUiServer` to live daemon state.

## Affected Surfaces

- `crates/daemon/src/ipc/control_dispatcher.rs` & `crates/application/src/auth.rs` — add control-only routes and `verify_method_permission` entries for `approve_batch`, `publish_batch`, `reveal_secret`, `backup_create`, `backup_verify`, `run_gc`, `get_review_artifact`, `list_batches`, and `storage_status`.
- `crates/daemon/src/ipc/control_client.rs` (or `crates/cli/src/ipc.rs` / `ControlClient`) — add typed client methods for all new Control RPCs.
- `crates/cli/src/main.rs` & `crates/cli/src/commands/{approval,backup,reveal,service,ui,gc}.rs` — mount `approval` (with interactive confirmation user-presence prompt, `--yes` / piped confirmation option for automated tests, and `--publish` flag to chain `approve_batch` → `publish_batch`), `backup` (`create`, `verify`, offline `restore`), `reveal` (interactive user-presence confirmation + terminal-safe output or file sink), `service` (`install`, `uninstall`, `status`, `start`, `stop` targeting `porygon-daemon`), `ui` (starting `ControlUiServer`), and `gc`.
- `crates/cli/Cargo.toml` — add dependency on `control-ui`.
- `crates/control-ui/src/app.rs` — replace hardcoded dummy storage stats and placeholder manifest digests with live `ControlClient` calls (`list_batches`, `get_review_artifact`, `storage_status`, `approve_batch`, `publish_batch`).

## Approach

- Keep `approve_batch` and `publish_batch` strictly separated at the Control RPC layer per ADR 0002: `approve_batch` builds/verifies the `CanonicalReviewArtifact` from the sealed batch snapshot and persists `HumanApprovalRecord` in `state-store`; `publish_batch` validates that persisted approval against the exact sealed manifest digest and triggers `PublishEngine` (either directly via fenced control execution or by enqueuing and awaiting a high-priority control publish operation).
- In `reveal_secret`, validate user-presence confirmation and exact blob/artifact scope, decrypt via `content-store` using the project key, and append a `SecretRevealEvent` audit record containing operator identity, timestamp, and artifact digest—never the revealed plaintext bytes.
- Wire `backup_create` and `backup_verify` to `daemon::backup::BackupManager` over Control IPC; keep `porygon backup restore` offline against a quarantined/empty target directory per `docs/operations/backup-restore.md`.
- Wire `run_gc` to safe user-directed orphan/expired-eligibility cleanup and quota accounting refresh (never deleting referenced blobs or bypassing active pins).
- Ensure Agent session tokens are rejected immediately on every Control RPC route (`verify_method_permission` + role separation).

## Dependencies and Coordination

- **Blocked by:** `T0024` (requires `approvals` table, workspace/batch queries, and `PublishEngine` writer routing).
- **Blocks:** `T0028` (`porygon daemon run` integrates into `crates/cli/src/main.rs` and `run_daemon` hosts the full Control dispatcher), `T0029` (E2E tests exercise CLI approval/publish/backup/gc/reveal/ui).
- **Coordination risks:** Shared files `crates/daemon/src/coordinator.rs` (with `T0025`) and `crates/cli/src/main.rs` (with `T0028`); keep `ControlRpcDispatcher` handlers delegating to clean coordinator helper methods.

## Acceptance

- [ ] `approve_batch` persists a durable `HumanApprovalRecord` bound to the sealed batch's canonical review artifact & manifest digest; `publish_batch` verifies that record and flushes the batch to the real workspace.
- [ ] `porygon approval` enforces interactive confirmation (with explicit non-interactive confirmation option for tests) and supports `--publish` to execute `approve_batch` followed by `publish_batch`.
- [ ] `porygon backup create|verify|restore`, `porygon gc`, `porygon reveal`, `porygon service install|uninstall|status|start|stop`, and `porygon ui` are all wired in `crates/cli/src/main.rs` and callable via `porygon --help`.
- [ ] `reveal_secret` streams decrypted bytes to the caller and writes a `SecretRevealEvent` audit entry whose payload contains no revealed secret bytes.
- [ ] `ControlUiServer` launched via `porygon ui` serves live batch, review artifact, and storage status data fetched from the daemon over Control IPC (no hardcoded dummy storage figures).
- [ ] Presenting an Agent capability token to `publish_batch`, `reveal_secret`, `backup_*`, or `run_gc` is rejected immediately.

## Out of Scope

- Hardware/OS biometric user-presence broker (deferred beyond P0).
- `porygon daemon run` subcommand registration and `porygon-daemon` binary (`T0028`).
