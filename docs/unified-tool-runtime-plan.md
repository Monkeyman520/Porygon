---
title: Unified Durable Tool Runtime - Plan
type: feat
date: 2026-09-07
artifact_contract: ce-unified-plan/v1
artifact_readiness: implementation-ready
product_contract_source: ce-plan-bootstrap
execution: code
deepened: 2026-09-07
---

# Unified Durable Tool Runtime - Plan

## Goal Capsule

- **Objective:** Authorized Agents can inspect and stage source-code changes and request publication; users can approve sensitive actions and direct publication or recovery through trusted control clients, with a durable causal history even when the calling Agent or adapter disconnects.
- **Means:** Build a per-user Rust daemon with isolated batches, immutable ChangeBlobs, authenticated local adapters, and recoverable state machines (KTD1, KTD2, KTD4, KTD9).
- **Authority:** Product Requirements define behavior. Key Technical Decisions define implementation mechanisms. Implementation Units must cite both and cannot weaken either.
- **Execution profile:** Greenfield, security-sensitive, fault-injection-first, Windows and Linux.
- **Stop conditions:** Stop publication when path confinement, required recovery content, approval validity, quota reservation, or target-state verification cannot be proven.
- **Tail ownership:** The daemon owns admitted operations until a terminal or durable waiting state. Human-only recovery remains visible through the trusted control plane.

---

## Product Contract

### Summary

Build a local durable tool runtime that exposes safe file, Git, and generated-code operations to Agents while preserving human control, reconstructible change history, and explicit recovery semantics. The runtime stages changes outside the real workspace and publishes only a sealed, approved manifest.

### Problem Frame

Agent tool calls are usually coupled to a transport or Agent process. A disconnect can hide whether an operation started, completed, or left side effects. Direct file writes also lose the exact pre-change state and make multi-file review, rollback, and authorization difficult.

The system must make the daemon, not the Agent, the owner of accepted work. It must preserve enough evidence to explain and reconstruct each change without claiming impossible exactly-once or multi-file atomic guarantees.

### Actors

- A1. **User:** Registers projects, grants sensitive approval, configures storage, resolves recovery, and initiates cleanup.
- A2. **Agent:** Reads and edits an authorized batch, requests approval, and observes durable operation state.
- A3. **Trusted control client:** Authenticated CLI or UI that exercises human-only capabilities for A1.
- A4. **Daemon and workers:** Persist, authorize, execute, verify, recover, and expose query state independently of client lifetimes.

### Key Decisions

- **Daemon owns accepted work.** (session-settled: user-approved — chosen over an in-process library or one-shot CLI: operations must survive Agent exit.) Governs R1-R3, R27.
- **Source changes use isolated batches and explicit publish.** (session-settled: user-directed — chosen over direct workspace writes: every multi-file change needs reviewable before and after state.) Governs R4-R9, R19.
- **Durability is state-based, not a blanket exactly-once claim.** (session-settled: user-approved — chosen over blind replay: arbitrary side effects can remain uncertain after a crash.) Governs R1-R3, R19.
- **Default Agent tools are read, write, Git, and Monty.** (session-settled: user-directed — chosen over default arbitrary shell: command execution must require a separate trusted profile.) Governs R10-R13.
- **Approval and audit are centralized.** (session-settled: user-approved — chosen over Agent-owned consent and logs: disconnects must not erase authority or evidence.) Governs R14-R17, R22-R24.
- **ChangeBlob storage is user-configurable and never auto-collected.** (session-settled: user-directed — chosen over silent degradation or automatic deletion: the user controls evidence retention.) Governs R18, R20-R21, R25.
- **Monty is a constrained fallback.** (session-settled: user-approved — chosen over full Python or using Monty as the security boundary: the Rust host owns authority and durability.) Governs R13.
- **All Git-visible untracked files belong to the batch baseline.** (session-settled: user-directed — chosen over lazy untracked import: the Agent needs visibility and the baseline must remain reconstructible.) Governs R5-R6.
- **Strong Windows writes require Windows 11 24H2+ on local NTFS/ReFS.** (session-settled: user-approved — chosen over an unqualified Windows guarantee: older and network filesystems cannot provide the same race-resistant confinement.) Governs R17.

### Requirements

**Durable ownership and execution**

- R1. A mutating request is durably deduplicated by `(authenticated principal, capability audience, project, client request identity)` plus a canonical request digest before the daemon acknowledges acceptance; a mismatched replay returns a non-disclosing conflict.
- R2. An admitted operation continues after Agent, MCP adapter, CLI, or UI disconnect unless a separate durable cancellation request changes its state.
- R3. Every operation exposes a persistent state, attempt history, retry decision, output cursor, error classification, and recovery action.

**Project, batch, and file history**

- R4. Every mutation names a registered project, concrete workspace, and open batch; no mutation depends on implicit process working directory.
- R5. Batch creation records the project commit hash and immediately snapshots dirty tracked files plus all Git-visible, non-ignored untracked files.
- R6. The committed baseline and ChangeBlobs are sufficient to rebuild the current batch view without the shadow workspace.
- R7. File reads return a version token, and file mutations require an exact expected prior state.
- R8. Every successful create, replace, patch, delete, rename, mode, or symlink change produces an immutable ChangeBlob before success is returned; a multi-file mutation becomes visible through one atomic batch-head transition or reports no successful mutation.
- R9. Text writes apply the accepted EditorConfig and Git format-resolution contract without silently normalizing conflicts or mixed-line-ending replacements.

**Git, Monty, and command execution**

- R10. Git is exposed through structured operations that cannot trigger repository-controlled hooks, filters, helpers, external diff, signing, or other processes.
- R11. The default Agent capability set contains read, write, Git, Monty, batch, operation, and restricted query capabilities.
- R12. Shell is absent from capability discovery by default; tests and formatters run only through user-registered trusted command profiles.
- R13. Monty runs only in a version-pinned worker pool with declared schemas, bounded resources, batch-VFS host calls, and durable memoized host-call result replay. Whole-program deterministic replay is not promised across incompatible snapshots, versions, time, randomness, or undeclared inputs.

**Identity, policy, approval, and confinement**

- R14. OS-authenticated, role-separated capability sessions authorize clients; Agent and trusted-control endpoints are distinct, capability grants are audience-scoped and revocable, and Agent-provided identity remains audit metadata. If same-user role separation cannot be proven, human-only actions remain disabled.
- R15. Sensitive action and publish approval bind the exact project, opened target identities, escaped paths, capability set, policy version, sealed manifest, canonical complete review artifact, command/profile digests, sandbox grade, and expiry.
- R16. File authorization uses handle- or descriptor-relative resolution and validates the opened object instead of trusting canonical string prefixes.
- R17. Writable workspaces must pass a platform capability probe; unsupported Windows, UNC, and network locations default to read-only or visibly weaker compatibility mode.

**Storage, publication, and quotas**

