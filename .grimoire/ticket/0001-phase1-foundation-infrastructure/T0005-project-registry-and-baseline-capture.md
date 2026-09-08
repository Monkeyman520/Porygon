# Project Registry and Baseline Capture (U4 - Part 2)

**Ticket ID:** T0005  
**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md` §9, §10.2; `docs/unified-tool-runtime-plan.md` U4; R4, R5, R6, R14, R16, R17  
**Status:** Done

## Goal

Implement trusted project and workspace registration with recorded security grades, and the immutable baseline capture mechanism that snapshots dirty tracked files plus all Git-visible non-ignored untracked files into the encrypted content store.

## Affected Surfaces

- **Project Registry (`crates/project-registry`):**
  - Registration entity and service: maps logical `project_id` to concrete `workspace_id`, canonical root, volume identity, Git identity, and evaluated `SecurityGrade` (StrongWritable vs ReadOnlyCompat).
  - Storage of registered projects and workspaces in SQLite state store.
- **Baseline Capture Engine (`crates/project-registry/baseline`):**
  - Enumeration bounded by configurable thresholds: file count, directory depth, logical size, physical allocation, scan timeout.
  - Identification of: current HEAD commit hash (`base_commit_hash`), Git index state, dirty tracked files, and non-ignored untracked files via Git inspector.
  - Safe handle-relative content reading and pre-read/post-read identity verification (detecting concurrent external edits).
  - Storage of captured file bytes as encrypted blobs in Content Store and generation of the initial batch baseline record.
  - Enforcement of protected-path policy during untracked discovery.

## Approach

1. Implement `ProjectRegistryService` coordinating with `crates/platform-fs` for volume probes and `crates/state-store` for durable registration.
2. Build baseline capture workflow:
   - Acquire Git inspector instance to inspect HEAD commit hash, index changes, and Git-visible untracked files.
   - For every dirty or untracked candidate file: check protected-path policy (flagging sensitive files requiring approval), reserve content store quota, open file handle-relatively without following symlinks.
   - Verify file identity and metadata before and after reading; fail entire batch creation if a concurrent modification, race condition, or quota exhaustion is detected.
   - Write file contents to Content Store, collecting blob digests, file modes, symlink targets, and byte lengths.
   - Persist baseline snapshot in SQLite linking to the newly created batch.

## Dependencies and Coordination

- **Blocked by:**
  - T0001 (Domain models and ports).
  - T0002 (Persistence of projects, workspaces, and baseline metadata).
  - T0003 (Storing captured baseline files as encrypted blobs under transactional quota reservation).
  - T0004 (Platform path handle verification and Git inspector plumbing).
- **Blocks:** Downstream Phase 2 units (U5 Batch VFS depends on an immutable, reconstructible baseline snapshot).
- **Coordination risks:** Ensures Phase 1 completes a full verifiable path from empty repository to registered project with a durable baseline snapshot.

## Acceptance

- [x] Project registration evaluates workspace path, records canonical root, authentic volume identity, and Git commit identity via atomic SQLite transaction, assigning authentic `SecurityGrade` strictly matching capability probe (`test_project_registration_and_security_grade`).
- [x] AE2 (Snapshotting): Dirty tracked and Git-visible untracked files are snapshotted into the content store and durably persisted in SQLite `baseline_entries` table for post-crash reconstruction (`test_ae2_baseline_capture_dirty_and_untracked_files_reconstructible`).
- [x] Concurrency detection test: Handle-level pre/post metadata verification detects active external modification race during read via synchronous intercept hook and fails closed with `ConcurrentModification` (`test_concurrency_race_detection_during_baseline_capture`).
- [x] Quota and bounds enforcement: Candidate file count, single-file size, and total size limits enforced (`test_baseline_bounds_enforcement`).
- [x] Untracked files matching protected-path policy (e.g. `.env`, secret keys) are recognized and transition the batch into `WAITING_APPROVAL` state (`test_baseline_protected_path_requires_approval_enters_waiting_approval`).

## Out of Scope

- Batch VFS overlay and editing operations (deferred to U5).
- Publish synchronization back to workspace (deferred to U7).
