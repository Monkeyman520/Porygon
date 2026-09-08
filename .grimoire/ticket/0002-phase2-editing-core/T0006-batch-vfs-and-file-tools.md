# T0006: Batch VFS, File Tools, and ChangeBlob Engine

**Folder:** `.grimoire/ticket/0002-phase2-editing-core/`  
**Unit reference:** U5 (`docs/unified-tool-runtime-plan.md`), Spec §10, §11  
**Execution profile:** Core Rust component, high test density

## Goal

Implement the batch virtual filesystem (Batch VFS), optimistic file operations (`read_file`, `write_file`), immutable ChangeBlobs, atomic multi-file batch-head commit, and shadow workspace reconstruction without mutating the live project checkout.

## Surfaces

- `crates/workspace-engine/src/`:
  - `vfs.rs`: Virtual filesystem overlaying baseline blobs with committed batch ChangeBlobs.
  - `shadow.rs`: Disposable on-disk shadow checkout cache, completely rebuildable from SQLite + content store.
  - `file_tools.rs`: `read_file` (with version tokens, pagination, line ranges) and discriminated `write_file` (create, replace, patch, delete, rename, change mode, change symlink).
  - `batch_head.rs`: Atomic SQLite batch revision advancement ensuring all-or-nothing visibility for multi-file writes.
  - `conflict.rs`: `derive` action to fork an unresolvable or conflicted batch into a new parented batch.
- `crates/workspace-engine/tests/`:
  - `read_write_rebuild.rs`: Prove batch can be completely reconstructed after deleting shadow workspace.
  - `batch_lifecycle.rs`: Test batch state machine (`Open` -> `Preparing` -> `Sealed` -> `Conflicted`).

## Approach

1. **Batch VFS View:** Combine baseline file records (from T0005) with the sequential list of committed ChangeBlobs. `read_file` queries this view and returns an optimistic concurrency token (`content_hash`).
2. **Discriminated `write_file`:** Support create, replace, patch, delete, rename (binding both source and target preimages, including case-only renames), mode change, and symlink change. Require `expected_before_hash` for optimistic concurrency.
3. **ChangeBlob Commit Protocol:** Prepare all required after-blobs in the content store (T0003), then execute a single SQLite transaction advancing the batch head revision and persisting the ChangeBlob records (KTD4).
4. **Shadow Materialization:** Materialize files into a disposable working directory on demand. Deleting this directory must not lose any uncommitted or committed batch state.

## Dependencies and Coordination

- **Depends on:** Phase 1 (`T0001` Domain/Protocol, `T0002` State Store, `T0003` Content Store, `T0005` Baseline Capture).
- **Coordinates with:** `T0007` for line-ending and charset transformation decisions during writes.

## Acceptance

1. **Reconstructibility (AE2):** Deleting the shadow directory and reloading the batch yields byte-for-byte identical content and metadata from durable SQLite records + content store blobs.
2. **Optimistic Concurrency:** Writing with a stale or mismatched `expected_before_hash` fails immediately with an optimistic concurrency error and does not advance the batch head.
3. **Atomic Multi-file Patch (AE10):** A multi-file patch that crashes after writing some content blobs leaves the batch head at the previous revision; on restart, no partial mutation is visible.
4. **Rename Integrity:** Renaming files (including Windows case-only renames `foo.txt` -> `Foo.txt`) accurately tracks preimages and updates paths in the batch VFS without phantom collisions.

## Out of Scope

- Publishing changes to the real live workspace (deferred to T0010).
- Text policy resolution heuristics (delegated to T0007).
- Git worktree plumbing (delegated to T0008).
