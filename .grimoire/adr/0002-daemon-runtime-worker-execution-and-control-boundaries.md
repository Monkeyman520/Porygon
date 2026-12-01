# Daemon Runtime, Fenced Worker Execution, and Control Boundaries

**Status:** Completed
**Date:** 2026-12-01

## Context

Porygon's core libraries (state store, content store, platform confinement, workspace Batch VFS, Git engine, publisher, scheduler, IPC listeners, MCP adapter, CLI, and control UI) are implemented and unit-tested, but no runnable daemon executable or background worker loop connects admitted requests to real execution. Four consequential architectural choices govern how the runtime closes its first end-to-end vertical slice while upholding the Architecture Spec's durability, disconnect-safety, and role-separation guarantees:

1. **Daemon executable packaging:** Existing service wrappers (`crates/cli/src/service/systemd.rs`, `windows_service.rs`) expect a standalone daemon binary path, while operators and developers also benefit from invoking the daemon from the unified `porygon` CLI. Alternatives considered: single `porygon` binary only (`porygon daemon run`, requiring service-wrapper command rewrites) or standalone `porygon-daemon` only.
2. **Agent IPC execution waiting:** `AgentRpcDispatcher` admits operations into SQLite and returns immediately, while `mcp-adapter` tools need completed outputs for LLM hosts. Blocking the IPC handler until completion risks tying execution to connection lifetime and deadlocking single-instance Windows Named Pipes unless transport concurrency is rewritten first.
3. **Clean tracked files in `BatchVfs`:** `BaselineCaptureEngine` captures dirty and untracked files from `git status -z` into `baseline_entries`, leaving unmodified committed files absent from `BatchVfs`. Snapshotting every tracked file via `git ls-files` on `batch_create` imposes high latency and storage quota pressure on large repositories.
4. **Human approval vs workspace publishing:** `approve_batch` previously admitted an operation without recording durable consent or invoking `PublishEngine`. Combining consent and filesystem mutation into a single indivisible RPC blurs auditability and recovery boundaries compared to keeping them separate.

## Decision

1. **Dual-Entry Daemon Executable Sharing One Runtime Core:** Provide a standalone `porygon-daemon` binary in `crates/daemon` alongside a `porygon daemon run` subcommand in `crates/cli`, both delegating to a single shared library entrypoint in `crates/daemon`.
2. **Non-Blocking Async Admission with Client-Side Polling:** Keep Agent IPC strictly asynchronous—admitting and persisting operations as `Queued` before returning `operation_id`—and have `mcp-adapter` poll `get_operation_status` until a terminal state (with configurable timeout). Client disconnect never cancels an admitted operation.
3. **Lazy Read-Only Git Baseline Fallback in `BatchVfs`:** When a requested path is not present in `change_blobs` or dirty `baseline_entries`, resolve clean tracked files lazily and read-only from the batch's immutable `base_commit_hash` via `ConstrainedGitRunner`.
4. **Separated `approve_batch` and `publish_batch` Control RPCs with CLI User-Presence Gate:** Keep `approve_batch` (persisting a durable `HumanApprovalRecord` bound to the sealed manifest and canonical review artifact) distinct from `publish_batch` (applying approved changes to the real workspace via `PublishEngine`). Expose an operator convenience flag (`porygon approval ... --publish`) to chain both steps from the Trusted Control CLI, and enforce interactive CLI confirmation as the P0 user-presence gate for privileged Control actions (`approve`, `reveal`).

## Consequences

- **What this enables:**
  - Immediate compatibility with existing `systemd` and Windows service installers while supporting zero-friction local runs via `porygon daemon run`.
  - Strict disconnect-safety and idempotent retry semantics across MCP stdio calls without requiring synchronous long-lived connections on Windows Named Pipes.
  - Constant-time `batch_create` on large repositories without sacrificing immutable baseline semantics.
  - Auditable, recoverable separation between human consent and filesystem mutation, while still allowing one-command operator approval-and-publish workflows.
- **What this constrains or requires:**
  - Both `porygon-daemon` and `porygon daemon run` must keep identical lifecycle ordering (`schema/integrity → audit.anchor → startup reconciliation → IPC listeners + worker loop → graceful shutdown`).
  - `operations` persistence must store operation `method` and `payload_json` so background workers can execute queued requests across restarts under `claim_generation` fencing.
  - `BatchVfs` lazy fallback must strictly target `base_commit_hash` through scrubbed `ConstrainedGitRunner` invocations and never read live mutable working-tree files for clean baseline reads.
  - Approval records must be persisted in `state-store` and validated by `publish_batch` against the exact sealed manifest digest before `PublishEngine` mutates the workspace.
