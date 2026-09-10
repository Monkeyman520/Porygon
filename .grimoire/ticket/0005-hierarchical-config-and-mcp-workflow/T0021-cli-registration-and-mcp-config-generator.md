# T0021: Trusted CLI Executable, Project Registration, and MCP Dispatch

**Folder:** `.grimoire/ticket/0005-hierarchical-config-and-mcp-workflow/`
**Spec:** `.grimoire/spec/0001-hierarchical-configuration-and-mcp-workflow.md` (R4)
**ADR:** `.grimoire/adr/0001-hierarchical-configuration-and-mcp-workflow.md`
**Status:** Completed

## Goal

Provide the primary unified `porygon` CLI executable binary (`crates/cli/src/main.rs`), wiring human-only Trusted Control commands (`porygon project register`) to write authoritative `.porygon/config.toml` project files, generating ready-to-use client configurations (`porygon mcp print-config`), and dispatching `porygon mcp serve` directly to `mcp-adapter`'s server without duplicating protocol logic.

## Surfaces

- `crates/cli/Cargo.toml`:
  - Add `[[bin]]` block: `name = "porygon"`, `path = "src/main.rs"`.
  - Add dependencies: `config = { path = "../config" }`, `mcp-adapter = { path = "../mcp-adapter" }`.
- `crates/cli/src/main.rs`: Top-level CLI entry point using `clap` (derive parser).
- `crates/cli/src/commands/`:
  - `project.rs`: `porygon project register [path]`. Uses existing `daemon::ipc::client::ControlClient` (or `TrustedControlClient`) to issue `register_project` to the Trusted Control endpoint, creates `.porygon/config.toml`, and writes the registered `project.id` and `project.name`.
  - `mcp.rs`:
    - `porygon mcp serve [--project-root <path>]`: Resolves configuration via `crates/config` and immediately runs `mcp_adapter::server::McpStdioServer` (reusing the adapter as a library without code duplication).
    - `porygon mcp print-config [--client <name>] [--project-root <path>]`: Emits client-specific JSON snippets passing `--project-root` and `cwd`.
  - `mod.rs`: Re-export `project` and `mcp` subcommands.

## Approach

1. **Executable Binary Architecture:**
   Define `src/main.rs` with top-level subcommands:
   ```rust
   #[derive(Parser)]
   #[command(name = "porygon", about = "Unified Durable Tool Runtime CLI")]
   struct Cli {
       #[command(subcommand)]
       command: Commands,
   }

   #[derive(Subcommand)]
   enum Commands {
       Project(ProjectArgs),
       Mcp(McpArgs),
       Query(QueryArgs),
   }
   ```
   *(Note: Backup snapshot management, human approval with verified presence, and secret reveal commands are deferred to T0018, T0010, and T0015 respectively to ensure real key-wrap and hardware presence flows without dummy keys).*
2. **Reaching Trusted Control IPC:**
   `porygon project register` connects to the daemon's local Trusted Control endpoint (authenticating with the user's OS logon token as specified in Spec §20). It invokes the `register_project` RPC with the canonical workspace path and git commit HEAD. Upon daemon confirmation, it writes:
   ```toml
   [project]
   id = "0191c78a-xxxx-7xxx-axxx-xxxxxxxxxxxx"
   name = "detected-project-name"
   ```
   to `<canonical_workspace_root>/.porygon/config.toml`.
3. **Dispatching `porygon mcp serve` Without Duplication:**
   Instead of re-implementing stdio server logic, `crates/cli` calls `mcp_adapter::run_stdio_server(client, None)` directly. The standalone `porygon-mcp` binary and `porygon mcp serve` share the exact same underlying implementation in `crates/mcp-adapter/src/lib.rs`.
4. **Deterministic Client Configuration Output:**
   `porygon mcp print-config` formats ready-to-use JSON blocks setting `"command": "porygon"` directly, passing `--project-root` and `cwd`:
   ```json
   {
     "mcpServers": {
       "porygon": {
         "command": "porygon",
         "args": ["mcp", "serve", "--project-root", "<CANONICAL_ROOT>"],
         "cwd": "<CANONICAL_ROOT>"
       }
     }
   }
   ```

## Dependencies and Coordination

- **Depends on:** `T0020` (for `crates/config`).
- **Coordinates with:** `crates/daemon`'s Trusted Control IPC endpoint.

## Acceptance

1. **Binary Compilation:** `cargo build -p cli --bin porygon` produces the `porygon` executable.
2. **Registration Flow:** Executing `porygon project register` against an active daemon registers the workspace, creates `.porygon/config.toml`, and populates the authoritative `project.id`.
3. **MCP Dispatch:** `porygon mcp serve --help` displays MCP server options without duplicating server logic.
4. **Valid JSON Output:** `porygon mcp print-config --client claude-desktop` outputs valid JSON containing `--project-root` and `cwd`.
5. **Invalid Project Root Fail-Fast:** Passing a non-existent or invalid directory to `--project-root` fails immediately with an explicit error.
6. **Safe Escaping:** Registering a project with a hostile name containing quotes/newlines serializes safely without TOML injection.

## Out of Scope

- Automatic GUI prompt popups or mutating host-specific config files without user consent.
- Backup snapshot management, human approval with verified presence, and audited secret reveal CLI commands (managed by dedicated tickets T0018, T0010, and T0015 to ensure real key-wrap and hardware presence flows without placeholder keys).
