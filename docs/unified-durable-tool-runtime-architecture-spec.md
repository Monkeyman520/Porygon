# Unified Durable Tool Runtime Architecture Specification

**Status:** Accepted design, pre-implementation  
**Version:** 1.0  
**Date:** 2026-09-07  
**Primary language:** Rust  
**Initial platforms:** Linux and Windows 11 24H2+

## 1. Purpose

This specification defines a local, per-user tool runtime for AI agents and human operators. The runtime records every admitted operation, executes work independently of the calling Agent process, stages source changes in an isolated batch workspace, and publishes reviewed changes to the real workspace through a recoverable transaction.

The first release exposes `read_file`, `write_file`, structured Git operations, and Monty transformations. Arbitrary shell execution is disabled and absent from capability discovery by default.

The key user outcome is traceability: a user can determine which actor performed which operation, against which project and path, at what time, with which inputs, outputs, approvals, retries, file states, and recovery actions.

## 2. Normative language

The terms **MUST**, **MUST NOT**, **SHOULD**, **SHOULD NOT**, and **MAY** are normative.

When this specification conflicts with an implementation convenience, this specification wins. When a platform cannot enforce a required security property, the runtime MUST fail closed or expose a lower security grade without claiming the stronger guarantee.

## 3. Goals and non-goals

### 3.1 Goals

- Persist an operation before acknowledging durable acceptance.
- Continue admitted work after the Agent, MCP adapter, CLI, or UI disconnects.
- Record stable project, workspace, batch, operation, attempt, path, actor, and time identities.
- Stage all code changes away from the real workspace until an explicit publish action.
- Record byte-exact before and after content through immutable ChangeBlobs.
- Make every batch reconstructible without relying on its shadow workspace.
- Require human approval for sensitive capabilities and exact publish manifests.
- Recover deterministically from daemon, worker, process, and machine restarts.
- Expose one query model through CLI, UI, SDK, and MCP-safe views.
- Support configurable encrypted ChangeBlob storage, quotas, warnings, migration, and user-directed cleanup.

### 3.2 Non-goals

- Remote multi-user control plane in the first release.
- A universal exactly-once guarantee for arbitrary external side effects.
- Execution during power loss.
- Disaster recovery without a configured backup on independent storage.
- Strict multi-file atomic visibility on an ordinary active workspace.
- Protection from a local administrator, kernel compromise, or an attacker that controls the daemon process.
- Arbitrary shell, network, credential, or elevated access by default.

## 4. Actors and trust boundaries

| Actor | Trust | Permitted role |
|---|---|---|
| OS user | Trusted within the declared threat model | Owns projects, policies, approvals, storage, recovery, and cleanup |
| Trusted CLI/UI | Trusted only through the role-separated control endpoint and user-presence broker | Registers projects, grants approval, reveals protected content, resolves recovery |
| Agent client | Untrusted | Requests tools, creates and edits batches, observes permitted state |
| MCP adapter | Untrusted and disposable | Maps Agent tool calls to the daemon API |
| Monty program | Untrusted generated code | Computes against declared inputs and the batch VFS |
| Repository content and config | Untrusted | May tighten policy but cannot grant authority or execute processes |
| Git executable | Privileged dependency with constrained invocation | Performs allowlisted Git plumbing under scrubbed configuration |
| Worker process | Untrusted with a fenced lease | Executes one claimed operation under bounded authority |

Possession of an identifier does not grant access. Authorization MUST derive from an OS-authenticated, audience-scoped capability session and its project scope. The Agent and trusted control surfaces MUST use distinct OS-enforced endpoints; a bearer token readable by another same-user process is not a sufficient role boundary. If the platform cannot prove this separation, approval, publish, unredacted reveal, recovery decisions, key export, migration, and GC MUST remain disabled. `agent_id` is audit metadata and MUST NOT be accepted as proof of identity.

## 5. Domain model

| Entity | Definition |
|---|---|
| Project | Stable logical source project identified by `project_id` |
| Workspace | Concrete checkout or worktree identified by `workspace_id`, canonical root, volume identity, and security grade |
| Batch | Immutable-baseline editing transaction that owns a shadow view and a publish manifest |
| Operation | Durable user- or Agent-requested unit of work |
| Attempt | One execution claim for an operation, identified by a fencing generation |
| Blob | Immutable encrypted content object addressed by a project-keyed digest |
| ChangeBlob | Immutable file-change record that references before, after, and patch blobs |
| Artifact | Large result such as output, export, patch, or report referenced from an operation result |
| Approval | Human decision bound to exact content, scope, risk, and expiry |
| PolicyDecision | Recorded evaluation of the effective policy and its sources |
| Store | Registered physical ChangeBlob storage location with quotas and filesystem identity |
| HostCall | Durable Monty suspension request and replayable result |
| QuerySnapshot | Expiring, MACed as-of cursor bound to query, ordering, schema, authorization scope, and event watermark |

### 5.1 Identity rules

