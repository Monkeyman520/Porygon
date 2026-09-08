# T0015: Trusted Control CLI and Query Client

**Folder:** `.grimoire/ticket/0003-phase3-execution-and-access/`  
**Unit reference:** U9 (Part 4, `docs/unified-tool-runtime-plan.md`), Spec §21.2, §22  
**Execution profile:** User-facing CLI, rich output formatting, security review

## Goal

Deliver the trusted command-line interface (`porygon-cli` / `unified-tool-cli`) allowing human operators to manage projects, review pending approvals, inspect unredacted secrets with audit logging, and render causal traces across multiple output formats.

## Surfaces

- `crates/cli/src/`:
  - `main.rs`: CLI argument parsing via `clap` (subcommands: `project`, `batch`, `operation`, `approval`, `trace`, `storage`, `key`).
  - `client.rs`: Local IPC client connecting strictly to the trusted control endpoint with OS token pass-through.
  - `renderers/`:
    - `table.rs`: Formatted human-readable terminal tables with ANSI/bidi escaping.
    - `text.rs`: Detailed inspect view.
    - `json.rs` & `jsonl.rs`: Machine-readable output adhering strictly to versioned schemas.
    - `diff.rs`: Colored unified diff view of pending batch changes.
  - `commands/`:
    - `project.rs`: Register, inspect, and update project workspaces and security grades.
    - `approval.rs`: List, inspect (with canonical review artifact rendering), approve, and revoke batch publications.
    - `trace.rs`: Query causal trace by project, path, and time window.
    - `reveal.rs`: Request unredacted secret/raw output display with mandatory audit trail entry.
- `crates/cli/tests/`:
  - `query_formats.rs`: Verify schema conformity across table, json, jsonl, and diff outputs.
  - `approval_flow.rs`: CLI-driven inspection and approval of a staged batch.

## Approach

1. **Control Endpoint Binding:** The CLI defaults to connecting exclusively to the Trusted Control Endpoint (`control.sock` / `\\.\pipe\porygon-control`). It refuses to connect to the Agent endpoint for privileged operations.
2. **Safe Terminal Rendering:** Sanitize all output text before writing to stdout. Strip or escape ANSI escape sequences, OSC 52 clipboard commands, bidirectional override characters, and confusable unicode paths.
3. **Audited Reveal Flow:** The `reveal` command requires explicit confirmation, records a `SecretRevealEvent` in the audit log, and outputs raw bytes directly to a file or stdout with an unsafe override flag.
4. **Causal Trace Visualization:** Render the unified causal trace (AE12) linking batch creation, tool invocations, ChangeBlobs, and approvals in a clear tree or tabular format.

## Dependencies and Coordination

- **Depends on:** `T0012` (Control IPC), `T0013` (Query Projections), and `T0014` (Daemon Coordinator).
- **Coordinates with:** Phase 4 UI and conformance tests.

## Acceptance

1. **Format Parity:** Running `--format json` and `--format jsonl` produces valid JSON complying exactly with `crates/protocol/schemas`.
2. **Terminal Escaping:** Malicious file paths containing terminal escape sequences or bidirectional characters are safely escaped and clearly marked in terminal tables.
3. **Interactive Approval:** A user can inspect a pending batch's review artifact, verify the change diffs, and grant an approval that unblocks daemon publication.
4. **Audited Secret Reveal:** Revealing a redacted secret generates a durable audit record containing operator identity and timestamp, without storing the raw secret in the event log.

## Out of Scope

- Graphical desktop UI (delegated to T0017).
- Agent tool exposure (CLI is strictly a human operator tool).
