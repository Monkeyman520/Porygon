# Foundation: Domain Models, Protocol Envelopes, and Policy Kernel (U1)

**Ticket ID:** T0001  
**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md` §4, §5, §7, §8, §10, §21, §23; `docs/unified-tool-runtime-plan.md` U1  
**Status:** Done

## Goal

Establish the greenfield Rust workspace, pure domain entities, state machines, application ports, versioned result envelopes, error categories, safe presentation rendering filters, and declarative policy precedence kernel without any transport or storage dependencies.

## Affected Surfaces

- **Workspace Configuration:** `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `deny.toml`
- **Domain (`crates/domain`):**
  - Identifiers (`ProjectId`, `WorkspaceId`, `BatchId`, `OperationId`, `AttemptId`, `BlobDigest`, `ChangeBlobId`, `AuditEventId` using sortable UUIDv7 or project digests).
  - Pure state machines: `OperationState` (Received -> Validated -> WaitingApproval -> Queued -> Claimed -> Running -> Verifying -> Succeeded / Failed / Cancelled / Unknown / RecoveryRequired), `BatchState` (Open -> Preparing -> Sealed -> Validating -> WaitingApproval -> Publishing -> Published / Conflicted / AbortedQuota / RecoveryRequired).
  - Entity structs and port traits: `KeyProvider`, `StateStorePort`, `ContentStorePort`, `GitEnginePort`.
- **Protocol & Presentation (`crates/protocol`):**
  - Versioned result envelopes (`request_id`, `operation_id`, `batch_id`, `status`, `attempt`, `outputs`, `artifacts`, `audit_event_ids`, `warnings`, `error`, `recovery_action`).
  - Structured error categories with retryability, state change, and recovery hints.
  - Safe presentation sanitization: ANSI/OSC escaping, bidi control character neutralization, confusable Unicode path rendering.
- **Policy Kernel (`crates/policy`):**
  - Precedence evaluation: `hard_deny > user_request_denial > one_shot_approval > time_limited_grant > user_policy > project_policy > default_policy`.
  - Audience-scoped capability sessions and role separation model (Agent vs Trusted Control).

## Approach

1. Configure root workspace with standard crates: `domain`, `protocol`, `policy`, `application`.
2. Implement pure domain states with strict transition methods returning `Result<NextState, IllegalTransitionError>`.
3. Model public entities with Serde support and JSON schema golden tests in `crates/protocol/tests/schema_compatibility.rs`.
4. Implement policy evaluator in `crates/policy` ensuring untrusted repository configuration cannot loosen user or hard-deny policies.
5. Implement presentation sanitization filters for CLI/UI consumption.

## Dependencies and Coordination

- **Blocked by:** None.
- **Blocks:** T0002, T0003, T0004, T0005 (All downstream crates depend on types and traits defined in `domain`, `protocol`, and `policy`).
- **Coordination risks:** None (root greenfield task).

## Acceptance

- [x] `cargo check` and `cargo test` pass across the entire initial workspace.
- [x] Golden tests verify serialization/deserialization for public entities and result envelopes against versioned JSON schemas, rejecting unsupported major versions.
- [x] Transition table tests prove every illegal operation or batch transition is rejected and leaves prior state untouched.
- [x] Policy engine tests prove that repository-level policies can only tighten, never loosen, user or hard-deny rules.
- [x] Capability session tests verify Agent audience tokens are rejected when presented to control plane requirements.
- [x] Presentation filters escape ANSI escape sequences, OSC strings, directional overrides, and flag confusable homoglyphs in paths.

## Out of Scope

- SQLite or physical file I/O (deferred to T0002 and T0003).
- Network or IPC transport implementations (deferred to U9/U10).