- Public durable entities MUST use collision-resistant sortable identifiers such as UUIDv7.
- Every mutating request MUST include a client-generated `client_request_id` scoped by authenticated principal, capability audience, and project, plus a canonical request digest.
- Duplicate submission of the same scoped client request and digest MUST return the original operation. The same identity with a different digest MUST return a non-disclosing conflict. Every operation lookup is independently authorized.
- Paths MUST be recorded as the submitted path, canonical resolved path, and project-relative path.
- A workspace path move MUST create a new path-history record instead of mutating historical events.
- All wall-clock timestamps MUST use UTC. Durations MUST use a monotonic clock.

## 6. System topology

```mermaid
flowchart TB
  Agent[Agent] --> MCP[MCP stdio adapter]
  Human[User] --> CLI[Trusted CLI]
  Human --> UI[Local control UI]
  SDK[Rust SDK] --> AgentIPC[Agent endpoint]
  MCP --> AgentIPC
  CLI --> ControlIPC[Trusted control endpoint]
  UI --> ControlIPC
  AgentIPC --> Daemon[Per-user Rust daemon]
  ControlIPC --> Daemon
  Daemon --> App[Application use-case coordinator]
  App --> Domain[Pure domain state machines and ports]
  App --> Scheduler[Durable scheduler]
  App --> DB[(SQLite WAL)]
  App --> Store[(Encrypted blob stores)]
  Scheduler --> Workers[Isolated workers]
  Workers --> VFS[Batch VFS and shadow cache]
  Workers --> Git[Constrained Git plumbing]
  Workers --> Monty[monty-pool workers]
  App --> Audit[Versioned audit and query projections]
```

The daemon is the only state owner. Adapters MAY wait synchronously, but an adapter disconnect MUST NOT cancel an operation or revoke a worker lease.

## 7. Capability model

### 7.1 Default Agent capabilities

| Capability | Default |
|---|---|
| Read ordinary project files | Enabled |
| Read protected paths or raw secrets | Disabled pending approval |
| Write the batch VFS | Enabled |
| Seal and request publish approval | Enabled |
| Read local Git status, diff, log, and objects | Enabled through structured methods |
| Mutate the isolated Git view | Enabled through structured methods |
| Monty transformations over declared batch inputs | Enabled |
| Shell, network, credentials, elevation, and project-external paths | Disabled |

### 7.2 Human-only capabilities

Only the trusted CLI/UI, through the control endpoint and fresh user-presence proof where required, MAY register projects, change security policy, approve sensitive actions, reveal protected content, enable trusted command profiles, decide recovery, migrate stores, export recovery keys, or run garbage collection. Capability issuance records audience, scope, expiry, revocation generation, issuer, and bootstrap evidence.

### 7.3 Policy precedence

Policy evaluation MUST use this precedence:

```text
hard deny
user denial for this request
one-shot approval
time-limited grant
user policy
project policy
default policy
```

Repository policy MAY tighten authority. It MUST NOT loosen user or hard-deny rules. A batch change to the runtime's project policy becomes effective only for a later batch.

## 8. Durable operation lifecycle

```mermaid
stateDiagram-v2
  [*] --> Received
  Received --> Validated
  Validated --> WaitingApproval
  Validated --> Queued
  WaitingApproval --> Queued
  Queued --> Claimed
  Claimed --> Running
  Running --> Verifying
  Running --> Succeeded
  Running --> Failed
  Running --> CancelRequested
  CancelRequested --> Verifying
  Verifying --> Succeeded
  Verifying --> Failed
  Verifying --> Unknown
  Queued --> Cancelled
  Unknown --> RecoveryRequired
  RecoveryRequired --> Succeeded
  RecoveryRequired --> Failed
```

The daemon MUST commit the request and deduplication key before acknowledging durable acceptance. A transport timeout after acceptance is represented as a pending lookup, not operation failure.

Workers claim operations with a lease and monotonic `claim_generation`. Every output, state transition, ChangeBlob commit, and completion update MUST compare the active generation. An expired worker cannot commit after a new worker has claimed the operation.

Linux SHOULD retain a pidfd. Windows SHOULD retain a process handle. A PID alone is insufficient because it may be reused.

### 8.1 Cancellation

- Agent disconnect does not request cancellation.
- Cancellation is a separate durable operation.
- A queued operation can become `CANCELLED`.
- A running operation becomes `CANCEL_REQUESTED` and is terminated cooperatively where possible.
- A process exit does not prove absence of side effects.
- An uncertain outcome MUST enter verification or recovery.

### 8.2 Retry policy

- Read-only operations MAY retry transient failures.
- Writes MAY replay only when the same operation and expected-before hash make the action idempotent.
- Git mutation MAY retry only after proving repository state is unchanged.
- Trusted commands and future shell operations MUST NOT retry unless a registered verifier proves safety.
- Permission denial, conflict, invalid input, and hard quota rejection are not retryable.
- Every attempt and retry decision MUST be persisted.

## 9. Project registration and workspace security

Project registration is a trusted action. Registration MUST record the logical project, concrete workspace, canonical root, volume identity, Git identity, filesystem capabilities, and security grade.