- R18. SQLite is the durable state and audit index, while encrypted per-project blob stores retain content through an explicit cross-store commit protocol.
- R19. Publication validates the approved sealed manifest and uses a per-file journal, commit point, verification, and roll-forward or recovery behavior.
- R20. ChangeBlob stores support trusted path selection, total, project, blob, and batch quotas, an 80% soft warning, a 95% hard stop, and reserved recovery capacity.
- R21. A hard-limit rejection aborts only the owning unpublished batch, preserves its ChangeBlobs, and never triggers automatic garbage collection.

**Query, privacy, and operations**

- R22. CLI, UI, SDK, and Agent-safe MCP views query one daemon API for projects, batches, operations, calls, changes, streams, approvals, artifacts, conflicts, recovery, quota, migration, and cleanup events.
- R23. Query results support table, text, JSON, JSONL, raw bytes, unified diff, and patch, with versioned as-of snapshot pagination and resumable watch cursors bound to query, ordering, schema, authorization scope, and watermark.
- R24. Raw streams and content preserve byte fidelity while previews apply redaction; unredacted reveal requires fresh user presence, exact artifact scope, short expiry, and a separate audit event that never embeds the revealed bytes.
- R25. Backup, store migration, integrity scanning, and user-directed garbage collection are durable, resumable, generation-bound, and preserve reachability under concurrent writes and crashes.
- R26. The first release supports 10,000 operations per day, 32 concurrent operations, 100 MiB ordinary file snapshots, 10 MiB per output stream, one-year metadata retention, and 90-day content retention without automatic deletion.
- R27. The per-user daemon performs recovery before accepting mutations and shuts down without losing admitted operations.
- R28. Security-relevant events form an append-only hash chain with externally protected signed checkpoints and a database epoch; startup, backup, restore, and repair verify continuity before permitting mutations.

### Key Flows

- F1. **Durable submission and reconnect**
  - **Actors:** A2, A4.
  - **Trigger:** An Agent submits a mutation with a new client request identity.
  - **Steps:** The daemon commits acceptance, schedules work, tolerates disconnect, and later resolves the same request or operation with a cursor.
  - **Outcome:** One durable operation exists and its state is discoverable without an in-memory handle.
  - **Covered by:** R1-R3, R22-R23.
- F2. **Batch edit and reconstruction**
  - **Actors:** A2, A4.
  - **Trigger:** An Agent creates a batch for a registered workspace.
  - **Steps:** The daemon captures the commit and working-tree baseline, serves reads, commits ChangeBlobs, and rebuilds the shadow view when required.
  - **Outcome:** The real workspace is unchanged and the batch view is reproducible.
  - **Covered by:** R4-R9, R18.
- F3. **Seal, approve, and publish**
  - **Actors:** A1-A4.
  - **Trigger:** An Agent seals a prepared batch.
  - **Steps:** The daemon recomputes format and policy decisions, validates the manifest, obtains human approval, applies the publish journal, and verifies the target.
  - **Outcome:** The approved content is published or the project enters an explicit conflict or recovery state.
  - **Covered by:** R9, R15-R21.
- F4. **Quota stop and user recovery**
  - **Actors:** A1, A2, A4.
  - **Trigger:** A new reservation would cross the hard limit.
  - **Steps:** The daemon rejects the reservation, aborts the owning unpublished batch, preserves history, and waits for trusted quota, migration, or cleanup action.
  - **Outcome:** No unrecorded write occurs and cleanup remains user-controlled.
  - **Covered by:** R20-R21, R25.
- F5. **Audit and reveal**
  - **Actors:** A1-A4.
  - **Trigger:** A client queries operations, changes, or output.
  - **Steps:** The daemon applies scope and redaction, returns a snapshot or watch cursor, and separately authorizes protected content reveal.
  - **Outcome:** Results are consistent across interfaces and sensitive access is attributable.
  - **Covered by:** R22-R24.

### Acceptance Examples

- AE1. **Covers F1 / R1-R3.** Given the daemon commits a request but the MCP adapter exits before receiving the operation ID, when a new adapter resubmits the same client request identity, then it receives the original operation without duplicating the mutation.
- AE2. **Covers F2 / R5-R8.** Given a dirty repository with visible untracked files, when a batch is created and the real files later change, then the reconstructed batch still contains the bytes captured at batch creation.
- AE3. **Covers F3 / R10, R19.** Given malicious Git filters, hooks, helpers, and diff configuration, when the daemon materializes and publishes a batch, then none of those commands executes.
- AE4. **Covers F3 / R19.** Given a Windows replacement call reports failure after a partial rename, when recovery runs, then the daemon probes target, temporary, and backup identities before it retries or rolls back.
- AE5. **Covers F4 / R20-R21.** Given concurrent reservations at 94% usage, when one reservation would cross 95%, then only its unpublished batch is aborted and no ChangeBlob is auto-deleted.
- AE6. **Covers F5 / R22-R24.** Given an Agent and trusted UI query the same operation, when protected output exists, then both see equivalent metadata while only an approved trusted reveal returns unredacted bytes.
- AE7. **Covers R13.** Given a Monty worker crashes after a completed host mutation but before resuming, when the worker restores, then the stored host-call result is replayed without repeating the mutation.
- AE8. **Covers R16-R17.** Given a symlink, junction, reparse point, or network workspace attempts to escape the registered root, when a mutation is requested, then strong mode fails closed and records the effective security grade.
- AE9. **Covers R14-R15.** Given an Agent runs as the same desktop user as the control UI, when it calls the control endpoint or replays a control capability, then OS-enforced endpoint policy and audience checks reject it and do not disclose privileged state.
- AE10. **Covers R8, R18.** Given a multi-file patch crashes after some blobs finalize, when recovery runs, then the batch head exposes either all committed ChangeBlobs or none and finalized orphans are never inferred as mutations.
- AE11. **Covers R25, R28.** Given backup, migration, or GC overlaps writes and then crashes, when the accepted backup is restored or maintenance resumes, then all reachable blobs authenticate, no active reference is deleted, and the audit checkpoint and database epoch still verify.
- AE12. **Covers F5 / R22-R24.** Given a project, path, and time window, when a user runs one trace query, then CLI/UI return the causally ordered batch, tool call, operation, attempt, ChangeBlob, stdout/stderr, approval, publish/recovery outcome, and batch-creation commit hash without requiring manual joins; JSON/JSONL preserve the stable machine schema while table/text provide the same human-readable narrative.

### Success Criteria

- Every accepted mutation can be resolved after client disconnect by client request identity or durable operation identity.
- Every published byte change has a reconstructible baseline, ChangeBlob chain, policy decision, approval state, and verified terminal outcome.
- Fault injection at every documented database, blob, lease, and publication boundary produces a recognized recoverable or manual-recovery state.
- Cross-adapter conformance proves equivalent authorization, redaction, errors, cursors, and JSON results.
- Strong-mode path and process tests show no repository-controlled executable can bypass the disabled shell policy.

### Scope Boundaries

#### Deferred to Follow-Up Work

- Remote and multi-user control plane.
- Additional protocol adapters beyond MCP, CLI, Rust SDK, and local UI.
- Higher-level Agent workflow tools built over the primitive tool contract.
- Strong writable support for older Windows versions and network filesystems when a verifiable confinement design exists.

