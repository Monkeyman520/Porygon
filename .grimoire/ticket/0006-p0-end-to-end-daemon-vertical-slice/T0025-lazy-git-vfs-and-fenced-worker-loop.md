# Lazy Git Baseline VFS Fallback and Fenced Background Worker Loop

**Ticket ID:** T0025
**Source:** [Spec 0002](../../spec/0002-p0-end-to-end-daemon-vertical-slice.md) (R2), [ADR 0002](../../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md)
**Status:** Done

## Goal

Connect admitted `Queued` operations to real background execution under `claim_generation` fencing, enabling `batch_create`, `read_file`, `write_file`, `batch_prepare`, `batch_seal`, `batch_abort`, `git`/`git_inspect`, and `publish_batch` to run asynchronously and persist `ChangeBlob`s, output streams, and terminal results to `state-store`—including reading and editing clean committed files via Lazy Git Baseline Fallback.

## Affected Surfaces

- `crates/workspace-engine/src/vfs.rs` & `committer.rs` — add Lazy Git Baseline Fallback using `ConstrainedGitRunner` against the batch's immutable `base_commit_hash` when a path is missing from both `change_blobs` and dirty `baseline_entries`; wire `expected_generation` through `BatchHeadCommitter::commit_batch_writes` to `CrossStoreCoordinator::commit_prepared_mutations_fenced`.
- `crates/scheduler/src/` — refactor `Scheduler` to share `Arc<StateStoreWriter>` and implement a cancellable `WorkerLoop` that claims `Queued` operations under `claim_generation` fencing, transitions `Claimed -> Running`, invokes an async/sync `OperationExecutor` trait, writes terminal results/errors, and handles graceful stop signals.
- `crates/daemon/src/executor.rs` (new) & `crates/daemon/src/coordinator.rs` — implement `DaemonToolExecutor` dispatching:
  - `batch_create` → `BaselineCaptureEngine` (resolving default `workspace_id` from SQLite by `project_id` when omitted);
  - `read_file` → `BatchVfs` + `BatchHeadCommitter::read_file`;
  - `write_file` → `BatchVfs` + `BatchHeadCommitter::commit_batch_writes` + `content-store` (supporting `Create` when `expected_before_token` indicates nonexistent and `Replace` otherwise);
  - `batch_prepare` / `batch_seal` / `batch_abort` → batch state transitions in `state-store`;
  - `git` / `git_inspect` → `ConstrainedGitRunner` (`status`, `diff`, `head_commit`) writing per-attempt `stdout`/`stderr` streams;
  - `publish_batch` → `PublishEngine` (building `CanonicalReviewArtifact` and baseline hashes from batch snapshot, validating persisted approval, flushing to real workspace).
- `crates/daemon/Cargo.toml` — add `scheduler` and `git-engine` runtime dependencies.

## Approach

- Keep Lazy Git Baseline Fallback strictly read-only against `base_commit_hash` via `ConstrainedGitRunner` (`git cat-file` / `git show <base_commit>:<rel_path>`) so live working-tree modifications after `batch_create` never contaminate the batch's immutable baseline.
- Ensure every worker side effect persisted to SQLite (`append_output_stream_chunk`, `commit_prepared_mutations_fenced`, `update_operation_state`) passes the active `claim_generation` and releases `ActivePermit` in all success/failure paths.
- Keep `DaemonCoordinator::new` without implicitly starting `WorkerLoop` so existing unit/conformance tests continue to pass without race conditions; provide an explicit `spawn_worker_loop(...)` method for `daemon::run_daemon` (`T0028`) and worker integration tests.
- Ensure `stage_replacement_files` in `crates/publisher` creates missing parent directories for newly created nested paths before replacement.

## Dependencies and Coordination

- **Blocked by:** `T0024` (requires Migration 10 `operations.method`/`payload_json`, `claim_next_queued_operation`, `approvals`, workspace lookup, and `PublishEngine` writer routing).
- **Blocks:** `T0028` (daemon runner launches and drains `WorkerLoop`), `T0029` (E2E smoke test verifies real execution).
- **Coordination risks:** Coordinates with `T0026` on exact `AgentRpcResponse.result` shapes for `batch_create` (`batch_id`), `read_file` (`content`, `before_token`), `write_file`, `git`, and `batch_seal`; coordinates with `T0027` on `publish_batch` payload/approval lookup.

## Acceptance

- [ ] Reading a clean committed file inside a newly created batch returns its exact `base_commit_hash` content via Lazy Git Baseline Fallback even if the real working tree file is subsequently modified externally.
- [ ] Writing to both a clean committed file and a brand-new file (including nested subdirectory) inside a batch persists encrypted blobs and `ChangeBlob`s to `content-store` and `state-store` under `claim_generation` fencing without mutating the real workspace prior to publish.
- [ ] `WorkerLoop` claims `Queued` operations for `batch_create`, `read_file`, `write_file`, `batch_seal`, `git_inspect`, and `publish_batch`, persists stdout/stderr output streams and terminal `result_json` / `error_json`, and releases `ActivePermit`.
- [ ] A stale worker holding an outdated `claim_generation` is rejected with `FencingViolation` and cannot commit `ChangeBlob`s or overwrite terminal state.
- [ ] `publish_batch` rejects unapproved or manifest-mismatched batches and flushes approved sealed batches atomically to the real workspace, transitioning the batch to `Published`.

## Out of Scope

- `monty_transform` and `command-runner` trusted validation profile worker dispatch (deferred to P1).
- `mcp-adapter` client polling (`T0026`) and CLI/Control RPC routes (`T0027`).
