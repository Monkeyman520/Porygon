# T0017: Local Control UI and Approval Visualizer

**Folder:** `.grimoire/ticket/0004-phase4-productization-and-hardening/`  
**Unit reference:** U10 (Part 2, `docs/unified-tool-runtime-plan.md`), Spec §18, §21.2  
**Execution profile:** Frontend/Desktop UI, human consent security

## Goal

Deliver the local operator graphical interface allowing developers to inspect pending batch changes, review unified diffs with confusable-character and truncation defenses, grant/revoke publication approvals, and monitor storage quota and recovery status.

## Surfaces

- `crates/control-ui/src/`:
  - `app.rs`: Application initialization, local window setup, or local sandboxed HTTP loop.
  - `security.rs`: Cross-origin and framing defenses: binding strictly to loopback (`127.0.0.1`), unpredictable session tokens, strict `Origin` and `Host` validation, restrictive CSP (`default-src 'self'`), clickjacking prevention (`X-Frame-Options: DENY`).
  - `views/`:
    - `approvals.rs`: Pending approval list with countdown timers, capability scopes, and one-click review.
    - `diff_viewer.rs`: Side-by-side or unified diff rendering with visual markers for confusable unicode, bidirectional overrides, and truncation indicators.
    - `trace_viewer.rs`: Interactive timeline visualizing batch history, tool calls, ChangeBlobs, and audit events.
    - `storage.rs`: Storage capacity bar showing soft warning (80%), hard limit (95%), recovery reserve, and GC triggers.
- `crates/control-ui/tests/`:
  - `approval_rendering.rs`: Verify that truncated or undisplayable binary artifacts require explicit exceptional acknowledgement.
  - `security_headers.rs`: Test CSP, CSRF, and Origin rejection for web-based UI backends.

## Approach

1. **Security-First Review Rendering:** The UI must never render unescaped HTML or raw terminal sequences. Bidi characters (`\u202E`) and confusable unicode paths must be explicitly highlighted.
2. **Exceptional Approval Safeguard:** If a review artifact exceeds display bounds or contains binary changes, the normal "Approve" button is disabled until the user checks an explicit "I acknowledge unrendered content" box (Spec §18).
3. **Control Endpoint Exclusive:** The UI communicates strictly with the daemon's Trusted Control Endpoint (`T0012`). It cannot be driven by an Agent.
4. **Offline Local Focus:** The UI requires no external internet access, CDNs, or remote telemetry.

## Dependencies and Coordination

- **Depends on:** `T0012` (Control IPC), `T0013` (Projections), `T0014` (Daemon API), `T0015` (Review artifacts).
- **Coordinates with:** `T0019` for security red-teaming.

## Acceptance

1. **Anti-Confusion Rendering:** Filenames with homoglyphs or bidirectional text overrides are rendered with visible hex escapes or visual alert badges.
2. **Exceptional Consent Enforcement:** Attempting to approve a batch with truncated diffs without checking the exceptional acknowledgement checkbox fails validation.
3. **Real-time Event Updates:** When an Agent seals a batch, the UI displays the pending approval within 500ms without manual page refresh.
4. **CSRF & Origin Isolation:** For web-based implementations, any request originating from an external website or with a non-loopback Host header is immediately rejected with HTTP 403.

## Out of Scope

- Remote cloud hosting or multi-user access control.
- In-UI code editing or arbitrary terminal execution.