#### Outside This Product's Initial Guarantee

- Exactly-once semantics for arbitrary external side effects.
- Execution while the machine has no power.
- Disaster recovery without an independent backup and portable recovery key.
- Strict multi-file atomic visibility to processes that do not participate in the runtime protocol.
- Security against a local administrator, kernel compromise, or daemon-process compromise.

### Dependencies

- Rust toolchain and Cargo workspace with a committed lock file.
- Tokio 1.x and `tokio-util` for bounded asynchronous orchestration.
- `rusqlite` with an owned writer thread and `refinery` for forward migrations.
- Version-pinned `rmcp` 3.x, `monty-pool`, and Monty worker binary with recorded digest.
- Stable `ec4rs` 1.x plus the EditorConfig conformance corpus.
- A supported system Git executable invoked through the constrained Git engine.
- Platform credential stores and OS filesystem/process APIs.

### Sources

- [SQLite WAL](https://www.sqlite.org/wal.html), [synchronous modes](https://sqlite.org/pragma.html#pragma_synchronous), and [online backup](https://www.sqlite.org/backup.html)
- [Linux `openat2`](https://www.man7.org/linux/man-pages/man2/openat2.2.html), [`rename`](https://man7.org/linux/man-pages/man2/rename.2.html), and [`fsync`](https://man7.org/linux/man-pages/man2/fsync.2.html)
- [Windows `CreateFile3`](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfile3), [`FILE_ID_INFO`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_id_info), and [`ReplaceFileW`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew)
- [Git worktree](https://git-scm.com/docs/git-worktree), [attributes and filters](https://git-scm.com/docs/gitattributes), and [attribute queries](https://git-scm.com/docs/git-check-attr.html)
- [EditorConfig specification](https://spec.editorconfig.org/)
- [Monty security](https://pydantic.dev/docs/monty/concepts/security/), [pool architecture](https://pydantic.dev/docs/monty/limitations/pool-architecture/), and [snapshots](https://pydantic.dev/docs/monty/concepts/snapshots/)
- [Tokio graceful shutdown](https://tokio.rs/tokio/topics/shutdown)
- [MCP Rust SDK](https://github.com/modelcontextprotocol/rust-sdk)

---

## Planning Contract

### Key Technical Decisions

- KTD1. **Use a modular Rust workspace around one daemon and an application coordinator.** (session-settled: user-approved — chosen over a library-only or CLI-only design: durable ownership must live outside caller processes.) `domain` contains pure rules and ports; `application` is the only cross-store use-case coordinator; infrastructure crates implement ports; the daemon is only the composition root and transport host.
- KTD2. **Model operations and batches as pure transition rules before adding workers.** State changes are validated in the domain crate and persisted through explicit compare-and-set commands.
- KTD3. **Use SQLite WAL with one dedicated writer thread.** `synchronous=FULL`, short-lived readers, forward-only migrations, and event-sequence watermarks implement R1-R3, R18, and R22-R23 without long reader starvation.
- KTD4. **Use an intent-based cross-store commit protocol with one linearization point.** (session-settled: user-approved — chosen over treating SQLite and files as one transaction: the stores cannot commit atomically.) After authenticated blob finalization and directory durability, one SQLite transaction atomically commits blob references, ChangeBlob edges, the batch-head revision, event sequence, operation result, and reservation-to-usage conversion. Shadow refresh occurs asynchronously after that commit and never changes the reported result.
- KTD5. **Use per-project encrypted content addressing behind a `KeyProvider` port.** Project-keyed plaintext digests, versioned AEAD envelopes whose associated data binds project/blob identity, plaintext length, content kind, compression and key/envelope versions, independent recovery-key wrapping, and project-local deduplication implement R18, R24-R25. Authentication or key failure is corruption/locked state, never not-found.
- KTD6. **Authorize opened objects through platform handles.** Linux descriptor-relative APIs and Windows volume/file identity checks implement R16-R17; string canonicalization remains display metadata only.
- KTD7. **Build Git batches without checkout.** A detached locked no-checkout worktree plus daemon-controlled materialization prevents Git filters from bypassing R10 and preserves R5-R6.
- KTD8. **Resolve text format in a dedicated policy engine.** EditorConfig and Git provide source-attributed decisions at write and seal, while byte content remains authoritative for R9.
- KTD9. **Publish through a durable per-path journal and commit point.** (session-settled: user-approved — chosen over claiming multi-file atomicity: platform replacement can be partially visible or ambiguous.) Verification selects rollback, roll-forward, conflict, or recovery for R19.
- KTD10. **Fence every worker claim.** Attempt generations, process handles, and conditional commits prevent expired workers from mutating durable state for R2-R3.
- KTD11. **Use bounded framed JSON-RPC over role-separated local IPC.** Agent and trusted-control endpoints use distinct OS-enforced access policies and audience-scoped capabilities. Named-pipe DACL/token checks on Windows and private Unix sockets/peer credentials on Linux authenticate peers; user-presence approval is brokered outside the Agent endpoint. Same-user bearer tokens alone are insufficient.
- KTD12. **Separate declarative policy from repository configuration.** (session-settled: user-approved — chosen over executable or self-loosening project rules: untrusted repositories cannot grant authority.) Evaluation records exact sources for R14-R17.
- KTD13. **Use constrained system Git plumbing.** (session-settled: user-approved — chosen over arbitrary Git strings or multiple write engines: system Git preserves object semantics while Rust owns safety.) A scrubbed environment and temporary index implement R10.
- KTD14. **Run Monty only through a pinned, OS-sandboxed local pool adapter.** (session-settled: user-approved — chosen over in-process Monty or full Python: a worker failure must not terminate the daemon or inherit ambient authority.) Workers receive no ambient workspace, key-store, daemon IPC, network, process or credential access; durable host-call identities replay stored results, not an asserted deterministic whole program.
- KTD15. **Use versioned projections plus event-sequence watermarks for query snapshots.** Current-state rows carry `valid_from_seq`/`valid_to_seq` (or are projected from immutable events), and a MACed cursor binds filters, ordering, schema, authorization scope and watermark without holding a long SQLite transaction.
- KTD16. **Keep adapters stateless and contract-conformant.** (session-settled: user-approved — chosen over interface-specific state: MCP, CLI, SDK, and UI must report one durable truth.) The daemon API is implemented before adapters for R1-R3 and R22-R24.
- KTD17. **Treat trusted command profiles as separate capabilities.** (session-settled: user-directed — chosen over a default shell tool: validation needs bounded execution without granting arbitrary commands.) Platform sandbox grades implement R12 and R17.
- KTD18. **Make quota admission transactional per store.** (session-settled: user-directed — chosen over check-then-write and automatic GC: concurrent writers must deterministically select the owning rejected batch.) Reservations and recovery extents implement R20-R21.
- KTD19. **Make the audit trail tamper-evident.** Security events form an append-only hash chain; periodic signed checkpoints and a monotonic database epoch are protected outside SQLite. This detects deletion, reordering, substitution and rollback without claiming security against a compromised daemon, kernel, or administrator.
- KTD20. **Separate inspectable Git reads from Git mutations.** A minimal constrained `git-inspector` used during registration owns safe HEAD/index/status/ignore/attribute/object reads; the later `git-writer` owns worktree journals, temporary-index object creation and integration planning.

### High-Level Technical Design

#### Component topology

```mermaid
flowchart TB
  Clients[Agent, CLI, UI, SDK] --> Adapters[Stateless adapters]
  Adapters --> IPC[Authenticated local IPC]
  IPC --> Daemon[Daemon composition root]
  Daemon --> App[Application runtime and use cases]
  App --> Domain[Pure domain transitions and ports]
  App --> Scheduler[Durable scheduler]
  App --> State[(SQLite writer actor)]
  App --> Content[(Encrypted content stores)]
  Scheduler --> FS[Platform filesystem worker]
  Scheduler --> Git[Constrained Git engine]
  Scheduler --> Monty[Monty pool adapter]
  App --> Query[Versioned query projections]
  Query --> Adapters
```

#### Durable write sequence

```mermaid
sequenceDiagram
  participant C as Client
  participant A as Application service
  participant D as State writer
  participant B as Blob store
  participant V as Batch VFS
  C->>A: Mutation with client request identity
  A->>D: Commit operation intent and reservation
  A->>B: Finalize verified encrypted blobs
  A->>D: Atomic refs + ChangeBlobs + batch head + event + result
  D-->>A: Linearization point committed
  A-->>C: Return durable result
  A->>V: Refresh disposable shadow asynchronously
```

#### Batch lifecycle

```mermaid
stateDiagram-v2
  [*] --> Open
  Open --> Preparing
  Preparing --> Sealed
  Sealed --> Validating
  Validating --> WaitingApproval
  WaitingApproval --> Publishing
  Publishing --> Published
  Open --> AbortedQuota
  Preparing --> AbortedQuota
  Validating --> AbortedQuota
  Sealed --> Conflicted
  WaitingApproval --> Conflicted
  Publishing --> RecoveryRequired
```

#### Implementation dependency graph

```mermaid
flowchart TB
  U1[U1 Foundation, ports, policy kernel] --> U2[U2 Durable state and scheduler]
  U2 --> U3[U3 Content store and quotas]
  U2 --> U4[U4 Platform, Git inspector, projects]
  U3 --> U4
  U2 --> U5[U5 Batch VFS and file tools]
  U3 --> U5
  U4 --> U5
  U4 --> U6[U6 Safe Git writer]
  U5 --> U6
  U2 --> U7[U7 Validation, approval, publisher]
  U3 --> U7
  U4 --> U7
  U5 --> U7
  U6 --> U7
  U2 --> U8[U8 Monty and command profiles]
  U4 --> U8
  U5 --> U8
  U2 --> U9[U9 IPC, query, and CLI]
  U3 --> U9
  U4 --> U9
  U7 --> U9
  U7 --> U10[U10 MCP, UI, service, hardening]
  U8 --> U10
  U9 --> U10
```

### Output Structure

The greenfield repository should begin with this proposed shape:

```text
Cargo.toml
Cargo.lock
rust-toolchain.toml
deny.toml
docs/
  architecture/
  decisions/
  operations/
crates/
  domain/
  application/
  protocol/
  state-store/
  content-store/
  platform-fs/
  project-registry/
  workspace-engine/
  text-policy/
  git-engine/
  scheduler/
  policy/
  publisher/
  monty-adapter/
  command-runner/
  daemon/
  cli/
  mcp-adapter/
  control-ui/
tests/
  conformance/
  fault-injection/
  platform-matrix/
  adversarial-fixtures/
xtask/
```

### Sequencing Constraints

- Domain transitions, the policy kernel, role/capability contract, `KeyProvider` port, UI rendering threat model, and durable state must exist before workers or adapters.
- Content commit and quota reservation must exist before write operations.
- Platform path confinement and the constrained Git inspector must exist before writable project registration or baseline capture.
- The batch VFS must exist before Git, publish, or Monty integration.
- Command-profile validation evidence must exist before the publish flow can leave `VALIDATING`.
- The daemon API and query model must stabilize before MCP and UI adapters.
- Fault injection begins with the first persistence unit and expands with every state machine.

### System-Wide Impact

- **Users:** Receive durable approval, query, recovery, storage, and cleanup surfaces.
- **Agents:** Gain resumable primitive tools and actionable waiting states without human-only authority.
- **Developers:** Must preserve stable schemas, migration checksums, state invariants, and cross-adapter conformance.
- **Operations:** Must validate filesystem security grades, recovery reserves, backups, service startup, and corruption scans.
- **Security:** Must treat repositories, generated code, adapters, workers, Git configuration, and raw output as untrusted.

### Risks and Mitigations

| Risk | Impact | Mitigation |
|---|---|---|
| Cross-store crash window | Missing or orphaned content | Persist intents, finalize blobs before references, reconcile every startup |
| Git config launches code | Shell policy bypass | No checkout, scrub executable config, controlled materialization and plumbing |
| Windows replacement ambiguity | Loss or duplicate application | Per-path identities, post-call probe, `RECOVERY_REQUIRED` on ambiguity |
| Reparse or symlink race | Path escape | Handle-relative access, security-grade probes, fail-closed strong mode |
| Expired worker still commits | Duplicate or stale side effects | Fencing generation on every durable write |
| Monty pre-stable dependency | Crash or snapshot incompatibility | Worker isolation, exact version and digest pin, feature flag, compatibility suite |
| WAL checkpoint starvation | Unbounded disk growth | Event watermark pagination and short read transactions |
| Hard quota abort does not free history | Store remains blocked | Clear UI, reserved recovery space, explicit user migration or cleanup |
| Secret leakage through queries | Credential exposure | Encrypted raw bytes, bounded redacted previews, audited reveal |
| Adapter behavior diverges | Agents receive inconsistent truth | Shared schema fixtures and cross-adapter conformance tests |
| Same-user Agent calls control API | Approval or reveal bypass | Split OS-enforced endpoints, audience-scoped grants, user-presence broker, release-blocking impersonation tests |
| Review artifact hides a material change | Misleading approval | Canonical complete escaped review artifact; exceptional acknowledgement for undisplayed content |
| Backup, migration, or GC loses a live blob | Unrecoverable history | Reachability pins, routing generations, tombstone/unlink/accounting stages, independent restore verification |
| Audit database is rolled back or edited | False history | Event hash chain, external signed checkpoints, database epoch verification |

### Phased Delivery

1. **Foundation:** U1-U4 establish contracts, durable storage, quotas, and platform security grades.
2. **Editing core:** U5-U7 deliver reconstructible batches, safe Git, approval, and publish recovery.
3. **Execution and access:** U8-U9 add Monty, trusted commands, authenticated IPC, queries, and CLI.
4. **Productization:** U10 adds MCP, local UI, service lifecycle, cross-platform packaging, and release hardening.

---

## Implementation Units

| Unit | Title | Primary paths | Depends on |
|---|---|---|---|
| U1 | Foundation, contracts, and policy kernel | `Cargo.toml`, `crates/domain/`, `crates/application/`, `crates/protocol/`, `crates/policy/` | None |
| U2 | Durable state and scheduler | `crates/state-store/`, `crates/scheduler/` | U1 |
| U3 | Content store and quotas | `crates/content-store/` | U1, U2 |
| U4 | Platform paths, Git inspector, and projects | `crates/platform-fs/`, `crates/git-engine/`, `crates/project-registry/` | U1-U3 |
| U5 | Batch VFS and file tools | `crates/workspace-engine/`, `crates/text-policy/` | U2-U4 |
| U6 | Safe Git writer | `crates/git-engine/` | U4, U5 |
| U7 | Validation, approval, and publish recovery | `crates/command-runner/`, `crates/publisher/` | U2-U6 |
| U8 | Monty and trusted commands | `crates/monty-adapter/`, `crates/command-runner/` | U2, U4, U5 |
| U9 | IPC, query, and CLI | `crates/daemon/`, `crates/cli/` | U2-U4, U7 |
| U10 | MCP, UI, service, and hardening | `crates/mcp-adapter/`, `crates/control-ui/` | U7-U9 |

### U1. Foundation, contracts, and policy kernel

- **Goal:** Establish the greenfield Rust workspace, stable domain vocabulary, application/domain ports, early authorization kernel, schemas, dependency policy, and architectural records.
- **Requirements:** R1-R28.
- **Dependencies:** None.
- **Files:** `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `deny.toml`, `crates/domain/src/`, `crates/domain/tests/state_models.rs`, `crates/application/src/`, `crates/policy/src/`, `crates/policy/tests/precedence.rs`, `crates/protocol/src/`, `crates/protocol/schemas/`, `crates/protocol/tests/schema_compatibility.rs`, `docs/architecture/unified-durable-tool-runtime.md`, `docs/decisions/0001-daemon-and-batch-boundary.md`, `docs/decisions/0002-durability-contract.md`, `docs/decisions/0003-capability-and-consent.md`, `docs/decisions/0004-control-plane-isolation.md`.
- **Approach:** Define IDs, entities, pure transitions, application ports, `KeyProvider`, principal/capability audiences, issuance/revocation, deny precedence, decision evidence, safe rendering, error categories, result envelopes, and schema-version rules before transport or storage code. Repository configuration can restrict but never grant authority.
- **Execution note:** Start with transition-table and schema-compatibility tests so later units cannot invent states or public fields.
- **Patterns to follow:** Proposed modular Cargo workspace; one owner per normative rule; committed lock file and release SBOM.
- **Test scenarios:**
  - Parse every public entity and result envelope from a golden fixture and reject unsupported major versions.
  - Reject an illegal operation or batch transition while preserving the prior state.
  - Deserialize an older minor schema with unknown optional fields without changing semantics.
  - Prove every terminal and waiting state maps to a stable error or status category.
  - Reject Agent/control audience confusion, expired or revoked grants, cross-project identifiers, and policy self-escalation in pure contract tests.
  - Escape ANSI/OSC, bidi, confusable paths, and untrusted markup in every non-raw presentation model.
- **Verification:** Architecture records, schemas, state tables, and tests agree on one vocabulary and expose no transport-specific lifecycle.

### U2. Durable state and scheduler

- **Goal:** Implement SQLite migrations, integrity constraints, the single writer actor, durable operation acceptance, versioned projections, tamper-evident events, worker leases, fencing, retry classification, and startup reconciliation skeleton.
- **Requirements:** R1-R3, R18, R22, R27-R28; KTD2-KTD4, KTD10, KTD15, KTD19.
- **Dependencies:** U1.
- **Files:** `crates/state-store/src/`, `crates/state-store/migrations/`, `crates/state-store/tests/migration_and_wal.rs`, `crates/scheduler/src/`, `crates/scheduler/tests/dedup_and_fencing.rs`, `tests/fault-injection/state_transitions.rs`.
- **Approach:** Use a dedicated database thread, bounded/fair request channels with reserved recovery/control capacity, `BEGIN IMMEDIATE`, `foreign_keys=ON`, enum/size checks, unique scoped request/event constraints, full synchronous WAL commits, immutable terminal rows, versioned current-state projections, hash-chained events, and conditional state updates keyed by operation and claim generation. Protect signed checkpoints and the database epoch outside SQLite.
- **Execution note:** Implement the durable acceptance and duplicate-request tests before any worker executes real work.
- **Test scenarios:**
  - Covers AE1. Kill the client after database acceptance but before acknowledgement, then return the original operation for the same client request identity.
  - Expire a worker lease, issue a new generation, and reject output and completion from the old generation.
  - Classify read, write, Git, command, and permission failures into the correct retry behavior.
  - Restart after each operation transition and recover to the same or a stricter state.
  - Hold short readers during writes and prove event-watermark queries do not block WAL checkpoint progress.
  - Reject startup with a newer schema or a changed migration checksum after preserving the database.
  - Detect deleted, reordered, substituted, truncated, or rolled-back events and reject mutation when checkpoint/epoch verification fails.
  - Keep as-of entity pagination stable when a row changes after page one; reject cursors whose query, authorization, redaction policy, schema, or MAC no longer matches.
  - Property-test persisted transition invariants, scoped idempotency, stale-generation fencing, and scheduler fairness under Agent saturation.
- **Verification:** Repeated crashes and duplicate delivery cannot create duplicate operations or allow stale workers to commit.

### U3. Content store and quotas

- **Goal:** Implement encrypted content addressing, ChangeBlob records, transactional quota reservations, store registration, migration, backup integration, and user-directed cleanup planning.
- **Requirements:** R6, R8, R18, R20-R21, R24-R26; KTD4-KTD5, KTD18.
- **Dependencies:** U1, U2.
- **Files:** `crates/content-store/src/`, `crates/content-store/tests/blob_commit.rs`, `crates/content-store/tests/quota_and_gc.rs`, `crates/content-store/tests/migration.rs`, `tests/fault-injection/content_store.rs`, `docs/operations/storage-and-recovery.md`.
- **Approach:** Freeze the versioned encrypted blob envelope and logical-versus-physical accounting first. Bind envelope metadata as AEAD associated data; verify authenticated equality before address reuse. Implement intent, serialized reservation, temporary blob, flush, same-volume finalize, directory flush, verification, atomic reference/ChangeBlob/batch-head/event/result commit, and reconciliation as distinct states. Physically preallocate recovery extents on each participating volume. Keep migration routing generations and GC tombstone/unlink/accounting as trusted, pinned, resumable actions.
- **Execution note:** Use process-kill fault injection for every cross-store boundary before adding batch files.
- **Test scenarios:**
  - Kill execution before and after temporary write, finalize, database reference, and reservation release; reconcile each artifact class correctly.
  - Detect a missing referenced blob as corruption and never return empty content.
  - Deduplicate equal content inside one project without revealing equality across projects.
  - Cross 80% once and emit a persistent deduplicated warning without GC.
  - Covers AE5. Serialize concurrent reservations and abort only the unpublished batch owning the reservation that would cross 95%.
  - Preserve historical ChangeBlobs after quota abort and remain write-blocked until explicit user action.
  - Interrupt store migration and resume reads across pinned source and target store identities.
  - Simulate physical disk exhaustion before configured limits, sparse-file allocation failure, lost keys, swapped project blobs, ciphertext corruption, collision, and unavailable stores without misclassifying corruption as absence.
  - Run backup concurrently with writes, migration, and GC; restore accepted generations independently and verify signed manifest, database epoch, checkpoints, wrapped keys, and complete authenticated reachability.
  - Crash GC at mark-watermark, tombstone, unlink, and accounting boundaries; prove reader/backup/publish pins prevent deletion of live content.
- **Verification:** Every durable reference resolves to authenticated content, quota admission is race-free, and cleanup never deletes referenced content.

### U4. Platform paths, Git inspector, and project registration

- **Goal:** Implement OS-authenticated local identities, credential-backed key providers, workspace capability probes, handle-relative path access, constrained Git inspection, project registration, and fixed baseline capture inputs.
- **Requirements:** R4-R6, R14, R16-R17; KTD6, KTD11, KTD20.
- **Dependencies:** U1, U2, U3.
- **Files:** `crates/platform-fs/src/`, `crates/platform-fs/tests/path_confinement.rs`, `crates/platform-fs/tests/windows_reparse.rs`, `crates/git-engine/src/inspect/`, `crates/git-engine/tests/no_process_inspection.rs`, `crates/project-registry/src/`, `crates/project-registry/tests/registration.rs`, `tests/platform-matrix/workspace_security.rs`, `tests/adversarial-fixtures/paths/`, `tests/adversarial-fixtures/git-config/`.
- **Approach:** Keep platform-specific handle and credential-store operations behind capability-graded interfaces. The minimal Git inspector uses isolated system/global configuration, disabled includes/replace refs/fsmonitor, scrubbed environment, an allowlisted Git version, NUL-delimited parsing, and a process-execution guard. Before opening baseline content, apply protected-path policy, bound file count/time/size, reserve quota, no-follow open ordinary files, record symlink text, reject special files/reparse tags, and verify identities before and after each read.
- **Execution note:** Validate on real Windows and Linux filesystems; mocks cannot prove reparse, sharing, or directory-flush behavior.
- **Test scenarios:**
  - Covers AE8. Reject traversal, symlink, junction, reparse, case-folding, and cross-volume escapes in strong mode.
  - Register Windows 11 24H2 local NTFS/ReFS as writable only when every capability probe passes.
  - Register older Windows, UNC, network, and unsupported filesystems as read-only by default.
  - Detect a file changed during baseline capture and fail batch creation instead of recording mixed-time content.
  - Covers AE2. Snapshot dirty tracked and every Git-visible untracked file, then reconstruct their original bytes after the real workspace changes.
  - Require approval before completing a baseline that contains a protected untracked path.
  - Reject symlink-to-secret, devices, named pipes, sparse quota amplification, excessive depth/count, mutation during scan, and all Git inspection extension-point process launches.
  - Enter durable `LOCKED`/`WAITING_FOR_KEY` states when DPAPI or Secret Service keys are unavailable; verify resumable rotation and portable restore.
- **Verification:** A registered workspace has a reproducible baseline input set and an evidence-backed security grade.

### U5. Batch VFS and file tools

- **Goal:** Implement reconstructible batch views, `read_file`, structured `write_file`, ChangeBlob commit, text-format resolution, prepare, seal, and derived-batch conflict continuation.
- **Requirements:** R4-R9, R18, R20-R21; KTD4-KTD8, KTD18.
- **Dependencies:** U2, U3, U4.
- **Files:** `crates/workspace-engine/src/`, `crates/workspace-engine/tests/read_write_rebuild.rs`, `crates/workspace-engine/tests/batch_lifecycle.rs`, `crates/text-policy/src/`, `crates/text-policy/tests/editorconfig_git.rs`, `tests/adversarial-fixtures/text-policy/`.
- **Approach:** Build the batch view from baseline plus committed ChangeBlobs. Make the filesystem cache disposable. A ChangeBlob binds batch, operation/attempt, parent revision, path identity, before/after hashes, action, metadata and sequence. A multi-file patch prepares every blob then atomically advances one batch head. Rename and case-only rename bind both source and destination preimages. Implement text policy as a source-attributed decision that runs at write and across the full manifest at seal.
- **Execution note:** Drive each mutation from a failing reconstructibility or optimistic-concurrency test.
- **Test scenarios:**
  - Read baseline content, write with its version token, and return the updated batch view without changing the real workspace.
  - Reject a stale expected-before hash and preserve both the batch and ChangeBlob history.
  - Execute create, replace, multi-file patch, delete, rename, mode, and symlink changes with exact before and after content.
  - Delete the shadow workspace and rebuild the same byte and metadata view from durable records.
  - Apply EditorConfig EOL, charset, and final-newline rules and Git EOL fallback with recorded sources.
  - Block explicit EditorConfig and Git attribute conflicts, incompatible working-tree encodings, and unapproved mixed-EOL normalization.
  - Modify `.editorconfig` inside the batch, recompute all affected files at seal, and invalidate the former manifest.
  - Derive a new batch from a conflict while leaving the sealed parent unchanged.
  - Crash after every prepared file in a multi-file patch and prove the visible batch head is all-old or all-new.
- **Verification:** Every file action is optimistic, byte-traceable, reconstructible, and format-stable.

### U6. Safe Git writer

- **Goal:** Extend the U4 inspector with journaled no-checkout worktrees, controlled materialization, temporary-index writes, commit creation, and isolated integration planning.
- **Requirements:** R5-R6, R9-R10, R19; KTD7-KTD8, KTD13, KTD20.
- **Dependencies:** U4, U5.
- **Files:** `crates/git-engine/src/`, `crates/git-engine/tests/no_process_execution.rs`, `crates/git-engine/tests/worktree_and_commit.rs`, `tests/adversarial-fixtures/git-config/`, `docs/operations/git-security.md`.
- **Approach:** Reuse the constrained inspector for reads, safe object plumbing for materialization, and an isolated temporary index for commit construction. Journal common-dir identity and every worktree add, lock, object write, ref update, and remove boundary; never use automatic prune to guess ownership. Scrub executable configuration while retaining and recording EOL-related settings.
- **Execution note:** Begin with adversarial repositories that attempt to launch a marker process from every supported Git extension point.
- **Test scenarios:**
  - Covers AE3. Prove hooks, clean/smudge/process filters, external diff, textconv, fsmonitor, credential helpers, editors, pagers, signing, merge drivers, and submodule commands cannot launch.
  - Create a detached locked no-checkout worktree and materialize ordinary tracked files without changing the real index.
  - Expose filtered or LFS content as unavailable unless safe current bytes or an approved trusted profile exists.
  - Resolve attributes from the final shadow view after the batch changes `.gitattributes`.
  - Create a commit through the isolated index without staging or replacing the user's real staged changes.
  - Reject network, credentials, destructive reset, clean, force, and unsafe integration under default policy.
  - Crash around worktree registration, locking, object creation, ref movement, and removal; recover or quarantine only runtime-owned state without touching unrelated worktrees.
- **Verification:** The Git engine produces correct objects and diffs while shell-disabled mode launches no repository-controlled process.

### U7. Validation, approval, and publish recovery

- **Goal:** Complete trusted validation profiles, durable approval, canonical review artifacts, publish journals, conflict detection, platform replacement, exact commit points, and manual recovery states.
- **Requirements:** R14-R21, R25, R27; KTD6, KTD9, KTD12, KTD17-KTD18.
- **Dependencies:** U2, U3, U4, U5, U6.
- **Files:** `crates/command-runner/src/`, `crates/command-runner/tests/profile_identity.rs`, `crates/publisher/src/`, `crates/publisher/tests/publish_recovery.rs`, `tests/fault-injection/publish.rs`, `tests/platform-matrix/publish_durability.rs`, `tests/adversarial-fixtures/approval-rendering/`, `docs/operations/publish-recovery.md`.
- **Approach:** Treat repository-consuming profiles as untrusted code execution and bind evidence to executable identity/digest, toolchain, typed argv, environment, mounts, network policy, sandbox grade, profile and output digests. Generate one canonical escaped review artifact covering paths, actions, type/mode/symlink changes, binary hashes, format decisions and explicit omissions. Journal authenticated pre/postimages and replacement artifacts before mutation. Persist `COMMIT_DECIDED` only after all approved postimages are present and recoverable; before it recover by verified rollback, after it only roll forward metadata/cleanup.
- **Execution note:** Treat fault injection on real filesystems as the primary proof; unit tests alone are insufficient.
- **Test scenarios:**
  - Invalidate approval after manifest, path, policy, configuration, security grade, or presentation digest changes.
  - Reject an Agent attempt to approve, reveal, change policy, or choose recovery.
  - Detect an external edit before publication and enter conflict without overwriting it.
  - Publish multiple files, terminate at every journal step, and reach the approved state or an explicit recovery state after restart.
  - Covers AE4. Treat a failed Windows replacement as potentially state-changing and probe target, temporary, and backup identities.
  - Roll back before the commit point and roll forward after it when recovery evidence is complete.
  - Continue post-commit-point recovery from reserved space even after the hard quota threshold is reached.
  - Refuse further project publication when no unique safe state can be proven.
  - Refuse ordinary approval for undisplayed material content; require an explicit exceptional acknowledgement bound to the canonical artifact.
  - Reboot immediately before and after `COMMIT_DECIDED`, repeat crashes during recovery, and prove deterministic rollback/roll-forward without overwriting an unrecognized external edit.
  - Cover delete, rename cycles, case-only rename, symlink/mode updates and cross-volume rejection in the journal model.
- **Verification:** No publish path can bypass exact approval, overwrite a conflicting target, or hide an ambiguous outcome.

### U8. Monty and trusted command profiles

- **Goal:** Integrate a pinned OS-sandboxed Monty pool and harden the separately authorized command-profile runner with bounded resources and durable results.
- **Requirements:** R12-R13, R17, R24; KTD10, KTD14, KTD17.
- **Dependencies:** U2, U4, U5.
- **Files:** `crates/monty-adapter/src/`, `crates/monty-adapter/tests/host_call_replay.rs`, `crates/command-runner/src/`, `crates/command-runner/tests/sandbox_grade.rs`, `tests/fault-injection/monty.rs`, `tests/platform-matrix/command_isolation.rs`.
- **Approach:** Pass artifact references and bounded chunks through a single-operation capability channel. Workers receive no ambient handles, workspace mount, key store, daemon/control credentials, network, shell, or process authority. Persist host-call requests and results outside snapshots. Unsupported isolation fails closed; compatibility mode requires an explicit human grant and makes no strong claim. Networked command profiles are deferred from the first release unless a daemon-controlled egress broker is implemented.
- **Execution note:** Prove worker death and replay safety before enabling VFS mutation host calls.
- **Test scenarios:**
  - Covers AE7. Crash a worker after a completed host mutation and replay the stored result without repeating the change.
  - Reject a host-call digest mismatch at the same suspension sequence.
  - Enforce schema, interpreter time, wall time, memory, output, VFS write, and host-call budgets.
  - Reject real-path, network, process, shell, publish, and approval access from generated code.
  - Reject incompatible Monty crate, worker, digest, or snapshot versions.
  - Run an approved formatter profile with only its declared executable, argv, environment names, paths, and network policy.
  - Fail closed or report a weaker command grade when Landlock, cgroup delegation, AppContainer, or required platform controls are absent.
  - Attempt key-store/control-socket access, executable swap, response-file injection, loader/runtime environment injection, process-tree breakaway, malicious build scripts/plugins, encoded secret exfiltration, and cross-project artifact access.
  - On incompatible Monty snapshot, restart only when every prior host call can be safely memoized; otherwise enter an explicit failed/manual state.
- **Verification:** Generated code and trusted commands cannot escape their declared authority, and worker failure cannot duplicate a committed mutation.

### U9. IPC, query, and CLI

- **Goal:** Implement authenticated local JSON-RPC, capability sessions, daemon APIs, output streams, stable query snapshots, watch cursors, and the trusted CLI.
- **Requirements:** R1-R3, R11, R14-R15, R22-R25, R27; KTD3, KTD11-KTD12, KTD15-KTD16.
- **Dependencies:** U2, U3, U4, U7.
- **Files:** `crates/daemon/src/`, `crates/daemon/tests/ipc_auth.rs`, `crates/protocol/tests/rpc_conformance.rs`, `crates/cli/src/`, `crates/cli/tests/query_formats.rs`, `tests/conformance/daemon_cli.rs`, `docs/operations/daemon-lifecycle.md`.
- **Approach:** Bound each frame, nesting, string and collection count before allocation. Authenticate distinct Agent/control endpoints and capability audiences. Apply per-principal/project connection, request, query-complexity, watch, output-bandwidth, operation and reservation limits while reserving control/recovery capacity. Keep each attempt's stdout/stderr as separate append-only sequenced raw-byte artifacts with chunk hashes and explicit complete/truncated/lost status, and render them through one query contract.
- **Execution note:** Start with adapter-loss tests around acceptance and cursor replay before adding human-readable rendering.
- **Test scenarios:**
  - Reject remote, wrong-user, anonymous, stale, and over-scoped IPC sessions.
  - Return the original operation after acknowledgement loss and client reconnection.
  - Stream output to a slow client without blocking the worker, then resume from the last durable cursor.
  - Covers AE6. Return equivalent scoped metadata while requiring separate audited approval for raw protected bytes.
  - Render table, text, JSON, JSONL, raw, diff, and patch from one query result model.
  - Covers AE12. Resolve a project/path/time trace through one first-class causal projection and return the same linked history from CLI and UI without client-side entity joins.
  - Keep a pagination watermark stable under concurrent writes and return an explicit expired-cursor error after retention.
  - Reject same-user Agent access to approval, reveal, policy, recovery, backup and GC endpoints; exercise grant revocation, lookup authorization and cross-principal idempotency collisions.
  - Withhold unknown/binary/high-entropy previews by default; require a file target or explicit unsafe override for raw terminal output and escape ANSI/OSC/bidi in normal renderers.
  - Saturate Agent connections, watches, queries and writes while trusted approval, cancellation, recovery and SQLite progress remain available.
  - Shut down in the specified order and recover admitted operations at restart.
- **Verification:** Local clients receive authenticated, bounded, reconnectable, and schema-stable access to one durable truth.

### U10. MCP, UI, service, and release hardening

- **Goal:** Deliver Agent and human interfaces, per-user service installation, cross-adapter conformance, backup/recovery UX, and platform release gates.
- **Requirements:** R1-R3, R11-R28; KTD11-KTD19.
- **Dependencies:** U7, U8, U9.
- **Files:** `crates/mcp-adapter/src/`, `crates/mcp-adapter/tests/disconnect_and_capabilities.rs`, `crates/control-ui/src/`, `crates/control-ui/tests/approval_and_query.rs`, `crates/cli/src/service/`, `tests/conformance/cross_adapter.rs`, `tests/platform-matrix/reboot_recovery.rs`, `xtask/src/`, `.github/workflows/`, `docs/operations/backup-restore.md`, `docs/operations/quota-and-cleanup.md`.
- **Approach:** Keep MCP disposable and map cancellation only to adapter waiting. Build UI and CLI over the same role-separated control API and canonical review model. Prefer a native isolated UI; a web UI additionally requires loopback-only unpredictable sessions, strict Origin/Host checks, CSRF defense, restrictive CSP, no permissive CORS/unsafe HTML, sandboxed diffs, and clickjacking protection. Export signed backup manifests; restore offline into a fresh staging location, discard sessions/approvals/leases/pending privileged actions, verify every blob and checkpoint, then require path/store re-registration before atomic activation.
- **Execution note:** Prefer install and runtime smoke proof on clean Windows and Linux virtual machines before interface polish.
- **Test scenarios:**
  - Kill MCP after daemon acceptance but before response; reconnect and resolve the original operation.
  - Exit MCP on stdin EOF without cancelling the durable operation and keep protocol stdout free of logs.
  - Omit shell from capability discovery and prove no Agent method can grant human-only authority.
  - Compare equivalent MCP, CLI, SDK fixture, and UI requests for matching state, redaction, policy, error, and query output.
  - Approve a waiting batch after its Agent disconnects and allow a newly authorized Agent to discover the result.
  - Install, restart, upgrade, migrate, back up, restore, and repair the per-user service on clean Windows and Linux systems.
  - Force reboot at database, blob, ChangeBlob, publish, and migration boundaries on NTFS, ReFS, ext4, and btrfs.
  - Show soft-limit warnings, hard-limit abort ownership, unavailable-store waiting, migration progress, and user-confirmed GC accurately in CLI and UI.
  - Reject stored XSS, WebSocket CSRF, DNS rebinding, clickjacking, ANSI/OSC52, bidi, confusable-path and truncated-review approval attacks.
  - Prove backups pin reachable blobs; migration never switches routing before full authenticated target coverage; source cleanup is a later approval; GC uses a durable watermark, reader pins and tombstone/unlink/accounting recovery.
  - Produce release evidence from forced reboot tests on real NTFS, ReFS, ext4 and btrfs VMs, not filesystem mocks.
- **Verification:** Release artifacts preserve the durable contract across adapters, service restarts, supported filesystems, and controlled failure injection.

---

## Verification Contract

| Gate | Proposed owner | Proves |
|---|---|---|
| Formatting and lint gate | `cargo fmt`, Clippy, dependency policy | Reproducible Rust style, no denied warnings, approved dependency graph |
| Workspace tests | `cargo test --workspace` or the repository's selected runner | Domain transitions, schemas, storage, policy, adapters, and unit behavior |
| Contract conformance | `tests/conformance/` | Equivalent authorization, errors, redaction, cursors, and results across interfaces |
| Fault injection | `tests/fault-injection/` | Recovery at every database, blob, lease, ChangeBlob, and publish boundary |
| Platform matrix | `tests/platform-matrix/` | NTFS, ReFS, ext4, btrfs, IPC identity, path confinement, service restart, and durability |
| Adversarial Git and paths | `tests/adversarial-fixtures/` | No repository process execution or path escape under strong mode |
| External conformance | EditorConfig core tests and MCP compatibility fixtures | Standards behavior and supported client interoperability |
| Release verification | `xtask/` | Locked dependencies, Monty digest, migrations, SBOM, backup/restore, and clean-machine smoke tests |

Real filesystem and forced-restart suites are release gates. They cannot be replaced by mocks or process-kill-only tests.

---

## Definition of Done

- Every R-ID is implemented by at least one completed U-ID and verified by a named gate.
- The architecture specification and accepted ADRs match the shipped schemas and state machines.
- All public schema versions, error codes, state transitions, capability discovery, and query representations are documented and covered by compatibility fixtures.
- Durable acceptance, duplicate delivery, Agent disconnect, worker fencing, cancellation, and recovery pass on supported platforms.
- Baseline capture, ChangeBlob reconstruction, text-format resolution, safe Git materialization, and publish recovery pass adversarial and forced-restart tests.
- Approval, protected-content reveal, policy changes, recovery, store migration, and GC remain unavailable to Agent tools.
- Soft and hard quota behavior preserves history and never invokes automatic GC.
- Windows strong-write claims are limited to passing Windows 11 24H2+ local NTFS/ReFS capability probes; unsupported environments display their lower grade.
- Monty and command-profile execution remain bounded, isolated, version-pinned, and incapable of ambient shell or network access.
- CLI, UI, SDK fixture, and MCP return equivalent durable state and query semantics.
- Backup restore reproduces the database, referenced blobs, key material, and integrity report on an independent test installation.
- Release artifacts include a lock file, dependency audit, SBOM, migrations, service installers, recovery runbooks, and operator documentation.
- Dead-end experiments, temporary bypasses, unused schema fields, disabled test branches, and abandoned implementation paths are removed before completion.

---

## Appendix

### Deferred implementation discoveries

- Select the exact Rust toolchain and compatible patch versions through an initial dependency spike; the architecture pins release artifacts but does not pin today's search result.
- Choose the concrete AEAD Rust implementation after validating platform support and misuse resistance against the versioned blob envelope.
- Set final query cursor expiry and internal queue capacities through load tests within R26.
- Select the local UI rendering technology after the trusted control API and cross-origin threat model exist; the UI cannot redefine daemon semantics.

### Documentation Plan

- Maintain the architecture specification under `docs/architecture/`.
- Record irreversible choices under `docs/decisions/` and supersede rather than delete ADRs.
- Publish operator runbooks for daemon lifecycle, storage, backup, restore, publish recovery, Git security, and quota cleanup.
- Generate public schema and CLI reference material from the versioned protocol definitions.
