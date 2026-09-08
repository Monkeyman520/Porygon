# Unified Durable Tool Runtime (Phase 4: Productization and Hardening)

**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md`, `docs/unified-tool-runtime-plan.md` (Unit U10)  
**Ticket folder:** `.grimoire/ticket/0004-phase4-productization-and-hardening/`

## Overview

Deliver Productization, Adapters, and Release Hardening (Phase 4 / Unit U10) for the Unified Durable Tool Runtime. This final phase delivers the Model Context Protocol (MCP) stdio adapter, local control UI, per-user service management and background installers, cross-adapter behavioral conformance test suites, backup/restore verification tooling, and platform-matrix fault injection gates across Windows and Linux.

## Delivery Surfaces

- **MCP Stdio Adapter (`crates/mcp-adapter`):** Disposable stdio-based MCP protocol adapter, mapping tools (`read_file`, `write_file`, `git`, `monty`) to daemon Agent IPC, decoupling transport disconnects from durable operations, and suppressing shell discovery.
- **Local Control UI (`crates/control-ui`):** Isolated local operator UI (native or sandboxed local web) with anti-clickjacking, origin validation, escaped diff view, pending approval notifications, and storage quota visualization.
- **Service Lifecycle & Installer (`crates/cli/src/service` / `xtask`):** Windows Service / Linux user systemd unit management, zero-downtime upgrades, database migration runners, and health probe commands.
- **Backup & Disaster Recovery Tooling (`crates/daemon/backup` & `crates/cli/commands/backup.rs`):** Offline snapshot creation, signed inventory manifests, wrapped recovery key export, offline integrity verification, and quarantined restoration.
- **Cross-Adapter Conformance & Hardening Gates (`tests/conformance`, `tests/platform-matrix`):** Multi-interface parity verification (MCP, CLI, SDK), fault injection on real NTFS, ReFS, ext4, and btrfs filesystems, and security red-teaming (escape tests, impersonation tests, terminal injection).

## Dependency Graph

```mermaid
flowchart TD
  Phase3[Phase 3: Execution and Access] --> T0016[T0016 Disposable MCP Adapter]
  Phase3 --> T0017[T0017 Local Control UI]
  Phase3 --> T0018[T0018 Service Lifecycle & Disaster Recovery]
  T0016 --> T0019[T0019 Cross-Adapter Conformance & Verification]
  T0017 --> T0019
  T0018 --> T0019
```

| Ticket | Blocks | Concrete reason |
| --- | --- | --- |
| T0016, T0017, T0018 | T0019 | Conformance and hardening test suites require all client adapters, service harnesses, and backup tools to be in place. |

## Recommended Order

1. **T0016** (U10-Part 1: Disposable MCP stdio adapter)
2. **T0017** (U10-Part 2: Local control UI and approval visualizer)
3. **T0018** (U10-Part 3: Per-user service management, backup, and restore tooling)
4. **T0019** (U10-Part 4: Cross-adapter conformance, platform matrix, and release gates)

## Ticket Index

| Ticket | File | Outcome |
| --- | --- | --- |
| T0016 | [T0016-mcp-stdio-adapter.md](./T0016-mcp-stdio-adapter.md) | Disposable stdio MCP adapter, tool mapping, shell omission, and disconnect tolerance. |
| T0017 | [T0017-local-control-ui.md](./T0017-local-control-ui.md) | Secure operator UI for pending approvals, review diffs, audit inspection, and quota monitoring. |
| T0018 | [T0018-service-lifecycle-and-backup-restore.md](./T0018-service-lifecycle-and-backup-restore.md) | OS service installation (Windows/systemd), signed backup creation, wrapped keys, and offline restore. |
| T0019 | [T0019-conformance-and-release-hardening.md](./T0019-conformance-and-release-hardening.md) | Cross-adapter parity suite, real-filesystem reboot fault injection, and security red-team verification. |
