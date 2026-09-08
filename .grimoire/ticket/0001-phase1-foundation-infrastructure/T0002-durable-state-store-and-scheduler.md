# Durable State Store and Scheduler (U2)

**Ticket ID:** T0002  
**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md` §8, §16.1, §22, §23; `docs/unified-tool-runtime-plan.md` U2; KTD2, KTD3, KTD10, KTD15, KTD19  
**Status:** Todo

## Goal

Implement the SQLite WAL persistence layer with a dedicated single-writer actor, forward-only migrations, integrity constraints, tamper-evident hash-chained audit events, and the durable operation scheduler with request deduplication and monotonic worker lease fencing.

## Affected Surfaces

- **State Store (`crates/state-store`):**
  - Database connection manager with WAL mode, `synchronous=FULL`, `foreign_keys=ON`.
  - Single-writer background actor receiving commands via bounded mpsc channel.
  - Forward-only migrations (`refinery` or embedded SQL scripts) with schema version validation and checksum protection.
  - Tables and constraints: `projects`, `workspaces`, `batches`, `operations`, `attempts`, `audit_events`, `leases`.
  - Tamper-evident audit event hash chaining and external database epoch verification hooks.
  - Versioned projection queries with event-sequence watermark pagination.
- **Scheduler (`crates/scheduler`):**
  - Client request deduplication on `(principal, capability_audience, project_id, client_request_id)` + digest.
  - Monotonic `claim_generation` worker leases with process handle tracking (Linux pidfd / Windows process handle).
  - Retry classifier for operation failures (transient vs terminal vs manual recovery).

## Approach

1. Design relational schema in `crates/state-store/migrations/` enforcing `CHECK` constraints on state enum values and foreign keys.
2. Implement `StateStore` actor running on a dedicated OS thread to serialize all database writes using `BEGIN IMMEDIATE`.
3. Implement hash chaining for audit log records: `current_hash = HMAC-SHA256(prev_hash, event_payload)`.
4. Implement client request deduplication logic: duplicate request with same digest returns existing operation; duplicate request with mismatched digest returns a non-disclosing conflict error.
5. Implement worker lease claiming: every state update and result commit requires the active `claim_generation`; an expired worker write fails.
6. Provide short-lived read connections supporting watermark-based query pagination without starving WAL checkpoints.

## Dependencies and Coordination

- **Blocked by:** T0001 (Needs domain models, entity IDs, state transitions, and error categories).
- **Blocks:** T0003, T0004, T0005 (Content store references and project registrations rely on state store persistence).
- **Coordination risks:** SQLite writer actor channel sizing and backpressure must be tuned so scheduler requests never block indefinitely.

## Acceptance

- [ ] SQLite startup configures WAL mode, `synchronous=FULL`, and verifies migration checksums. Incompatible schema or checksum mismatch halts startup safely.
- [ ] AE1 verified: Killing a mock client after database acceptance returns the identical operation on resubmission of the same client request ID.
- [ ] Submitting the same client request ID with an altered request payload returns a non-disclosing conflict error.
- [ ] Worker fencing test: When a lease expires and generation advances, any write attempt from the old generation is rejected.
- [ ] Audit integrity test: Modifying, reordering, or deleting any historical audit record causes hash-chain verification to fail.
- [ ] Read transactions do not hold long locks; event-sequence watermark pagination functions under continuous background writes.
- [ ] Retry classifier categorizes read transient errors as retryable, permission denials and invalid inputs as non-retryable.

## Out of Scope

- Physical encrypted blob storage (deferred to T0003).
- Network RPC or IPC sockets (deferred to U9/U10).
