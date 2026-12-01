# Domain Concepts & Terminology

Shared vocabulary and concept definitions for the **Unified Durable Tool Runtime**.

## Core Entities

- **Project:** A stable logical source project identified by `project_id` (UUIDv7).
- **Workspace:** A concrete checkout or worktree directory identified by `workspace_id`, canonical root path, volume identity, and assigned `SecurityGrade`.
- **Batch:** An immutable-baseline editing transaction that owns a shadow view, staging VFS, and a publish manifest.
- **Operation:** A durable user- or Agent-requested unit of work identified by `operation_id`.
- **Attempt:** A single execution claim for an operation under a fenced `claim_generation`.
- **Blob:** An immutable, project-keyed encrypted content object addressed by its ciphertext/plaintext digest.
- **ChangeBlob:** An immutable file-change record referencing before, after, and patch blobs along with format resolution decisions.
- **Approval:** A cryptographic or durable human consent record bound to exact project, paths, tool capability set, manifest digest, and expiration.
- **PolicyDecision:** A recorded evaluation of effective policy sources (hard deny, user policy, project policy, default policy).
- **SecurityGrade:** The evaluated isolation level of a workspace (`StrongWritable` vs `ReadOnlyCompat`).
- **Configuration Resolution:** A deterministic layered merge ($\text{CLI} > \text{Env} > \text{Project} > \text{Global} > \text{Defaults}$) yielding an authoritative runtime configuration profile.
- **Untrusted Project Configuration:** Repository-resident configuration (`.porygon/config.toml` or `porygon.toml`) constrained by strict typed allowlisting; strictly prohibited from weakening confinement, policy, security grades, or quotas.
- **Deterministic Request Token:** A client-supplied or derived idempotent request token (`client_request_id`) preserved across MCP stdio retries to prevent duplicate daemon execution.

## Storage & Execution Boundaries

- **State Store:** Dedicated SQLite WAL database holding metadata, entity states, audit logs, and versioned query projections.
- **Content Store:** Physical storage managing encrypted blobs, ChangeBlobs, recovery reserves, and transactional quota reservations.
- **Git Inspector:** A constrained, read-only Git plumbing execution wrapper with all hook, filter, and external diff vectors scrubbed.
- **Batch VFS:** An isolated virtual filesystem presenting the committed baseline plus active batch changes away from the real workspace.
- **Daemon Runtime:** The local host runtime (`porygon-daemon` binary and `porygon daemon run` subcommand sharing one library entrypoint) that enforces startup reconciliation and audit-anchor verification, serves role-separated Agent and Trusted Control IPC endpoints, and runs the fenced background worker execution loop.
- **Lazy Git Baseline Fallback:** On-demand, read-only retrieval of clean tracked files from a Batch's immutable `base_commit_hash` via the Git Inspector whenever a path is absent from dirty `baseline_entries` and `change_blobs`.
- **Async Admission & Polling Contract:** Execution boundary in which Agent IPC durably persists an operation as `Queued` before returning `operation_id`, and adapters such as `mcp-adapter` poll `get_operation_status` to terminal state without coupling operation lifetime to client connection lifetime.
- **Separated Approval & Publish Boundary:** Two-stage Trusted Control workflow separating durable human consent (`approve_batch`, bound to a sealed manifest and canonical review artifact) from recoverable workspace application (`publish_batch` via `PublishEngine`).

## Delivery Phases & Milestones

- **Phase 1 (Foundation Infrastructure - U1..U4):** `T0001`–`T0005`. Domain state machines, SQLite WAL writer, scheduler fencing, encrypted blob store, handle-relative platform confinement, and Git inspector.
- **Phase 2 (Editing Core - U5..U7):** `T0006`–`T0010`. Reconstructible Batch VFS, text policy resolver, safe Git worktree writer, validation command profiles, and recoverable publishing journals (`COMMIT_DECIDED`).
- **Phase 3 (Execution & Access - U8..U9):** `T0011`–`T0015`. Sandboxed Monty pool with memoized host-call replay, role-separated authenticated local IPC, causal query projections, and trusted control CLI.
- **Phase 4 (Productization & Hardening - U10):** `T0016`–`T0019`. Disposable stdio MCP adapter, local control UI, per-user service lifecycle & backup/restore, and cross-adapter release hardening gates.