### 9.1 Strong writable support

- Linux requires a local filesystem and successful runtime probes for descriptor-relative confinement.
- Windows strong writable support requires Windows 11 24H2 or later, local NTFS/ReFS, root and parent handle verification, volume/file identity checks, and path-redirection defenses.
- Older Windows, UNC paths, network filesystems, unsupported reparse configurations, and unreliable volume semantics are read-only by default.
- A user MAY enable a weaker compatibility mode. The UI and audit record MUST label it as weaker isolation.

### 9.2 Path resolution

Authorization MUST be based on the object opened through a trusted root handle, not on string canonicalization alone.

- Linux SHOULD use descriptor-relative APIs and `openat2` resolution constraints where available.
- Windows MUST reject or explicitly control reparse-point traversal and verify the opened object's volume and file ID.
- Rename and delete MUST operate through verified parent handles.
- Symlink inspection and symlink following are separate operations.
- Cross-volume rename MUST NOT be treated as atomic.

## 10. Batch workspace and baseline

### 10.1 Batch state

```mermaid
stateDiagram-v2
  [*] --> Open
  Open --> Preparing
  Preparing --> Open
  Preparing --> Sealed
  Sealed --> Validating
  Validating --> WaitingApproval
  WaitingApproval --> Publishing
  Publishing --> Published
  Open --> AbortingQuota
  Preparing --> AbortingQuota
  Validating --> AbortingQuota
  Sealed --> AbortingQuota
  WaitingApproval --> AbortingQuota
  AbortingQuota --> AbortedQuota
  Sealed --> Conflicted
  WaitingApproval --> Conflicted
  Publishing --> RecoveryRequired
  Conflicted --> [*]
  Published --> [*]
  AbortedQuota --> [*]
```

A sealed batch is immutable. Conflict resolution uses `inspect`, `discard`, or `derive`. `derive` creates a new batch against the current target and records the old batch as its parent.

### 10.2 Baseline capture

At batch creation the runtime MUST record the current Git commit hash as `base_commit_hash`. The commit hash does not represent dirty or untracked content.

The baseline MUST also include:

- Git index state;
- the complete bytes and metadata of every dirty tracked file;
- the complete bytes and metadata of every Git-visible, non-ignored untracked file;
- file type, permission, symlink, encoding, and content digests;
- the source and effective value of relevant Git and EditorConfig configuration.

Untracked files are visible to the Agent. Sensitive untracked files MAY expose their existence before approval, but the batch cannot enter `OPEN` until required baseline content is approved and snapshotted. Ignored files are not included by default.

The runtime MUST apply protected-path policy and reserve storage before opening baseline content. Enumeration and capture MUST have configurable count, depth, time, logical-size, and physical-allocation bounds. Files are opened handle-relatively without following links; symlink text is recorded; devices, named pipes, unsupported reparse tags, and other special files are rejected. File identity is verified before and after reading. Any race, quota failure, or incomplete content MUST fail the entire batch creation.

### 10.3 Workspace materialization

- A Git batch uses a detached, locked worktree created without checkout.
- The runtime materializes files itself from safe Git object reads and captured working-tree bytes.
- A non-Git project uses an on-demand shadow workspace.
- Hard links MUST NOT be used as copy-on-write emulation.
- The shadow workspace is disposable and MUST be reconstructible from the committed baseline plus ChangeBlobs.

## 11. File tool semantics

### 11.1 Read

`read_file` reads the current batch view: immutable baseline plus committed batch changes. It returns a content hash or version token for optimistic concurrency.

The tool MUST support byte ranges, line ranges, pagination, binary identification, explicit symlink inspection, and large-content artifact references. A live-workspace read outside a batch MUST be labeled as live and MUST NOT supply a batch write precondition.

### 11.2 Write

`write_file` is a structured discriminated operation with these actions:

- create;
- replace;
- apply patch;
- delete;
- rename;
- change mode;
- change symlink.

Each action MUST carry the expected prior hash or the explicit expectation that the target does not exist. Ambiguous text replacement MUST fail when a match is not unique.

### 11.3 ChangeBlob

Each successful change creates an immutable ChangeBlob containing:

- stable identity and timestamps;
- project, workspace, batch, operation, and attempt identities;
- original, resolved, and project-relative paths;
- change type;
- before and after blob references;
- patch blob reference when applicable;
- before and after metadata;
- text-format decision and its sources.

The runtime MUST commit the ChangeBlob before it returns success. Historical ChangeBlobs MUST NOT be edited or deleted as part of rollback. A rollback is a new change in a new reversal batch.

Each ChangeBlob MUST bind the batch, operation and attempt, parent batch revision, path identity, action, before and after hashes, metadata, and immutable sequence. Rename and case-only rename bind both source and destination preimages. A multi-file mutation prepares all required blobs, then exposes them through one SQLite batch-head transition; a crash before that transition leaves only unreferenced prepared artifacts and no partial visible mutation.

## 12. Text format resolution

The byte representation is authoritative.

