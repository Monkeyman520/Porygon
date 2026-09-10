# T0023: Config and MCP Conformance Tests

**Folder:** `.grimoire/ticket/0005-hierarchical-config-and-mcp-workflow/`
**Spec:** `.grimoire/spec/0001-hierarchical-configuration-and-mcp-workflow.md` (E2E-1..E2E-4)
**ADR:** `.grimoire/adr/0001-hierarchical-configuration-and-mcp-workflow.md`
**Status:** Completed

## Goal

Implement comprehensive integration and conformance tests covering configuration precedence ordering, untrusted project config override rejection, fail-fast unconfigured stderr behavior, and a true end-to-end stdio server test piping duplicate `tools/call` requests to assert identical request IDs and execution deduplication at the daemon dispatcher.

## Surfaces

- `crates/mcp-adapter/tests/`:
  - `hierarchical_config_precedence.rs`: Integration tests for precedence merging and untrusted project config security validation.
  - `unconfigured_fail_fast.rs`: Process-level stdio tests asserting non-zero exit and stdout purity on missing local project ID authority.
  - `stdio_idempotent_retry.rs`: True stdio-path test driving `McpStdioServer::run_stdio` (or spawned `porygon mcp serve` process) over standard I/O streams, piping two consecutive JSON-RPC `tools/call` requests containing `params.arguments.client_request_id = "retry-token-99"`, and intercepting daemon requests to verify that the daemon dispatcher observes the identical `ClientRequestId`.

## Approach

1. **Precedence Suite:**
   - Test matrix: CLI flag > Env variable > Project config > Global config > Default.
   - Assert that an untrusted project file with forbidden fields (e.g. `[daemon] endpoint = ...` or `security_grade = ...`) triggers `ConfigError::SecurityViolation`.
2. **Fail-Fast Stdio Suite:**
   - Spawn `mcp-adapter` (or `porygon mcp serve`) in an unconfigured directory.
   - Assert process terminates with non-zero exit code (1).
   - Assert `stdout` is completely empty (0 bytes), and `stderr` contains instructions directing the user to run `porygon project register`.
3. **True Stdio Idempotent Retry Suite:**
   - Launch in-process daemon test harness with an active SQLite state store and mock/real worker.
   - Construct an `McpStdioServer` instance connected to the test daemon endpoint.
   - Prepare a pipe or buffer containing two JSON-RPC `tools/call` messages:
     ```json
     {"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"write_file","arguments":{"path":"a.txt","content":"hello","client_request_id":"retry-token-99"}}}
     {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"write_file","arguments":{"path":"a.txt","content":"hello","client_request_id":"retry-token-99"}}}
     ```
   - Execute `server.run_stdio(stdin, stdout)`.
   - Parse the two responses from stdout:
     - Both succeed with JSON-RPC response format.
     - Assert that the state store / audit log contains exactly one admitted operation for `retry-token-99`, proving that the adapter preserved the client ID across stdio calls and the daemon performed deduplication.

## Dependencies and Coordination

- **Depends on:** `T0020`, `T0021`, `T0022`.

## Acceptance

1. **Precedence Passes:** All layers of configuration precedence and untrusted field rejection pass automated test assertions.
2. **Purity on Failure:** Unconfigured launch emits zero non-JSON bytes to stdout and diagnostic message to stderr.
3. **True Stdio Idempotency:** The true stdio-path test proves that two sequential MCP `tools/call` requests bearing the same `client_request_id` forward the identical token to the daemon and yield a deduplicated execution result.
