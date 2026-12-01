# State Store Operation Queue, Durable Approvals, and P0 Runtime Fixes

**Ticket ID:** T0024
**Source:** [Spec 0002](../../spec/0002-p0-end-to-end-daemon-vertical-slice.md) (R1, R2, R4), [ADR 0002](../../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md)
**Status:** Done

## Goal

Establish the durable persistence contracts and fix the three verified runtime bugs that block background worker execution, approval/publish persistence, and clean startup/shutdown recovery.

## Affected Surfaces

- `crates/state-store/src/migrations.rs` — Migration 10 adding `method` and `payload_json` columns to `operations`, plus durable `approvals` table.
- `crates/state-store/src/handlers.rs`, `actor.rs`, `writer.rs`, `reader.rs` — persist `method`/`payload_json` on admission; add `claim_next_queued_operation(lease_secs)` with `WHERE state = 'QUEUED'` and monotonic `claim_generation` CAS; add `append_output_stream_chunk` (fenced by `claim_generation`), `record_approval`, `get_latest_approval_for_batch`, `get_workspace`, `get_workspace_for_project`, `list_batches`, and `wal_checkpoint`.
- `crates/application/src/runtime.rs` — release `ActivePermit` on operation terminal state/cleanup; resolve each pending batch's real `workspace.canonical_root` from SQLite inside `run_startup_sequence` instead of passing `blob_root` to `recover_batch`.
- `crates/publisher/src/engine.rs` & `crates/publisher/src/recovery.rs` — route `publish_journal` and `publish_barriers` persistence through `StateStoreWriter` commands rather than requiring a second raw `&rusqlite::Connection`.
- `crates/daemon/src/ipc/agent_dispatcher.rs` — preserve `req.method` and `req.payload` into `AdmissionRequest` and support admitting tool operations into `Queued` when worker execution is enabled, while keeping `DaemonCoordinator::new` backwards-compatible with existing tests asserting `Received`.

## Approach

- Add forward Migration 10 in `state-store` without mutating existing migration checksums (preserving strict schema compatibility per Spec §24).
- Enforce `WHERE state = 'QUEUED'` in `claim_next_queued_operation` and validate `claim_generation == expected_generation` across output stream writes, `ChangeBlob` commits, and terminal state updates.
- Expose clean `StateStoreWriter` commands for publish journal/barrier persistence and `PRAGMA wal_checkpoint(TRUNCATE)` so `PublishEngine` and graceful shutdown never bypass the single SQLite writer actor.
- Ensure `ApplicationRuntime::admit_operation` / completion paths deterministically release `ActivePermit` so repeated requests beyond `agent_limit` never permanently saturate the daemon.

## Dependencies and Coordination

- **Blocked by:** None.
- **Blocks:** `T0025` (worker loop needs persisted payloads & `claim_next_queued_operation`), `T0026` (MCP polling relies on `Queued` admission & status reads), `T0027` (control RPCs need `approvals`, workspace/batch lookups, and `PublishEngine` writer path), `T0028` (daemon lifecycle needs `wal_checkpoint` & startup workspace-root fix).
- **Coordination risks:** Shared types in `crates/state-store` and `crates/application` (`AdmissionRequest`, `OperationRecord`); keep existing constructor signatures intact or provide additive builders so existing conformance tests remain green.

## Acceptance

- [ ] Migration 10 applies cleanly on both fresh and existing Migration-9 databases; `operations` persists and reads back `method` and `payload_json`, and `approvals` persists and queries `HumanApprovalRecord` fields.
- [ ] `claim_next_queued_operation` atomically claims only `QUEUED` operations, increments `claim_generation`, rejects double-claims, and stale `claim_generation` updates return `StateStoreError::FencingViolation`.
- [ ] Admitting and completing more than `agent_limit` sequential operations succeeds without hitting `AgentQueueSaturated` (`ActivePermit` leak resolved).
- [ ] `run_startup_sequence` passes the batch's actual `workspace.canonical_root` (queried from SQLite) to `PublishRecoveryPort::recover_batch`, verified by a unit test with distinct `blob_root` and `workspace_root`.
- [ ] `PublishEngine` persists `publish_journal` and `publish_barriers` through `StateStoreWriter` with no secondary raw SQLite write connection.
- [ ] `wal_checkpoint` checkpoints the WAL cleanly through the writer actor, and all existing workspace tests remain green.

## Out of Scope

- Background worker polling/executor loop (`T0025`).
- Daemon binary entrypoint and config extensions (`T0028`).
