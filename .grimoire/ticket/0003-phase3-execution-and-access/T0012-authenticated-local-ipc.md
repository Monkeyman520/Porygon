# T0012: Authenticated Local IPC and Role Separation

**Folder:** `.grimoire/ticket/0003-phase3-execution-and-access/`  
**Unit reference:** U9 (Part 1, `docs/unified-tool-runtime-plan.md`), Spec §4, §20, R14  
**Execution profile:** Systems IPC, security boundaries, authentication

## Goal

Provide length-prefixed, size-bounded JSON-RPC over OS-enforced, role-separated local IPC endpoints (distinct Agent endpoint vs Trusted Control endpoint), authenticating clients by OS credentials and audience-scoped tokens.

## Surfaces

- `crates/daemon/src/ipc/`:
  - `endpoint_linux.rs`: Unix domain sockets in user-owned `0700` runtime dir, mode `0600`, verifying peer UID via `SO_PEERCRED`.
  - `endpoint_windows.rs`: Local Named Pipes rejecting remote clients (`PIPE_REJECT_REMOTE_CLIENTS`), applying restrictive DACL to current user logon session, and inspecting client process token via `GetNamedPipeClientProcessId`.
  - `framing.rs`: Length-prefixed framing with pre-allocation bounds (rejecting oversized payloads before memory allocation or JSON parsing).
  - `auth.rs`: Session capability validation, audience verification (`Agent` audience vs `Control` audience), and token expiration/revocation checking.
- `crates/daemon/tests/`:
  - `ipc_auth.rs` (AE9): Prove an Agent process running as the same desktop user cannot call control endpoint methods or replay control capability tokens.
  - `dos_mitigation.rs`: Verify framing rejects oversized headers and deeply nested JSON structures without crashing the daemon.

## Approach

1. **Role-Separated Endpoints:**
   - **Agent Endpoint:** Accessible by Agent tools and MCP adapters. Exposes tool execution, batch edits, and restricted query APIs.
   - **Trusted Control Endpoint:** Accessible only by trusted CLI and UI. Exposes approvals, project registration, secret reveal, recovery, and GC.
2. **OS Token & Identity Verification:** Verify that connection callers belong to the expected OS user and logon session before processing any RPC message.
3. **Strict Capability Audience Scoping:** Capability tokens must explicitly state their audience. The daemon rejects any control capability presented over an Agent connection, even if the bearer token is valid.
4. **Pre-Allocation Limits:** Reject requests with payload lengths exceeding configured limits (default 16 MiB) prior to reading bytes into memory.

## Dependencies and Coordination

- **Depends on:** `T0001` (Policy and Protocol Schemas).
- **Coordinates with:** `T0014` (Daemon server loops) and `T0015` (CLI client connection).

## Acceptance

1. **Same-User Impersonation Rejection (AE9):** An Agent running as the same OS user calling the control endpoint or presenting an Agent token to privileged methods is rejected immediately.
2. **Pre-Allocation Bounding:** Frames exceeding maximum length are rejected with an immediate framing error before memory allocation.
3. **Disconnect Recovery:** Disconnecting an active IPC connection does not cancel running operations or corrupt the daemon transport loop.
4. **Platform Parity:** Endpoint authorization tests pass on both Linux Unix domain sockets and Windows Named Pipes.

## Out of Scope

- Remote network sockets (TCP/TLS) - local per-user IPC only.
- Multi-user daemon sharing.
