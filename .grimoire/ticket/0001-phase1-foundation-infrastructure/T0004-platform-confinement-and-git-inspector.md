# Platform Confinement and Constrained Git Inspector (U4 - Part 1)

**Ticket ID:** T0004  
**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md` §9, §13.1, §16.2; `docs/unified-tool-runtime-plan.md` U4; KTD6, KTD11, KTD20  
**Status:** Completed

## Goal

Implement platform-specific handle-relative path confinement (Linux `openat2` and Windows 11 24H2+ file ID/reparse point validation), OS credential-backed `KeyProvider` implementations, OS-authenticated local identity extraction and validation (Windows named-pipe token/logon-session & Linux Unix-socket peer UID verification ports), and the read-only constrained Git inspector that executes Git plumbing commands with all extension and hook vectors scrubbed.
## Affected Surfaces

- **Platform Filesystem (`crates/platform-fs`):**
  - Platform capability probing (detecting local NTFS/ReFS on Windows 11 24H2+, local filesystem features on Linux).
  - Handle-relative directory opening and traversal without following untrusted symlinks.
  - Windows: Volume and `FILE_ID_INFO` verification, reparse point rejection (junctions, unhandled tags), parent handle verification for renames/deletes.
  - Linux: `openat2` resolution with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS` where supported, descriptor-relative fallbacks.
  - Platform Keyring: Implementation of `KeyProvider` using Windows DPAPI / Credential Manager and Linux Secret Service / kernel keyring.
  - OS-Authenticated Identity Provider: Platform identity verification port (`OsIdentityProvider`) extracting peer process tokens, logon sessions (Windows), and peer credentials / UID (Linux) to establish authentic caller identity.
- **Git Inspector (`crates/git-engine/inspect`):**
  - Command wrapper invoking system `git` with stripped environment variables (`GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null`, sanitized `PATH`).
  - Strict command options disabling execution extension points: `--no-pager`, `-c core.fsmonitor=false`, `-c core.hooksPath=/dev/null`, `-c diff.external=`, `-c filter.*.clean=`, `-c filter.*.smudge=`, `-c filter.*.process=`.
  - Machine-readable NUL-delimited inspectors: `rev-parse`, `status -z`, `ls-files -z`, `cat-file`, `check-attr -z`.

## Approach

1. Create capability probe module in `crates/platform-fs` evaluating whether the target workspace volume satisfies Strong Writable criteria (Windows 11 24H2+ local NTFS/ReFS or Linux local fs) vs defaulting to Read-Only / Compatibility mode.
2. Implement secure path resolution returning an open file handle verified against the workspace root handle to completely eliminate symlink traversal and TOCTOU races.
3. Implement `PlatformKeyProvider` backed by OS secret stores to supply master encryption keys to the Content Store.
4. Build `GitInspector` in `crates/git-engine/inspect`:
   - Enforce executable validation (verify Git binary exists and meets minimum version requirements).
   - Construct arguments defensively with explicit working directories; refuse any user-supplied command strings.
   - Parse NUL-delimited Git plumbing output into typed Rust domain structures.
5. Create adversarial test suites attempting to trigger hooks, filters, external diffs, and path escapes.

## Dependencies and Coordination

- **Blocked by:** T0001 (Domain models and `KeyProvider` port), T0002 (Auditing of capability probes and Git errors).
- **Blocks:** T0005 (Project registration and baseline capture require path verification and Git inspection).
- **Coordination risks:** Can be developed in parallel with T0003. Platform-specific code must compile cleanly on both Windows and Linux CI environments.

## Acceptance

- [x] AE8 (Path confinement component walk & Linux descriptor-relative): Component-walk rejects traversal, absolute paths, external symlinks; Linux openat2 enforces `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_XDEV` with dev/inode consistency.
- [x] AE8 (Windows parent-handle relative traversal): Implemented via NtCreateFile with RootDirectory component-by-component traversal, intermediate/target reparse rejection, and volume/file ID verification wired; verified in platform-matrix race suite (`tests/platform-matrix/windows_confinement_race.rs`) under concurrent directory mutations.
- [x] Capability probe: Dynamic workspace probe verifies authentic filesystem features, executes live handle opening probes, and safely fails-closed to `ReadOnlyCompat` on non-conforming configurations (`probe_workspace_security_grade`).
- [x] Platform KeyProvider: Windows DPAPI is implemented and tested (`CryptProtectData`/`CryptUnprotectData`); native Linux D-Bus Secret Service integration is implemented via `secret-service`/`zbus` protocol (`SecretServiceBackend`) and verified against a live `gnome-keyring-daemon` in Linux WSL (`tests/platform-matrix/secret_service_live.rs`) with multi-provider seed isolation and clean fail-closed isolation when Secret Service is unreachable.
- [x] OS-authenticated local identity verification port: Accurately extracts and validates real peer UID on Linux and canonical SID hash on Windows (`test_local_os_identity_provider_audience_separation`).
- [x] AE3 (Inspector subset): Adversarial repository test containing malicious `.git/hooks/`, `.gitattributes` filter drivers, external diff configurations, and credential helpers launches zero external processes during Git inspection (`test_git_inspector_scrubs_hooks_and_filters`).
- [x] Git inspector reliably reads HEAD commit hash, dirty tracked file status, non-ignored untracked files, and status-z via structured NUL-delimited output (`parse_status_z`, `read_head_commit`, `read_status_z`).
## Out of Scope

- Git write operations, worktree creation, or commit generation (deferred to U6).
- Batch VFS integration (deferred to U5).
