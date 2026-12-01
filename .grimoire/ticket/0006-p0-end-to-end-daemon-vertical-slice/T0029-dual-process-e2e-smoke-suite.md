# Dual-Process End-to-End Smoke Test Suite

**Ticket ID:** T0029
**Source:** [Spec 0002](../../spec/0002-p0-end-to-end-daemon-vertical-slice.md) (R5, E2E-1..E2E-4), [ADR 0002](../../adr/0002-daemon-runtime-worker-execution-and-control-boundaries.md)
**Status:** Done

## Goal

Add an automated real multi-process integration test suite proving Porygon works end-to-end across separate OS processes: `porygon-daemon`, `porygon project register`, `porygon mcp serve`, `porygon approval --publish`, real Git workspace disk flush, `porygon query trace`, operator control commands (`backup`, `gc`, `reveal`, `ui`), graceful shutdown/restart reconciliation, and `audit.anchor` tamper fail-closed.

## Affected Surfaces

- `tests/conformance/daemon_e2e_smoke.rs` (new) & `crates/conformance-tests/Cargo.toml` — register and run the dual-process E2E smoke test binary using `CARGO_BIN_EXE_porygon-daemon` / `CARGO_BIN_EXE_porygon` (or workspace bin paths).

## Approach

- Create an isolated test harness per test case with a `TempDir` containing:
  - Isolated `data_dir` (`state.db`, `blobs/`, persisted key file, `audit.anchor`);
  - Unique Agent and Control IPC endpoint paths (`\\.\pipe\porygon_e2e_<uuid>` on Windows, `/tmp/porygon_e2e_<uuid>.sock` on Linux);
  - Small test-sized `quota_bytes` and `recovery_reserve_bytes` passed via CLI/env so tests run fast and do not allocate 2 GiB on disk;
  - A real Git repository initialized with an initial committed file (`hello.txt`).
- Implement the four Spec 0002 E2E scenarios (`E2E-1` through `E2E-4`):
  - **E2E-1:** Spawn `porygon-daemon` → run `porygon project register <repo>` → spawn `porygon mcp serve --project-root <repo>` and drive JSON-RPC over real stdin/stdout (`initialize`, `batch(create)`, `read_file("hello.txt")` via Lazy Git Baseline Fallback, `write_file("hello.txt", ...)`, `git(status)`, `batch(seal)`) → confirm real disk file is untouched before publish → run `porygon approval ... --publish` → verify `<repo>/hello.txt` matches written bytes → run `porygon query trace --format json` and assert full causal chain (`batch`, `operations`, `change_blobs`, `approval`, `publish`, `audit_events`).
  - **E2E-2:** Gracefully terminate `porygon-daemon` → verify clean exit + WAL checkpoint → restart `porygon-daemon` against the same `data_dir` → verify startup reconciliation and `porygon query trace` still return the persisted causal history.
  - **E2E-3:** Corrupt or delete `audit.anchor` on a non-empty `data_dir` → launch `porygon-daemon` → verify non-zero exit code and fail-closed startup (IPC endpoints never accept connections).
  - **E2E-4:** Against a running `porygon-daemon`, verify `porygon backup create`, `porygon backup verify`, `porygon gc`, `porygon reveal` (confirming decrypted output + `SecretRevealEvent` audit record without plaintext), and `porygon ui` (verifying HTTP response contains live daemon state).
- Ensure Drop guards terminate any spawned child processes cleanly on test failure so CI never leaks orphan daemons.

## Dependencies and Coordination

- **Blocked by:** `T0025` (worker loop & Lazy Git VFS), `T0026` (MCP polling & batch tracking), `T0027` (Control RPCs & CLI/UI subcommands), `T0028` (`porygon-daemon` binary & lifecycle).
- **Blocks:** None (terminal verification gate for P0 vertical slice).
- **Coordination risks:** Ensure `crates/conformance-tests` builds `porygon-daemon` and `porygon` binaries before running the E2E suite (or resolves compiled workspace binaries deterministically on Windows `.exe` and Linux).

## Acceptance

- [ ] `E2E-1` passes end-to-end across real spawned `porygon-daemon`, `porygon`, and `porygon mcp serve` processes, verifying disk flush and `porygon query trace` causal chain.
- [ ] `E2E-2` passes graceful shutdown, restart, `audit.anchor` validation, and persisted history query.
- [ ] `E2E-3` proves tampered/missing `audit.anchor` causes `porygon-daemon` to fail closed with a non-zero exit code.
- [ ] `E2E-4` verifies `porygon backup create|verify`, `porygon gc`, `porygon reveal`, and `porygon ui` against the live daemon.
- [ ] All spawned child processes are reliably cleaned up on both pass and failure, and the full workspace `cargo test` passes with zero regressions.

## Out of Scope

- Performance/load benchmarking or multi-agent stress concurrency testing (deferred beyond P0).
