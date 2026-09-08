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

## Storage & Execution Boundaries

- **State Store:** Dedicated SQLite WAL database holding metadata, entity states, audit logs, and versioned query projections.
- **Content Store:** Physical storage managing encrypted blobs, ChangeBlobs, recovery reserves, and transactional quota reservations.
- **Git Inspector:** A constrained, read-only Git plumbing execution wrapper with all hook, filter, and external diff vectors scrubbed.
- **Batch VFS:** An isolated virtual filesystem presenting the committed baseline plus active batch changes away from the real workspace.
