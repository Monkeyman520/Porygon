# Unified Durable Tool Runtime (Phase 2: Editing Core)

**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md`, `docs/unified-tool-runtime-plan.md` (Units U5–U7)  
**Ticket folder:** `.grimoire/ticket/0002-phase2-editing-core/`

## Overview

Deliver the Editing Core (Phase 2 / Units U5–U7) for the Unified Durable Tool Runtime in Rust. This phase builds upon the foundation infrastructure (Phase 1 / U1–U4) to deliver reconstructible batch virtual filesystems, fine-grained file operations (`read_file`, structured `write_file`), immutable ChangeBlobs, deterministic text format resolution (EditorConfig + Git attributes), safe Git worktree materialization and temporary-index commit writing, trusted validation command profiles, human approval workflows, and recoverable multi-file atomic publishing journals.

## Delivery Surfaces

- **Workspace Engine & Batch VFS (`crates/workspace-engine`):** Disposable shadow workspaces, reconstructible batch views from baseline + ChangeBlobs, optimistic concurrency (`expected_before_hash`), multi-file atomic batch-head transitions, and derived conflict continuation.
- **Text Policy & Conformance (`crates/text-policy`):** Deterministic EOL (EditorConfig `end_of_line` -> Git `eol` -> fallback), charset conversion, final newline enforcement, mixed EOL preservation, and seal-time attribute invalidation.
- **Safe Git Writer (`crates/git-engine/write`):** No-checkout detached locked worktrees, safe object materialization, isolated temporary index commit construction, worktree ownership journaling, and extension-point execution barriers.
- **Validation Command Runner (`crates/command-runner`):** Trusted validation command profiles for linters/formatters/tests, sandbox grade evaluation, executable/argv digest binding, and process-tree lifecycle control.
- **Publisher & Approval (`crates/publisher`):** Canonical review artifact generation, durable human approval records, per-file transactional publish journal, platform-specific replacement primitives (`ReplaceFileW` on Windows, atomic rename on Linux), exact `COMMIT_DECIDED` barrier, and recovery state machines (`APPLY_RESULT_UNCERTAIN`, `RECOVERY_REQUIRED`).

## Dependency Graph

```mermaid
flowchart TD
  Phase1[Phase 1: Foundation Infrastructure U1-U4] --> T0006[T0006 Batch VFS, File Tools & ChangeBlobs]
  Phase1 --> T0007[T0007 Text Policy Engine]
  T0006 --> T0008[T0008 Safe Git Writer & Worktree Engine]
  T0007 --> T0008
  T0006 --> T0009[T0009 Trusted Validation Profiles]
  T0006 --> T0010[T0010 Approval, Review & Publish Recovery]
  T0007 --> T0010
  T0008 --> T0010
  T0009 --> T0010
```

| Ticket | Blocks | Concrete reason |
| --- | --- | --- |
| T0006 | T0008, T0009, T0010 | Batch views, file tools, and ChangeBlobs form the core editing abstraction used by Git worktrees and publish manifests. |
| T0007 | T0008, T0010 | Text policy resolution dictates byte transformations during write and is required to validate the publish manifest. |
| T0008 | T0010 | Git commit creation and worktree synchronization feed into the publish pipeline. |
| T0009 | T0010 | Validation profiles produce test/format evidence required before a batch can transition out of `VALIDATING`. |

## Parallel Candidates

- **T0006** (Batch VFS & File Tools) and **T0007** (Text Policy Engine) can be developed largely in parallel once Phase 1 (T0001–T0005) is ready.
- **T0008** (Safe Git Writer) and **T0009** (Validation Profiles) can run concurrently once T0006 is stabilized.

## Recommended Order

1. **T0006** (U5-Part 1: Batch VFS, file tools, ChangeBlobs, and lifecycle)
2. **T0007** (U5-Part 2: Text policy resolution and EditorConfig/Git attributes)
3. **T0008** (U6: Safe Git writer, locked worktrees, and temporary-index commits)
4. **T0009** (U7-Part 1: Trusted validation command profiles and execution evidence)
5. **T0010** (U7-Part 2: Approval, canonical review artifacts, and publish recovery journal)

## Ticket Index

| Ticket | File | Outcome |
| --- | --- | --- |
| T0006 | [T0006-batch-vfs-and-file-tools.md](./T0006-batch-vfs-and-file-tools.md) | Reconstructible batch views, optimistic `read_file`/`write_file`, ChangeBlobs, and atomic multi-file batch-head commit. |
| T0007 | [T0007-text-policy-engine.md](./T0007-text-policy-engine.md) | Deterministic EditorConfig and Git attribute text policy resolution with seal-time recomputation. |
| T0008 | [T0008-safe-git-writer-and-worktrees.md](./T0008-safe-git-writer-and-worktrees.md) | Hook-proof detached locked Git worktrees, controlled object materialization, and temporary-index commits. |
| T0009 | [T0009-trusted-validation-command-profiles.md](./T0009-trusted-validation-command-profiles.md) | User-registered validation command profiles, sandbox grade enforcement, and verification evidence generation. |
| T0010 | [T0010-approval-and-publish-recovery.md](./T0010-approval-and-publish-recovery.md) | Canonical review artifacts, durable human approval, per-file publish journal, and post-crash roll-forward/recovery. |
