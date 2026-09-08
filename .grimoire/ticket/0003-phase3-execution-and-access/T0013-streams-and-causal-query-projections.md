# T0013: Output Streams and Causal Query Projections

**Folder:** `.grimoire/ticket/0003-phase3-execution-and-access/`  
**Unit reference:** U9 (Part 2, `docs/unified-tool-runtime-plan.md`), Spec §21, §22, R22-R24  
**Execution profile:** High-throughput streaming, query projection

## Goal

Implement attempt-scoped append-only stdout/stderr stream ingestion, bounded chunk hashing, MACed as-of pagination cursors, and unified causal query projections across projects, batches, and operations.

## Surfaces

- `crates/state-store/src/projections/`:
  - `streams.rs`: Append-only storage for attempt output chunks (seq, timestamp, byte count, chunk digest, redaction state, complete/truncated/lost status).
  - `cursor.rs`: Cryptographically MACed query cursors binding filter criteria, sort order, schema version, auth scope, and event sequence watermark (`valid_from_seq`/`valid_to_seq`).
  - `causal_trace.rs`: First-class unified projection linking project, workspace, batch, tool call, operation, attempt, ChangeBlobs, stdout/stderr, approval, and publish outcome.
- `crates/state-store/tests/`:
  - `query_pagination.rs`: Prove pagination stability when new writes occur concurrently with reads.
  - `stream_truncation.rs`: Enforce 10 MiB stream limits per attempt with explicit truncation flags.

## Approach

1. **Attempt Stream Isolation:** Retried attempts never interleave output streams. Each attempt allocates its own sequenced chunk stream.
2. **Watermarked Pagination:** Rather than holding long-lived SQLite read transactions (which starve WAL checkpointing), query snapshots use an event watermark (`last_seen_seq`) combined with a MACed cursor.
3. **Causal Trace Projection:** Maintain indexed views in SQLite that allow retrieving the complete lifecycle of a change (from batch creation through tool writes, review, approval, and publish) without expensive client-side joins.
4. **Secret Redaction Pipeline:** Default projections apply pattern and entropy redaction to output previews. Raw byte artifacts are stored separately and require explicit audited reveal privileges.

## Dependencies and Coordination

- **Depends on:** `T0002` (State Store) and `T0003` (Content Store for large artifact references).
- **Coordinates with:** `T0014` (Daemon query handlers) and `T0015` (CLI query commands).

## Acceptance

1. **Pagination Stability:** Paginating through operations or events produces stable pages even when hundreds of concurrent writes occur during iteration.
2. **Expired Cursor Handling:** Attempting to use a tampered cursor, an expired cursor, or a cursor from a revoked capability returns an explicit, typed cursor error.
3. **Unified Trace Query (AE12):** Querying a project, path, and time window returns the complete causal chain in a single request without requiring manual client-side stitching.
4. **Stream Quota & Truncation:** Output exceeding the 10 MiB limit per stream is cleanly capped with a `TRUNCATED` marker without corrupting prior chunks.

## Out of Scope

- Client UI rendering of terminal output (delegated to T0015 / T0016).
- Long-term log archiving to external systems.
