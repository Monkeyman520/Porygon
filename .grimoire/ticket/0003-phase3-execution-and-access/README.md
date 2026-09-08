# Unified Durable Tool Runtime (Phase 3: Execution and Access)

**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md`, `docs/unified-tool-runtime-plan.md` (Units U8–U9)  
**Ticket folder:** `.grimoire/ticket/0003-phase3-execution-and-access/`

## Overview

Deliver the Execution and Access capabilities (Phase 3 / Units U8–U9) for the Unified Durable Tool Runtime. This phase introduces the isolated Monty generated-code execution worker pool with memoized host-call replay, authenticated local role-separated IPC (Unix domain sockets & Windows Named Pipes), structured daemon API coordinator, append-only output stream ingestion, versioned query projections, and the trusted CLI client.

## Delivery Surfaces

- **Monty Pool & Host-Call Replay (`crates/monty-adapter`):** Version-pinned `monty-pool` worker integration, bounded memory/cpu/call limits, batch-VFS host-call bridging, memoized host-call replay, and snapshot invalidation handling.
- **Local IPC & Auth Boundaries (`crates/daemon/ipc`):** Distinct OS-enforced IPC endpoints (Agent endpoint vs Trusted Control endpoint), Unix socket peer UID checks, Windows Named Pipe client token DACL verification, framed size-bounded JSON-RPC, and capability session authorization.
- **Application Coordinator & Daemon Engine (`crates/daemon` / `crates/application`):** Central daemon coordination runtime, graceful startup reconciliation, order-dependent shutdown, connection backpressure, and scheduler capacity reservation.
- **Stream Ingestion & Versioned Projections (`crates/daemon/streams` & `crates/state-store/projections`):** Attempt-scoped append-only stdout/stderr streams with chunk hashing, MACed as-of pagination cursors, and causal trace projections (`valid_from_seq`/`valid_to_seq`).
- **Trusted Control CLI (`crates/cli`):** Human operator CLI supporting project registration, capability token management, pending approval review, unredacted secret reveal (audited), causal trace queries, and store recovery/GC triggers.

## Dependency Graph

```mermaid
flowchart TD
  Phase1[Phase 1: Foundation Infrastructure] --> T0011[T0011 Monty Sandbox & Host-Call Replay]
  Phase2[Phase 2: Editing Core] --> T0011
  Phase1 --> T0012[T0012 Authenticated Local IPC & Boundaries]
  Phase2 --> T0012
  T0012 --> T0013[T0013 Output Streams & Causal Projections]
  T0012 --> T0014[T0014 Daemon Application Coordinator]
  T0013 --> T0014
  T0011 --> T0014
  T0014 --> T0015[T0015 Trusted Control CLI]
```

| Ticket | Blocks | Concrete reason |
| --- | --- | --- |
| T0011 | T0014 | Monty engine provides one of the core default tool execution mechanisms coordinated by the daemon. |
| T0012 | T0013, T0014 | IPC transport and authentication contracts define how requests, capabilities, and stream data flow into the daemon. |
| T0013 | T0014, T0015 | Output stream storage and versioned query cursors are required for queries and CLI display. |
| T0014 | T0015 | The CLI connects directly to the daemon's control endpoint and executes commands against its use cases. |

## Recommended Order

1. **T0011** (U8: Monty sandbox pool, resource caps, and memoized host-call replay)
2. **T0012** (U9-Part 1: Authenticated local IPC, token/DACL enforcement, and bounded JSON-RPC)
3. **T0013** (U9-Part 2: Append-only output streams, MACed cursors, and causal query projections)
4. **T0014** (U9-Part 3: Daemon application coordinator, scheduler integration, and lifecycle)
5. **T0015** (U9-Part 4: Trusted control CLI and query representation rendering)

## Ticket Index

| Ticket | File | Outcome |
| --- | --- | --- |
| T0011 | [T0011-monty-sandbox-and-replay.md](./T0011-monty-sandbox-and-replay.md) | Version-pinned Monty worker pool, batch VFS host calls, resource limits, and crash replay. |
| T0012 | [T0012-authenticated-local-ipc.md](./T0012-authenticated-local-ipc.md) | OS-enforced role-separated IPC (Unix sockets & Windows Named Pipes), client validation, and bounded RPC. |
| T0013 | [T0013-streams-and-causal-query-projections.md](./T0013-streams-and-causal-query-projections.md) | Sequenced attempt output streams, MACed pagination cursors, and unified trace query projections. |
| T0014 | [T0014-daemon-coordinator-and-lifecycle.md](./T0014-daemon-coordinator-and-lifecycle.md) | Daemon composition root, graceful startup reconciliation, clean shutdown, and request backpressure. |
| T0015 | [T0015-trusted-control-cli.md](./T0015-trusted-control-cli.md) | Human operator CLI for project setup, approval review, audited reveal, and multi-format trace rendering. |