- Binary content and paths with Git `-text` receive no text normalization.
- EditorConfig `end_of_line` is the writer target when present.
- If EditorConfig does not set EOL, the runtime uses effective Git path `eol`, then `core.autocrlf`, then `core.eol`.
- If neither system resolves an EOL, an existing file keeps its current format.
- New text files default to UTF-8 without BOM and LF.
- EditorConfig `insert_final_newline` alone decides final-newline behavior. An unspecified value preserves the current state.
- EditorConfig `charset` and Git `working-tree-encoding` MUST be compatible. Conversion MUST pass a decode/encode round-trip before replacement.
- A conflict between EditorConfig and explicit `.gitattributes eol` blocks sealing.
- A conflict with local Git defaults follows EditorConfig and emits an audit warning.
- Patch edits preserve untouched mixed line terminators. Whole-file replacement of mixed-EOL content requires an explicit normalization decision.
- EditorConfig discovery is clamped at the registered workspace root and records that clamp.
- A batch that modifies `.editorconfig` or `.gitattributes` MUST recompute the entire manifest at seal and invalidate stale approval.

The implementation SHOULD use the official EditorConfig conformance suite and Git's own machine-readable attribute resolution instead of duplicating Git precedence rules.

## 13. Git subsystem

The Agent receives structured Git methods, not arbitrary Git command strings. Git is divided into a constrained inspector and a constrained writer. Registration and baseline capture MUST use the inspector; they MUST NOT call an unconstrained Git command before the writer module exists.

### 13.1 Safe execution

- All Git calls use executable plus argv and an explicit working directory.
- The runtime MUST prevent repository-controlled process execution through hooks, clean/smudge/process filters, external diff, textconv, fsmonitor, credential helpers, editors, pagers, signing, merge drivers, and submodule update commands.
- Worktree creation MUST use no-checkout mode.
- Reads MUST use stable machine formats and disable external diff and text conversion.
- Writes SHOULD use controlled plumbing and a temporary isolated index.
- Global and local configuration MUST NOT be discarded wholesale because EOL decisions depend on it. Executable configuration is overridden or rejected item by item.
- A filtered file such as Git LFS content is unavailable unless the current bytes were safely snapshotted or a separately approved trusted profile materializes it.
- The inspector MUST isolate system/global configuration, disable includes, replace refs, optional locks and fsmonitor, scrub the environment, validate the Git executable/version, use NUL-delimited results, and run under a process-execution guard.
- Worktree registration, locking, object writes, ref updates, and removal modify the common Git directory and therefore require a durable ownership journal. Recovery MUST NOT use automatic prune to guess which state belongs to this runtime.

### 13.2 Separation of operations

Batch changes are independent of the real Git index. Publishing files does not stage them. Creating a commit in the batch, integrating that commit, publishing working-tree files, and pushing to a remote are separate operations with separate policy decisions.

Network, credentials, tags, force operations, destructive reset, clean, checkout, and rebase are disabled or sensitive by default.

## 14. Monty subsystem

Monty is a replaceable generated-code fallback. It is not the durable scheduler, OS sandbox, or system authority boundary.

- Untrusted code MUST run through a version-pinned local `monty-pool` worker under an OS-enforced restricted identity/sandbox, not the in-process interpreter.
- The worker path and binary digest MUST be explicit.
- Rust crate and worker versions MUST match.
- Input and output MUST satisfy versioned JSON schemas.
- Host functions are limited to declared batch VFS operations, bounded structured logging, and pure helpers.
- Monty cannot publish, approve, access real paths, open network connections, spawn processes, or invoke shell.
- The default interpreter memory budget is 256 MiB and execution budget is 10 seconds. The supervisor enforces an independent wall-clock deadline and output quota.
- Snapshot state is only an interpreter continuation. It does not replace durable host state or ChangeBlobs.
- The worker receives no ambient real-workspace mount, content-store key, daemon/control credential, inherited privileged handle, network, process, or shell capability. All host calls traverse a single-operation capability channel and are re-authorized by the Rust host.

Each host call ID MUST derive from the operation, code digest, suspension sequence, and call digest. The daemon stores both the request and serialized result. A restored program receives the prior stored result without repeating a completed mutation. A digest mismatch at the same suspension sequence fails deterministically. This is memoized host-call result replay, not a promise that the whole generated program is deterministic across version changes, time, randomness, undeclared inputs, or incompatible snapshots. If restart cannot prove safe replay, the operation enters an explicit failure or human-review state.

