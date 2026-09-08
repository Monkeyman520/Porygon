# Platform Confinement and Constrained Git Inspector (U4 - Part 1)

**Ticket ID:** T0004  
**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md` §9, §13.1, §16.2; `docs/unified-tool-runtime-plan.md` U4; KTD6, KTD11, KTD20  
**Status:** Todo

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

- [ ] AE8 verified: Path resolution rejects directory traversal (`../`), symlinks pointing outside workspace root, Windows junctions, and unsupported reparse points in Strong mode.
- [ ] Windows capability probe identifies Windows 11 24H2+ local NTFS/ReFS as Strong Writable, and UNC/network/older Windows paths as Read-Only or Compatibility mode.
- [ ] Platform `KeyProvider` securely retrieves, stores, and wraps project encryption keys via platform keyring APIs (DPAPI/Secret Service).
- [ ] OS-authenticated local identity verification port accurately extracts and validates OS user credentials (peer UID on Linux, client token / logon session on Windows) and rejects unauthorized cross-user callers.
- [ ] AE3 (Inspector subset): Adversarial repository test containing malicious `.git/hooks/`, `.gitattributes` filter drivers, external diff configurations, and credential helpers launches zero external processes during Git inspection.
- [ ] Git inspector reliably reads HEAD commit hash, dirty tracked file status, non-ignored untracked files, and `.gitattributes` via structured NUL-delimited output.

## Out of Scope

- Git write operations, worktree creation, or commit generation (deferred to U6).
- Batch VFS integration (deferred to U5).
