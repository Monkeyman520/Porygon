# Hierarchical Configuration and Safe MCP Workflow

**Status:** Completed
**Date:** 2026-09-10

## Context

Porygon previously lacked structured global and project-level configuration, relying solely on ad-hoc environment variables (`DAEMON_AGENT_ENDPOINT`, `PROJECT_ID`, `WORKSPACE_ID`) that made MCP setup error-prone and caused `mcp-adapter` to silently invent random UUIDs when unconfigured. Furthermore, MCP client hosts (e.g. Claude Desktop, Cursor) execute servers in variable working directories, requiring deterministic project resolution while preserving role separation between human control and agent tool invocation.

## Decision

We introduce a unified hierarchical configuration engine (CLI flags > environment variables > project config > global config > defaults) with typed allowlist validation for untrusted project configs, explicit `--project-root` CLI arguments with upward CWD discovery as fallback, human-only CLI registration producing `.porygon/config.toml`, and fail-fast validation in `mcp-adapter` paired with client-supplied `client_request_id` preservation for idempotent retries.

## Accepted Constraints

1. **Trusted Control-Only Registration:** Project registration (`register_project`) remains strictly human-only on the Trusted Control endpoint via `porygon project register`. The MCP adapter operates on the Agent IPC endpoint and must never advertise, attempt, or perform project auto-registration.
2. **Untrusted Project Config Hardening:** Project configuration files (`.porygon/config.toml`, `porygon.toml`) reside inside repositories and are treated as untrusted input. They are constrained by a strict typed allowlist; any attempt to override daemon endpoints, security grades, confinement roots, credentials, or sandbox quotas is rejected.
3. **Explicit Project Root with Fallback:** Generated MCP client configurations must pass an explicit `--project-root <path>` argument to guarantee deterministic project selection regardless of the host's launch directory, while retaining upward directory discovery as a fallback.
4. **Idempotent Request-ID Propagation:** The MCP adapter must inspect incoming `tools/call` parameters for a client-supplied `client_request_id` (or `_meta.client_request_id`) and propagate it unchanged to the daemon dispatcher to uphold idempotent deduplication across retries.

## Consequences

- **What this enables:** Seamless MCP client configuration without manual UUID entry, zero-env execution, project-over-global precedence, deterministic multi-host MCP launches, and verified deduplication across retry attempts.
- **What this constrains:** Project-level configuration cannot weaken system security policies or redirect daemon endpoints. MCP adapters remain restricted to the Agent IPC role.
- **What we must do because of this:** Create a shared configuration crate (`crates/config`), add a unified `porygon` binary with project registration and MCP client configuration generation commands to `crates/cli`, update `mcp-adapter` to accept explicit project root arguments and preserve request IDs, and add end-to-end conformance tests for configuration precedence and retry deduplication.
