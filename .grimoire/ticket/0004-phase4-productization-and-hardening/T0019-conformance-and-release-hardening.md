# T0019: Cross-Adapter Conformance and Release Hardening

**Folder:** `.grimoire/ticket/0004-phase4-productization-and-hardening/`  
**Unit reference:** U10 (Part 4, `docs/unified-tool-runtime-plan.md`), Spec §26  
**Execution profile:** End-to-end integration, adversarial testing, release gates

## Goal

Validate complete system behavior against the release verification gates: cross-adapter parity (MCP, CLI, SDK), forced-restart fault injection across real Windows (NTFS, ReFS) and Linux (ext4, btrfs) filesystems, and security red-teaming.

## Surfaces

- `tests/conformance/`:
  - `cross_adapter.rs`: Execute equivalent operations via MCP, CLI, and SDK fixture; verify exact parity in output schemas, error codes, and audit records.
  - `policy_enforcement.rs`: Prove that no Agent method can bypass human-only restrictions (approval, secret reveal, GC, recovery).
- `tests/fault-injection/`:
  - `reboot_recovery.rs`: Simulate sudden machine power-off / process termination at every publish journal boundary, blob commit, and WAL checkpoint.
  - `quota_exhaustion.rs`: Inject concurrent writes at 94% quota and verify clean single-batch abort at 95% hard limit without auto-deleting historical ChangeBlobs.
- `tests/platform-matrix/`:
  - `windows_ntfs_refs.rs`: Verify strong writable security grades and handle-based replacement on Windows 11 24H2+ local NTFS and ReFS.
  - `linux_ext4_btrfs.rs`: Test `openat2` resolution, Landlock sandboxing, and Unix domain socket authentication on Linux.
- `xtask/`:
  - `src/main.rs`: Release pipeline task runner (`cargo xtask release-gate`, `cargo xtask generate-sbom`, `cargo xtask audit-licenses`).

## Approach

1. **Cross-Adapter Parity Suite:** Drive tests through a matrix of interfaces (MCP vs CLI vs direct RPC). Verify that responses, error codes, and audit event logs are bit-level consistent across all interfaces.
2. **Real-Filesystem Fault Injection:** Execute test suites against actual mounted NTFS, ReFS, ext4, and btrfs volumes inside test VMs (avoiding mock filesystems which mask OS reparse and locking behaviors).
3. **Red-Team Attack Harness:**
   - Attempt path escape using symlink races, Windows junctions, and Unicode case-folding collisions.
   - Inject malicious Git configurations (`hooks/`, `.gitattributes` filter strings) to attempt process launch.
   - Attempt same-user privilege escalation from an Agent socket to the control socket.
4. **Automated Release Gate:** Build `cargo xtask` commands checking dependency policies (`deny.toml`), SBOM generation, and test matrix execution.

## Dependencies and Coordination

- **Depends on:** All tickets (`T0001` through `T0018`).
- Serves as the ultimate release gate for the v1.0 release.

## Acceptance

1. **Full Verification Matrix Passed:** All 12 acceptance scenarios (AE1 through AE12) in `docs/unified-tool-runtime-plan.md` pass with green status.
2. **Zero Repository Process Launches (AE3):** Comprehensive red-team fuzzing confirms zero execution of unapproved subprocesses via Git hooks, filters, or formatters.
3. **Forced Reboot Recovery (AE4, AE10):** Repeated abrupt process terminations during multi-file publish recover cleanly to either baseline (pre-commit) or published state (post-commit) on all supported filesystems.
4. **License & Dependency Compliance:** `cargo xtask release-gate` completes with zero dependency policy violations and generates a clean SBOM.

## Out of Scope

- Testing on unsupported platforms (e.g. Windows 10, macOS in initial release).
