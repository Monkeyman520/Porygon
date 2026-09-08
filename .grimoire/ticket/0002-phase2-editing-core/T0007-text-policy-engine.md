# T0007: Deterministic Text Policy Engine

**Folder:** `.grimoire/ticket/0002-phase2-editing-core/`  
**Unit reference:** U5 (`docs/unified-tool-runtime-plan.md`), Spec §12, R9  
**Execution profile:** Domain engine, standards conformance

## Goal

Deliver deterministic text format resolution governing end-of-line (EOL) terminators, charsets, and final newlines by integrating EditorConfig specifications and Git attributes, with seal-time recomputation when configuration files are modified.

## Surfaces

- `crates/text-policy/src/`:
  - `editorconfig.rs`: Conformance integration using `ec4rs` or official parser, clamped at the registered workspace root.
  - `git_attributes.rs`: Integration with Git attribute resolution (`eol`, `text`, `working-tree-encoding`).
  - `resolver.rs`: Unified decision engine implementing the exact spec precedence hierarchy:
    1. Binary and `-text` paths receive no normalization.
    2. EditorConfig `end_of_line` is primary.
    3. Git path `eol` -> `core.autocrlf` -> `core.eol` fallback.
    4. Preserve existing file EOL if unresolved.
    5. New text files default to UTF-8 without BOM and LF.
  - `validator.rs`: Detect unresolvable conflicts between EditorConfig and `.gitattributes` and block batch sealing.
- `crates/text-policy/tests/`:
  - `editorconfig_git.rs`: Conformance test matrix against mixed line terminators, charsets, and explicit conflicts.
  - `seal_invalidation.rs`: Modify `.editorconfig` inside a batch and verify that all affected files are recomputed at seal.

## Approach

1. **Precedence Implementation:** Enforce the strict precedence defined in Spec §12. Record the source and effective decision for every touched file in its ChangeBlob metadata.
2. **Round-trip Verification:** For charset conversions (e.g. UTF-16, ISO-8859-1), require a successful decode/encode round-trip before replacement is accepted.
3. **Mixed EOL Handling:** Preserve untouched mixed line terminators in partial patch edits. Reject full-file replacements of mixed-EOL content unless an explicit normalization flag/decision is provided.
4. **Seal-time Invalidation:** If a batch mutates `.editorconfig` or `.gitattributes`, invalidate any cached format decisions and recompute the entire publish manifest before sealing.

## Dependencies and Coordination

- **Depends on:** Phase 1 (`T0001` Domain vocabulary, `T0004` Git inspector attributes).
- **Coordinates with:** `T0006` (invoked during `write_file`) and `T0010` (manifest validation at seal).

## Acceptance

1. **EditorConfig Precedence:** When EditorConfig defines `end_of_line = crlf`, newly written files use CRLF even if Git configuration specifies `core.eol = lf`.
2. **Conflict Detection:** An explicit conflict between `.editorconfig` (`end_of_line = lf`) and `.gitattributes` (`* eol=crlf`) blocks batch sealing with an actionable error.
3. **Mixed EOL Preservation:** Applying a patch to a file with mixed line endings preserves line endings on unedited lines.
4. **In-batch Config Mutation:** Modifying `.editorconfig` inside a batch forces re-evaluation of all batch files upon calling `seal` and invalidates any prior approval records.

## Out of Scope

- File I/O and persistence (delegated to T0006).
- Human approval presentation (delegated to T0010).