Monty remains a pre-stable dependency and MUST be isolated behind an adapter, exact version pin, compatibility test, and feature flag. See the [Monty security model](https://pydantic.dev/docs/monty/concepts/security/) and [snapshot limitations](https://pydantic.dev/docs/monty/concepts/snapshots/).

## 15. Trusted command profiles and shell

The shell tool is disabled and absent from MCP capability discovery by default.

A trusted command profile MAY execute a specific program and constrained argv template for formatting, code generation, lint, build, or test. Any profile consuming repository configuration or source is treated as untrusted code execution. Profiles require trusted user registration and bind executable identity and digest, toolchain version, typed arguments, environment, mounts, network policy, sandbox grade, profile digest, resource limits, and result verifier. Loader/runtime and tool-wrapper variables are denied unless explicitly modeled. Process trees are kill-on-close with no breakaway.

- Linux strong command isolation requires runtime probes for Landlock, `no_new_privs`, seccomp, namespaces, and cgroup v2 delegation.
- Windows uses Job Objects for process-tree and resource control plus AppContainer/LPAC and explicit DACLs for filesystem and network isolation.
- A Job Object or seccomp alone MUST NOT be described as a complete sandbox.
- If required controls are unavailable, execution fails closed. A separately enabled compatibility mode requires exact human approval and MUST NOT claim strong isolation.
- Networked profiles are deferred from the first release unless all egress is mediated by a daemon broker that validates and pins public destinations, revalidates redirects, blocks loopback/private/link-local/metadata ranges, strips ambient proxy settings, and separates network from credential grants.

## 16. Storage architecture

### 16.1 SQLite state store

SQLite in WAL mode is the durable state and audit index. It uses `synchronous=FULL` for critical transactions and a dedicated writer thread. Read connections are short-lived.

The runtime MUST NOT perform blob I/O, hashing, Git, or filesystem operations inside a database transaction. `foreign_keys=ON`, state/size `CHECK` constraints, unique scoped request and event constraints, and foreign keys MUST also enforce critical invariants. Event allocation and its state change commit together; terminal states and sealed manifest revisions are immutable in both Rust and SQLite. Schema migration is forward-only, checksum-protected, preceded by integrity checking and an online backup. Migrations use expand/backfill/verify/contract; long backfills are chunked, resumable and idempotent. An older binary MUST refuse a newer or incompatible schema.

WAL storage MUST be local. Long-lived query transactions are prohibited because they can prevent checkpoint progress.

### 16.2 Blob format

Blob content is encrypted per project. The format contains at least:

- format and key versions;
- nonce;
- plaintext length;
- authenticated metadata digest;
- ciphertext and authentication tag.

The storage address uses a project-keyed plaintext digest. AEAD associated data binds project ID, blob ID, plaintext length, content kind, compression, and key/envelope versions. An existing address is reused only after authenticated equality verification; a collision fails closed and never overwrites. Deduplication occurs within a project, not across projects. Master keys use a `KeyProvider` backed by the platform credential store. Missing keys, envelope mismatch, or authentication failure are explicit locked/corruption states, not not-found. Portable backups require a separately wrapped recovery key because machine-bound key protection is not portable. Rotation uses dual-read/new-write until every reachable blob verifies under the target version.

### 16.3 Cross-store commit protocol

```mermaid
sequenceDiagram
  participant C as Client
  participant D as Daemon
  participant DB as SQLite writer
  participant S as Blob store
  participant V as Shadow cache
  C->>D: Mutating request with client_request_id
  D->>DB: Commit operation intent and quota reservation
  D->>S: Write encrypted temporary blobs
  D->>S: Flush, atomic rename, directory sync, verify
  D->>DB: Atomic refs + ChangeBlob + batch head + event + result + accounting
  DB-->>D: Linearization point committed
  D-->>C: Durable success envelope
  D->>V: Refresh disposable batch view asynchronously
```

Startup reconciliation MUST classify temporary blobs, unreferenced finalized blobs, missing referenced blobs, incomplete ChangeBlobs, stale reservations, and stale worker claims. Missing referenced content is corruption and MUST NOT be converted to an empty value.

A blob is semantically visible only after its authenticated finalized file exists and the linearization transaction commits its reference. Finalized but unreferenced blobs are orphans and MUST NOT be inferred as mutations. The database MUST never reference an unfinalized or unauthenticated blob.

## 17. Publish protocol

Publish is a recoverable multi-file transaction, not a claim of strict multi-file atomic visibility.

Before publication the daemon MUST:

- acquire its internal project lock;
- re-resolve and verify every path by handle;
- compare every target with the captured baseline;
- verify approval against the exact sealed manifest and canonical complete review artifact;
- verify all recovery blobs are locally readable;
- reserve emergency space on every participating volume;
- persist the publish manifest and per-path journal.

Before the first workspace mutation, the journal MUST bind authenticated preimage/postimage content, target identity/hash, temporary and backup identities, intended metadata, ordered action, and durability-barrier state. Recovery may write only when observed target, temporary, and backup state matches a journaled state; any unknown external state becomes conflict or manual recovery.

### 17.1 Per-file application

Linux uses same-directory temporary files, file flush, atomic rename, and parent-directory flush. Windows uses same-volume replacement primitives and records target, replacement, backup, and file identities.

A Windows replacement error MAY have changed state. The runtime MUST reopen and verify the target, backup, and temporary files after success or failure. An ambiguous result enters `APPLY_RESULT_UNCERTAIN`; if the runtime cannot prove one safe state, the project enters `RECOVERY_REQUIRED` and blocks further publication.

### 17.2 Commit point

- Reversible per-path replacements are applied and verified first. The exact publish commit point is the durable batch marker `COMMIT_DECIDED`, written only after every approved postimage is present and recoverable.
- Before `COMMIT_DECIDED`, cancellation requests verified rollback to the preimages. Incomplete rollback evidence enters manual recovery instead of guessing.
- After `COMMIT_DECIDED`, cancellation is rejected as too late and recovery only rolls forward metadata and cleanup.
- A hard quota signal after the commit point cannot interrupt recovery.
- Revocation after the commit point creates a new reversal batch.
- Transactional NTFS is not used.

## 18. Approval and consent

Sensitive work enters a durable waiting state. Approval does not depend on the requesting Agent remaining connected.

An approval record binds:

- OS-authenticated user identity;
- exact project, workspace, paths, tools, capability set, and risk;
- sealed manifest and canonical review-artifact digests;
- escaped path bytes, target identities and hashes, all create/delete/rename/type/mode/symlink changes, binary hashes, format decisions, and explicit omitted or truncated markers;
- executable/profile/toolchain/output digests and sandbox grade for validation evidence;
- requested and granted scopes;
- creation, expiry, use, revocation, and decision times;
- the policy version and resolution sources.

Approval expires when the manifest, resolved path, policy, configuration, or security grade changes. Sensitive approvals expire before execution if unused for the configured interval. A human can revoke before the relevant commit point.

Ordinary approval MUST be refused when material content is undisplayed. Exceptional binary, oversized, or otherwise undisplayable artifacts require a separate explicit acknowledgement bound to the exact canonical artifact. Paths, diffs, messages, stdout, and errors are untrusted presentation data: normal CLI/UI renderers escape ANSI/OSC, bidirectional controls and markup and make confusable path bytes visible.

## 19. Quotas, warnings, and cleanup

Each store supports a trusted user-level path, a per-project path override, total quota, project quota, single-blob limit, and batch limit. Repository configuration cannot select a physical storage path.

Quota accounting defines logical and physical bytes separately and serializes authenticated referenced bytes, finalized orphans awaiting reconciliation, temporaries, reservations, migration copies, publish backups, outputs, and recovery reserve. Each participating volume physically preallocates `max(5% of configured quota, 2 GiB)` for recovery so ordinary work cannot consume it. Startup must replenish or re-establish the reserve before accepting mutations.

- Soft limit defaults to 80%. Crossing it emits a deduplicated persistent warning and does not run GC.
- Hard limit defaults to 95%. A reservation that would cross it is rejected atomically.
- Only the unpublished batch that owns the rejected reservation enters `ABORTING_QUOTA` and then `ABORTED_QUOTA`.
- Existing reservations remain valid.
- Historical ChangeBlobs remain and aborting a batch MUST NOT be presented as freeing store space.
- The store rejects new writes until the user raises quota, migrates the store, or explicitly cleans eligible content.
- Publication after its commit point uses reserved recovery capacity and is not cancelled by the hard limit.

Garbage collection is user-triggered. Retention ages are eligibility thresholds, not permission to delete. GC computes a durable-watermark mark set covering batches, ChangeBlob history, publish/recovery journals, backups, migrations, approvals/manifests, active readers/exports, and retained audit artifacts. Deletion uses reader pins and tombstone, durable unlink, and finalized-accounting stages. Audit metadata remains after content expiry.

Store migration uses a durable manifest, per-blob copy status, and routing generation. Every reference remains readable from at least one authenticated store. Target content and recovery capacity MUST fully verify before the routing generation switches atomically. Source deletion is a later user-approved GC action, never part of migration success.

A successful backup names one generation and contains a consistent SQLite snapshot, every reachable blob, store routing and migration journals, policy/schema versions, encryption parameters, wrapped portable keys, database epoch, audit checkpoint, and a signed inventory. Backup pins reachable objects or quiesces mutations until collection completes. Restore occurs offline into an empty or quarantined destination, verifies every blob and migration, rejects downgrade/epoch rollback, discards sessions, approvals, leases, and pending privileged actions, then requires project/store re-registration before atomic activation.

## 20. Local IPC and adapters

The daemon exposes length-prefixed, size-bounded JSON-RPC over separate Agent and trusted-control local IPC endpoints.

- Windows uses a named pipe that rejects remote clients, has an explicit current-user/logon-session DACL, and verifies the client token.
- Linux uses a pathname Unix socket in a user-owned `0700` runtime directory, socket mode `0600`, and peer UID verification.
- Frames are bounded before allocation or JSON decode.
- Internal queues are bounded and expose backpressure.
- Frame depth, string and collection counts, connections, outstanding requests, query cost, watches, output bandwidth, operation rate, and reservations are limited per principal and project. Scheduler fairness reserves capacity for control, cancellation, recovery, integrity work, and the SQLite writer.

MCP runs as a disposable stdio adapter. Its stdout contains only protocol messages; logs use stderr. MCP cancellation stops adapter waiting, not the durable operation. Capability discovery omits disabled shell. MCP task extensions MAY mirror state but are not authoritative.

## 21. Public API surfaces

### 21.1 Agent surface

The Agent surface contains:

- project and workspace discovery;
- batch creation, status, prepare, seal, approval request, and abort request;
- `read_file`, `write_file`, `git`, and `monty`;
- operation lookup, wait, watch, and cancel request;
- restricted policy explanations, audit queries, and artifact access.

### 21.2 Trusted control surface

The trusted CLI/UI adds project registration, approvals, policy, shell and network enablement, content reveal, storage, backup, GC, conflict derivation, and recovery decisions.

### 21.3 Result envelope

Every tool returns one versioned result envelope with:

```text
request_id, operation_id, batch_id, project_id, workspace_id,
tool, status, risk, attempt, started_at, finished_at,
inputs_digest, outputs, artifacts, audit_event_ids,
warnings, error, recovery_action
```

Large content is represented by bounded previews and artifact references. Errors contain a stable code, category, retryability, state-change flag, approval requirement, recovery hint, and causal operation reference.

## 22. Query and audit

CLI, UI, SDK, and Agent-safe MCP views use one daemon query API. Direct database access is unsupported.

Queryable entities include projects, workspaces, batches, operations, attempts, tool calls, ChangeBlobs, streams, approvals, policy decisions, artifacts, conflicts, recovery, quota, migration, and GC events.

Filters include project, workspace, batch, operation, actor, Agent, tool, state, risk, error, current or historical path, change type, time, approval state, and content digest.

Supported representations are:

- human-readable table;
- detailed text;
- JSON document;
- JSON Lines stream;
- raw output or blob;
- unified diff;
- applicable patch.

Each attempt owns separate append-only stdout and stderr streams. Chunks record sequence, timestamp, byte count, digest, encoding metadata, redaction state, and complete/truncated/lost status; retry output is never merged across attempts. Binary raw output requires a file target or explicit unsafe terminal override.

Stable pagination uses versioned projections (`valid_from_seq`/`valid_to_seq`) or immutable event projection plus an event-sequence watermark, not a long-held SQLite transaction. The cursor is MACed and binds query filters, ordering, schema, authorization scope, redaction policy, and watermark. Watch uses a durable cursor and tolerates duplicate delivery. Cursor expiry, revoked scope, and missing content are explicit states. Schema versions and CLI exit codes are stable public contracts.

Redaction is not a confidentiality boundary. Workers and Agent sessions are prevented from receiving protected data in the first place. Unknown, binary, or high-entropy previews are withheld by default. Unredacted content requires fresh trusted user presence, exact artifact scope, short expiry, and a separate audit event that never contains the revealed bytes; a reveal never becomes a reusable Agent capability.

## 23. Audit integrity and privacy

Audit events are append-only and hash-chained. Periodic signed checkpoints and a monotonic database epoch are protected outside the database. Startup verifies chain continuity, checkpoint freshness, epoch, and referenced blob integrity before accepting mutations. Backup/restore preserves and verifies these values and rejects silent rollback. The first release claims tamper evidence only and does not claim immutability against an administrator that can replace both data and keys.

The runtime permanently stores structured metadata, state transitions, parameter digests, policy decisions, exit state, and content digests. Raw content follows encryption and retention policy. Previews apply secret redaction. Missing, expired, unavailable, truncated, or crash-lost data MUST be labeled rather than replaced with an empty value.

## 24. Service lifecycle and upgrades

The daemon runs as a per-user background service. Startup performs schema compatibility checks, integrity checks, store probes, recovery-space checks, stale lease reconciliation, cross-store reconciliation, and publish recovery before accepting mutations.

Shutdown proceeds in this order:

1. stop accepting new IPC mutations;
2. persist or release unclaimed work;
3. request cooperative cancellation of transient tasks;
4. close worker trackers and pools;
5. checkpoint and close SQLite;
6. leave durable operations queued or in verifiable recovery states.

Upgrades require a verified pre-upgrade backup and forward-only migrations. Application rollback is allowed only while the schema remains inside the prior binary's declared compatibility range; otherwise the verified backup must be restored. Monty upgrades either complete or explicitly invalidate incompatible snapshots before switching the pinned worker.

## 25. Performance and retention defaults

| Setting | Default |
|---|---:|
| Operations per day design target | 10,000 |
| Concurrent operation limit | 32 |
| Ordinary per-file snapshot limit | 100 MiB |
| stdout limit per stream | 10 MiB |
| stderr limit per stream | 10 MiB |
| Audit metadata retention | At least 1 year |
| ChangeBlob content retention | 90 days, no automatic GC |
| Approval request lifetime | 24 hours |
| Sensitive approval start window | 10 minutes |
| Monty memory limit | 256 MiB |
| Monty interpreter time budget | 10 seconds |

All limits are policy-configurable unless marked as a hard safety limit by the release.

## 26. Required verification

The release gate MUST include:

- process termination at every operation, blob, ChangeBlob, lease, and publish state boundary;
- forced-restart tests on NTFS, ReFS, ext4, and btrfs virtual machines;
- duplicate client request delivery before and after acknowledgement;
- MCP and Agent disconnect with later discovery and cursor replay;
- stale worker fencing and PID reuse scenarios;
- symlink, junction, reparse point, case, traversal, and cross-volume attacks;
- malicious Git hooks, filters, helpers, external diff, textconv, signing, and submodule commands;
- dirty tracked and Git-visible untracked baseline capture under concurrent external edits;
- SQLite WAL, migration, checkpoint, online backup, and corruption recovery;
- blob temporary/final/reference mismatches and unavailable stores;
- soft and hard quota transitions with concurrent reservations;
- Windows replacement partial-state and sharing-violation recovery;
- EditorConfig conformance, Git attribute precedence, encoding round-trip, mixed EOL, and config changes within a batch;
- Monty OOM, timeout, worker crash, host-call replay, snapshot incompatibility, and suspension-budget bypass;
- cross-adapter parity for permissions, redaction, errors, JSON, cursors, and query results;
- proof that no Agent method can approve, reveal secrets, enable shell/network, mutate policy, run GC, or choose recovery.
- same-user cross-endpoint impersonation, capability audience/revocation/replay, operation-lookup authorization, and control-capacity saturation;
- all-or-nothing multi-file batch-head visibility plus database constraints for terminal-state, event-sequence, foreign-key, and scoped-idempotency invariants;
- zero-free-space, external disk consumption, recovery-reserve depletion/replenishment, quota recomputation, blob collision/swap/corruption, and lost-key states;
- repeated reboot around every publish journal transition including immediately before and after `COMMIT_DECIDED`, with concurrent external edits;
- backup concurrent with writes, migration and GC, followed by independent full restore and reachability/checkpoint/epoch verification;
- GC and migration crashes at every tombstone, unlink, accounting, copy, verify, routing, and source-cleanup boundary;
- UI/CLI stored-XSS, CSRF/DNS rebinding where applicable, ANSI/OSC52, bidi, confusable path, truncated review, and binary approval-confusion fixtures;
- Monty and command escape tests for key-store/control IPC, ambient handles, process-tree breakaway, executable swap, response files, malicious repository build configuration, and encoded output.

## 27. Architecture decisions

| Decision | Chosen approach | Rejected approach | Consequence |
|---|---|---|---|
| Process ownership | Per-user Rust daemon with thin adapters | In-process library or one-shot CLI | Work survives caller exit |
| Editing | Isolated batch and explicit publish | Direct workspace writes | More storage and recovery logic, stronger traceability |
| Delivery guarantee | Durable state plus verification and fencing | Blanket exactly-once claim | Unknown outcomes remain explicit |
| State store | SQLite WAL plus encrypted content store | JSON log as second truth source | Requires cross-store commit protocol |
| Git | Constrained CLI plumbing and controlled materialization | Arbitrary Git commands or normal checkout | Avoids repository-controlled process execution |
| Generated Python | Isolated Monty fallback | Full Python or Monty as authority boundary | Reduced language and dependency surface |
| Shell | Disabled and undiscoverable by default | Default arbitrary command execution | Trusted command profiles cover validation |
| Cleanup | User-directed GC | Automatic content deletion | Hard limits may remain blocked until user action |
| Windows support | Strong writes on Windows 11 24H2+ local NTFS/ReFS | Unqualified Windows write guarantee | Older and network environments default to read-only |

## 28. Authoritative references

- [SQLite WAL](https://www.sqlite.org/wal.html), [synchronous modes](https://sqlite.org/pragma.html#pragma_synchronous), and [online backup](https://www.sqlite.org/backup.html)
- [Linux `openat2`](https://www.man7.org/linux/man-pages/man2/openat2.2.html), [`rename`](https://man7.org/linux/man-pages/man2/rename.2.html), and [`fsync`](https://man7.org/linux/man-pages/man2/fsync.2.html)
- [Windows `CreateFile3`](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfile3), [`FILE_ID_INFO`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_id_info), and [`ReplaceFileW`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew)
- [Microsoft guidance on Transactional NTFS](https://learn.microsoft.com/en-us/windows/win32/fileio/transactional-ntfs-portal)
- [Git worktree](https://git-scm.com/docs/git-worktree), [attributes and filters](https://git-scm.com/docs/gitattributes), and [attribute queries](https://git-scm.com/docs/git-check-attr.html)
- [EditorConfig specification](https://spec.editorconfig.org/)
- [Monty Rust quickstart](https://pydantic.dev/docs/monty/quickstart/rust/), [pool architecture](https://pydantic.dev/docs/monty/limitations/pool-architecture/), and [resource limits](https://pydantic.dev/docs/monty/limitations/resource_limits/)
- [Tokio graceful shutdown](https://tokio.rs/tokio/topics/shutdown)
- [MCP Rust SDK](https://github.com/modelcontextprotocol/rust-sdk)
- [Windows named pipe security](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights) and [Unix domain sockets](https://man7.org/linux/man-pages/man7/unix.7.html)
