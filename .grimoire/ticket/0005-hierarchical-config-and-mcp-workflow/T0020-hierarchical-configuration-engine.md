# T0020: Unified Hierarchical Configuration Engine

**Folder:** `.grimoire/ticket/0005-hierarchical-config-and-mcp-workflow/`
**Spec:** `.grimoire/spec/0001-hierarchical-configuration-and-mcp-workflow.md` (R1, R2)
**ADR:** `.grimoire/adr/0001-hierarchical-configuration-and-mcp-workflow.md`
**Status:** Completed

## Goal

Create a shared configuration engine crate (`crates/config`) providing strongly-typed configuration schemas (`GlobalConfig`, `ProjectConfig`, `ResolvedConfig`), precedence-based field-level merging, standard OS path resolution, concrete TOML parser integration (`toml = "0.8"`), and security-critical allowlist enforcement that rejects attempts by untrusted project configurations to override endpoints, quotas, or security boundaries.

## Surfaces

- `crates/config/`:
  - `Cargo.toml`: Add dependencies on `serde = { version = "1.0", features = ["derive"] }`, `toml = "0.8"`, `uuid`, `thiserror`, `domain = { path = "../domain" }`.
  - `src/lib.rs`: Expose configuration loader, error definitions, and resolution entry points.
  - `src/schema.rs`: Typed structures:
    - `GlobalConfig`: `daemon.endpoint`, `daemon.connect_timeout_secs`, `mcp.default_principal`, `mcp.log_level`.
    - `ProjectConfig`: `#[serde(deny_unknown_fields)]` struct strictly restricted to `project.name`, `project.id` (UUIDv7), `mcp.allowed_tools`, `mcp.disabled_tools`.
    - `ResolvedConfig`: authoritative merged configuration.
  - `src/merger.rs`: Deterministic field-level merge logic ($\text{CLI} > \text{Env} > \text{Project} > \text{Global} > \text{Defaults}$).
  - `src/paths.rs`: OS-specific path discovery:
    - Windows: `%LOCALAPPDATA%\Porygon\config.toml` (using `LOCALAPPDATA` env var with `%USERPROFILE%\AppData\Local\Porygon` fallback).
    - Linux / macOS: `~/.config/porygon/config.toml` (respecting `$XDG_CONFIG_HOME`, defaulting to `$HOME/.config/porygon/config.toml`).
    - Project root discovery: candidate `<workspace_root>/.porygon/config.toml`, then `<workspace_root>/porygon.toml`.
  - `src/validation.rs`: Strict allowlist validation. Untrusted project TOML parsing enforces `deny_unknown_fields` and returns `ConfigError::SecurityViolation(key)` if forbidden keys (such as `daemon.endpoint`, `security_grade`, `storage_quota`, or tokens) are present.
  - `tests/merge_precedence.rs`: Unit tests verifying field-by-field merge semantics across all 5 layers.
- `Cargo.toml`: Add `crates/config` to workspace members.

## Approach

1. **Parser & Error Semantics:**
   Use `toml = "0.8"` for serialization and deserialization. Define `ConfigError`:
   - `Io(std::io::Error)`
   - `TomlParse(toml::de::Error)`
   - `SecurityViolation(String)`: returned when untrusted project config contains unallowlisted fields.
   - `InvalidUuid(uuid::Error)`
2. **Untrusted Project Hardening:**
   Annotate `ProjectConfig` with `#[serde(deny_unknown_fields)]`. Deserializing any untrusted project file that specifies unrecognized keys or attempts to define `[daemon]` or `[security]` fails immediately with `ConfigError::SecurityViolation`.
3. **Field-Level Precedence Merger:**
   Implement `resolve_config(cli_options: &CliOptions, project_root_override: Option<&Path>) -> Result<ResolvedConfig, ConfigError>`.
   Every field is resolved independently using the hierarchy:
   ```
   CLI option -> PORYGON_* env var -> Project config -> Global config -> Built-in default
   ```

## Acceptance

1. **Field-Level Precedence Guarantee:** Automated unit tests prove that CLI flag overrides environment variable, which overrides project config, which overrides global config, which overrides defaults, independently for every configurable field.
2. **Untrusted Rejection:** A test proves that a project config containing `[daemon] endpoint = "\\\\.\\pipe\\evil"` or `security_grade = "Compat"` is rejected with `ConfigError::SecurityViolation`.
3. **OS Path Conformance:** On Windows, global config path resolves to `%LOCALAPPDATA%\Porygon\config.toml`; on Linux/macOS, it resolves to `~/.config/porygon/config.toml`.
4. **Graceful Absence:** If no global or project configuration files exist on disk, the loader successfully returns a valid `ResolvedConfig` populated with built-in defaults.

## Out of Scope

- In-memory dynamic hot-reloading of configuration files during process runtime.
