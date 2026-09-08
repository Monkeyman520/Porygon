# T0009: Trusted Validation Command Profiles

**Folder:** `.grimoire/ticket/0002-phase2-editing-core/`  
**Unit reference:** U7 (Part 1, `docs/unified-tool-runtime-plan.md`), Spec §15  
**Execution profile:** Process isolation, security sandboxing

## Goal

Implement trusted command profile registration, execution, and validation evidence generation (for formatters, linters, and tests) under bounded OS-level sandboxes without enabling arbitrary shell execution.

## Surfaces

- `crates/command-runner/src/`:
  - `profile.rs`: Trusted command profile data model binding executable path, sha256 digest, toolchain version, typed arguments template, allowed environment variables, mounts, and network policy.
  - `sandbox/`:
    - `windows.rs`: Windows Job Objects (kill-on-close, resource limits) + LPAC/AppContainer boundaries.
    - `linux.rs`: Landlock, `no_new_privs`, namespaces, and cgroup v2 resource limits.
    - `fallback.rs`: Explicit lower-grade fallback when strong sandboxing is unavailable (marked clearly in audit logs).
  - `evidence.rs`: Capture execution evidence (exit code, bounded stdout/stderr streams, output digests, duration, sandbox grade) into durable `ValidationEvidence` records.
- `crates/command-runner/tests/`:
  - `profile_identity.rs`: Verification of executable hash, argument templates, and environment scrubbing.
  - `sandbox_isolation.rs`: Escape tests against breakaway processes, loader env injection, and unauthorized file writes.

## Approach

1. **Strict Typed Profiles:** Only human operators via the trusted control plane can register command profiles. Profiles bind immutable executable digests and concrete argument schemas (e.g. `cargo clippy --fix`, `prettier --check`).
2. **Untrusted Code Model:** Any command that reads repository source or configuration is classified as untrusted code execution and must be sandboxed.
3. **OS-Enforced Sandboxing:**
   - Linux: Require `no_new_privs`, Landlock for filesystem isolation, and cgroups for CPU/memory caps.
   - Windows: Use Windows Job Objects with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and AppContainer isolation.
4. **Validation Evidence Binding:** Output from validation profiles is cryptographically hashed and bound to the batch prior to moving from `Validating` to `WaitingApproval`.

## Dependencies and Coordination

- **Depends on:** Phase 1 (`T0001` Policy model, `T0002` State store, `T0004` Platform FS).
- **Coordinates with:** `T0010` (Batch cannot enter `WaitingApproval` without required validation evidence).

## Acceptance

1. **Executable Hash Verification:** If the target binary on disk is swapped or modified after profile registration, execution is rejected immediately.
2. **Process Tree Confinement:** Subprocesses spawned by the command cannot break away from the job object or control group; terminating the root process terminates the entire tree.
3. **Environment Scrubbing:** Ambient sensitive environment variables (e.g. `AWS_SECRET_ACCESS_KEY`, `SSH_AUTH_SOCK`, `LD_PRELOAD`) are scrubbed unless explicitly declared in the trusted profile.
4. **Evidence Generation:** Execution produces a tamper-evident `ValidationEvidence` record containing stdout/stderr digests, exit code, and effective sandbox grade.

## Out of Scope

- Arbitrary user shell execution (disabled by default across the runtime).
- Network-enabled command profiles (deferred from initial release).
