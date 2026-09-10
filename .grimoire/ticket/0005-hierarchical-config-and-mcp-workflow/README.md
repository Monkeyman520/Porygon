# Unit: Hierarchical Configuration and Safe MCP Workflow

**Spec:** `.grimoire/spec/0001-hierarchical-configuration-and-mcp-workflow.md`
**ADR:** `.grimoire/adr/0001-hierarchical-configuration-and-mcp-workflow.md`

## Summary

Deliver a unified hierarchical configuration engine (`CLI > Env > Project > Global > Defaults`) with untrusted project config allowlisting, a unified `porygon` CLI executable providing trusted project registration and MCP client configuration generation, deterministic MCP adapter project resolution, two-tier registration validation with fail-fast diagnostics, and true stdio request ID preservation for verified deduplication.

## Tickets

| Ticket | File | Summary |
| --- | --- | --- |
| **T0020** | [T0020-hierarchical-configuration-engine.md](./T0020-hierarchical-configuration-engine.md) | Shared configuration engine (`crates/config`), TOML serialization, precedence merger, and untrusted project allowlist validation. |
| **T0021** | [T0021-cli-registration-and-mcp-config-generator.md](./T0021-cli-registration-and-mcp-config-generator.md) | Unified `porygon` binary (`crates/cli/src/main.rs`), Trusted Control registration command, and MCP client config generator (`Claude Desktop`, `Cursor`, `Zed`). |
| **T0022** | [T0022-mcp-adapter-resolution-and-idempotency.md](./T0022-mcp-adapter-resolution-and-idempotency.md) | MCP adapter project resolution (`--project-root` and upward search), two-tier registration validation (fail-fast on missing local authority, actionable error on unregistered daemon project), and `client_request_id` preservation in `tools/call`. |
| **T0023** | [T0023-config-and-mcp-conformance-tests.md](./T0023-config-and-mcp-conformance-tests.md) | Conformance test suite: precedence ordering, untrusted override rejection, fail-fast unconfigured stderr, and true stdio-path idempotent retry verification over JSON-RPC streams. |

## Dependency Graph

```mermaid
flowchart TD
    T0020[T0020 Config Engine] --> T0021[T0021 CLI Executable & Registration]
    T0020 --> T0022[T0022 MCP Adapter Resolution & Idempotency]
    T0021 --> T0023[T0023 Conformance Verification]
    T0022 --> T0023
```
