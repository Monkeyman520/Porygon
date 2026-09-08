# T0008: Safe Git Writer and Isolated Worktrees

**Folder:** `.grimoire/ticket/0002-phase2-editing-core/`  
**Unit reference:** U6 (`docs/unified-tool-runtime-plan.md`), Spec §13  
**Execution profile:** Systems integration, security isolation

## Goal

Provide structured Git write operations (detached locked worktrees, safe object materialization, isolated temporary-index commits, and worktree ownership journaling) without exposing the daemon to repository-controlled hooks, filters, or external processes.

## Surfaces

- `crates/git-engine/src/`:
  - `worktree.rs`: Create and manage detached, locked Git worktrees using `git worktree add --no-checkout --detach --lock`.
  - `materialize.rs`: Safe object materialization directly from Git object store into the worktree without running clean/smudge filters.
  - `temporary_index.rs`: Isolated index manipulation using `GIT_INDEX_FILE` environment override to prepare commits without touching the user's real `.git/index`.
  - `commit.rs`: Structured commit creation binding author, committer, tree hash, parent commit, and commit message.
  - `journal.rs`: Durable ownership journal tracking worktree creation, locks, object writes, and ref updates.
- `crates/git-engine/tests/`:
  - `no_process_execution.rs` (AE3): Adversarial test ensuring no hooks, filters, credential helpers, pagers, diff drivers, or signing binaries execute during worktree or commit operations.
  - `worktree_and_commit.rs`: End-to-end worktree isolation and commit creation without mutating the real workspace index.

## Approach

1. **Execution Guard Barrier:** Reuse the process execution guard from `T0004` (scrubbed env, empty configs, disabled hooks/filters) for all Git plumbing writes.
2. **Detached Locked Worktrees:** Create worktrees strictly with `--no-checkout`. The daemon populates the worktree itself from safe object reads and Batch VFS state.
3. **Temporary Index Commits:** Point `GIT_INDEX_FILE` to a private temporary file in the runtime scratch space. Use `git read-tree`, `git add`, `git write-tree`, and `git commit-tree` to generate commits without touching the real index or working directory.
4. **Durable Ownership Journal:** Record every worktree path and locked ref in SQLite so that daemon restart or recovery cleans up only runtime-owned worktrees, never relying on `git worktree prune`.

## Dependencies and Coordination

- **Depends on:** `T0004` (Constrained Git Inspector) and `T0006` (Batch VFS).
- **Coordinates with:** `T0010` (Publishing Git commits vs working tree files).

## Acceptance

1. **Zero Process Execution (AE3):** Malicious repository configurations (`.git/hooks/pre-commit`, `.gitattributes` filter/diff commands, config credential helpers) are completely ignored and do not execute.
2. **Worktree Isolation:** Creating a batch worktree does not alter `HEAD`, index, or working directory files of the primary repository.
3. **Clean Recovery:** If the daemon terminates while a worktree is locked, startup recovery reads the ownership journal and unlocks/removes only runtime-managed worktrees without disturbing external worktrees.
4. **Temporary Index Integrity:** Commits created in the batch are valid Git commit objects pointing to valid trees, yet the real repository's index remains unchanged.

## Out of Scope

- Remote Git operations (`push`, `fetch`, `clone`) and credentials (prohibited in V1).
- Direct arbitrary Git command execution via CLI strings.
