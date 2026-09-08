# T0011: Monty Sandbox Pool and Memoized Host-Call Replay

**Folder:** `.grimoire/ticket/0003-phase3-execution-and-access/`  
**Unit reference:** U8 (`docs/unified-tool-runtime-plan.md`), Spec §14, R13  
**Execution profile:** Untrusted execution sandbox, state memoization

## Goal

Integrate a version-pinned, OS-sandboxed `monty-pool` worker for untrusted generated Python execution, exposing batch VFS operations via durable host calls with memoized result replay upon worker restart.

## Surfaces

- `crates/monty-adapter/src/`:
  - `pool.rs`: Worker process management enforcing exact binary digest and matching crate version.
  - `sandbox.rs`: Strip all ambient authority (no real workspace mounts, no network, no process spawn, no inherited privileged handles).
  - `host_calls.rs`: Dispatch batch VFS reads and mutations (`read_file`, `write_file`) through capability-checked host functions.
  - `replay.rs`: Derive deterministic host-call IDs `(operation_id, code_digest, suspension_sequence, call_digest)` and replay prior committed results.
  - `limits.rs`: Enforce memory budget (default 256 MiB), interpreter budget (default 10s), wall-clock supervisor timeout, and output quotas.
- `crates/monty-adapter/tests/`:
  - `host_call_replay.rs` (AE7): Crash worker mid-execution and prove stored host-call results replay without duplicating mutations.
  - `sandbox_escape.rs`: Verify Monty code cannot access real filesystem paths, spawn shells, or open network connections.

## Approach

1. **Strict Version & Digest Pinning:** Verify Monty worker binary hash against embedded release digest before spawning any worker.
2. **Batch VFS Host Bridge:** Worker interacts only via framed IPC with the Rust host. Only declared batch VFS operations are permitted; real workspace paths are never mounted.
3. **Memoized Host-Call Replay:** Store every host-call request and its serialized result in SQLite. When restoring a crashed/suspended program, return the prior result without repeating the mutation. If call digest mismatches at the same sequence, abort deterministically.
4. **Snapshot Invalidation:** When worker versions or host invariants change, explicitly fail or escalate to human review rather than executing corrupted snapshots.

## Dependencies and Coordination

- **Depends on:** `T0002` (Durable State), `T0004` (Platform Sandboxing), `T0006` (Batch VFS).
- **Coordinates with:** `T0014` (Daemon coordinator dispatches tool calls to Monty pool).

## Acceptance

1. **Replay Without Duplicate Mutation (AE7):** When a worker crashes after a successful host write but before returning output, restoring the worker completes the program using the memoized write result without re-executing the write.
2. **Resource Budget Enforcement:** A script with an infinite loop or high memory allocation is terminated when exceeding 10s CPU or 256 MiB RAM, returning a clean budget exhaustion error.
3. **Ambient Authority Stripped:** Generated code attempting `import os; os.listdir('/')` or socket connections fails with a permission error.
4. **Digest Mismatch Rejection:** Altering inputs or code midway through a suspended execution triggers a deterministic replay failure.

## Out of Scope

- Remote or distributed Monty workers.
- Upstream Python C-extension support.
