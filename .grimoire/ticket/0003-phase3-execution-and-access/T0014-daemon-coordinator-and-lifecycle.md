# T0014: Daemon Application Coordinator and Lifecycle

**Folder:** `.grimoire/ticket/0003-phase3-execution-and-access/`  
**Unit reference:** U9 (Part 3, `docs/unified-tool-runtime-plan.md`), Spec §6, §20, §24  
**Execution profile:** System composition, concurrency control, lifecycle management

## Goal

Build the central daemon application coordinator connecting IPC endpoints, durable scheduler, state store, content store, and worker pools with robust startup reconciliation, backpressure, and ordered graceful shutdown.

## Surfaces

- `crates/daemon/src/`:
  - `main.rs`: Daemon CLI entry point and process signal handler.
  - `coordinator.rs`: Cross-cutting application use cases orchestrating requests across stores, scheduler, and workers.
  - `reconciliation.rs`: Startup recovery sequence: schema integrity check, storage probes, stale worker lease reclamation, cross-store blob cleanup, and publish recovery trigger.
  - `backpressure.rs`: Fair scheduling reserving guaranteed capacity for control plane, cancellation, recovery, and SQLite writer.
  - `shutdown.rs`: Strict ordered shutdown protocol (drain IPC -> release unstarted work -> cancel workers cooperatively -> close SQLite WAL writer).
- `crates/daemon/tests/`:
  - `lifecycle_and_shutdown.rs`: Test clean shutdown under high operation throughput without data loss.
  - `startup_reconciliation.rs`: Inject killed workers and dangling temporary blobs; verify clean recovery on daemon restart.

## Approach

1. **Composition Root:** Initialize the SQLite writer thread (`T0002`), content stores (`T0003`), platform FS (`T0004`), batch VFS (`T0006`), publisher (`T0010`), and worker pools (`T0011`) into a shared `Arc<Coordinator>`.
2. **Startup Reconciliation Sequence:**
   - Verify SQLite schema integrity and database epoch.
   - Run store reconciliation (reclaim expired temporary blobs, reconcile orphans).
   - Reclaim stale worker leases using monotonic fencing generations.
   - Replay pending publish journals in `RECOVERY_REQUIRED` or `APPLY_RESULT_UNCERTAIN`.
3. **Capacity Reservation:** Implement token-bucket and semaphore admission control ensuring that high Agent load cannot starve human approval, cancellation, or recovery requests.
4. **Graceful Ordered Shutdown:** Follow Spec §24 order exactly to guarantee that no admitted operation is silently dropped.

## Dependencies and Coordination

- **Depends on:** All components from Phase 1, Phase 2, `T0011`, `T0012`, and `T0013`.
- **Coordinates with:** `T0015` (CLI connects to daemon) and Phase 4 (`MCP` adapter and `control-ui`).

## Acceptance

1. **Ordered Shutdown (R27):** Under an active workload of 32 concurrent operations, triggering SIGINT/SIGTERM gracefully completes or checkpoints work, and closes SQLite without leaving a corrupt WAL.
2. **Crash Reconciliation:** Simulating sudden daemon termination (`SIGKILL`) leaves the database intact; subsequent startup cleanly reconciles leases and resumes or fails pending operations gracefully.
3. **Control Capacity Reservation:** Even when Agent tool queues are completely saturated, an incoming human approval or cancellation request is admitted and processed without delay.
4. **Idempotent Client Reconnect (AE1):** Resubmitting a client request after daemon restart returns the existing operation result without duplicating work.

## Out of Scope

- System daemon packaging / service manager integration (`systemd` / Windows Service, delegated to T0018).
- Multi-daemon clustering.
