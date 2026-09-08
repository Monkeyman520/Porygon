# T0010: Approval, Canonical Review Artifacts, and Publish Recovery

**Folder:** `.grimoire/ticket/0002-phase2-editing-core/`  
**Unit reference:** U7 (Part 2, `docs/unified-tool-runtime-plan.md`), Spec §17, §18  
**Execution profile:** Transactional systems, fault injection, human consent

## Goal

Implement the complete publishing pipeline: canonical escaped review artifact generation, human approval binding, pre-publish validation, transactional per-file publish journaling, platform-specific replacement, the exact `COMMIT_DECIDED` durability barrier, and post-crash recovery states.

## Surfaces

- `crates/publisher/src/`:
  - `review.rs`: Generate canonical complete review artifacts (escaped paths, unified diffs, binary hashes, format choices, explicit omission flags).
  - `approval.rs`: Durable human approval records bound to authenticated user, exact manifest digest, and expiration.
  - `journal.rs`: SQLite-backed per-file publish journal binding preimages, postimages, temporary files, backup paths, and step progress.
  - `platform/`:
    - `windows.rs`: Atomic replacement using `ReplaceFileW` with backup file preservation and handle verification.
    - `linux.rs`: Atomic replacement using same-directory temporary file, `fsync`, `renameat2`, and parent directory `fsync`.
  - `engine.rs`: Publish state machine: `Validating` -> `WaitingApproval` -> `Publishing` -> `Published` (or `RecoveryRequired`/`Conflicted`).
  - `recovery.rs`: Recovery engine reconciling journal state upon daemon restart or crash during publish.
- `crates/publisher/tests/`:
  - `publish_recovery.rs` (AE4): Fault-injection testing killing process at every journal boundary (pre-commit rollback, post-commit roll-forward).
  - `approval_invalidation.rs`: Verify that any change to files, paths, or text policies invalidates existing approval.

## Approach

1. **Canonical Review Artifacts:** Construct a review artifact that escapes ANSI/OSC, bidi, and confusable paths. Disallow ordinary approval if content is truncated or unrendered without explicit exceptional acknowledgement.
2. **Pre-Publish Re-verification:** Before touching the live workspace, re-verify all target paths by handle, check for concurrent external modifications against baseline, verify all recovery blobs exist, and reserve emergency space.
3. **Per-File Publish Journal:** Record ordered operations (replace, create, delete, rename). Write temporary replacement files first.
4. **Commit Point Barrier (`COMMIT_DECIDED`):**
   - **Before `COMMIT_DECIDED`:** A crash or cancellation rolls back all touched files to their backup preimages.
   - **After `COMMIT_DECIDED`:** All approved postimages are present; cancellation is rejected and recovery rolls forward metadata and cleanup.
   - **Ambiguous State:** On Windows replacement error or unexpected external file alteration, enter `APPLY_RESULT_UNCERTAIN` and escalate to `RECOVERY_REQUIRED`.

## Dependencies and Coordination

- **Depends on:** `T0002` (State Store), `T0003` (Content Store), `T0004` (Platform FS), `T0006` (Batch VFS), `T0007` (Text Policy), `T0008` (Git Writer), `T0009` (Validation Evidence).
- **Coordinates with:** Phase 3 daemon and IPC endpoints for presenting approvals to the user.

## Acceptance

1. **Pre-Publish Conflict Detection:** If an external process edits a target file after batch creation, publish aborts cleanly before mutation, entering `Conflicted`.
2. **Approval Expiration & Invalidation:** Any modification to batch files, policies, or workspace configuration immediately invalidates prior approvals.
3. **Pre-Commit Rollback (AE4):** Killing the process before `COMMIT_DECIDED` executes complete rollback on restart, restoring the workspace to its exact baseline state.
4. **Post-Commit Roll-Forward:** Killing the process after `COMMIT_DECIDED` completes the remaining cleanups and transitions the batch to `Published`.
5. **Ambiguity Escalation:** If a replacement fails halfway leaving indeterminate file state, the project enters `RECOVERY_REQUIRED` and blocks further publications until resolved.

## Out of Scope

- Client-side UI rendering of review artifacts (delegated to Phase 4).
- Remote notification webhooks for approvals.
