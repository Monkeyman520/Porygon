# Unified Durable Tool Runtime (Phase 1: Foundation Infrastructure)

**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md`, `docs/unified-tool-runtime-plan.md` (Units U1–U4)  
**Ticket folder:** `.grimoire/ticket/0001-phase1-foundation-infrastructure/`

## Overview

Deliver the foundational infrastructure (Phase 1 / Units U1–U4) for the Unified Durable Tool Runtime in Rust. This phase establishes the domain vocabulary and transition state machines, pure policy engine, result envelopes, SQLite WAL state store with dedicated writer actor, durable scheduling with fencing and deduplication, encrypted content store with transactional quota reservations, platform path confinement (Linux descriptor-relative & Windows handle verification), and the constrained Git inspector for safe baseline capture.

## Delivery Surfaces

- **Workspace & Config:** Root `Cargo.toml`, toolchain, CI deny policies.
- **Domain & Ports (`crates/domain`):** Pure state machines (Batch, Operation, Attempt), core entity identities (UUIDv7), `KeyProvider` port, storage and execution ports.
- **Protocol & Presentation (`crates/protocol`):** Versioned request/result schemas, stable error categories, safe presentation escape filters (ANSI/OSC, bidi, confusable paths).
- **Policy Kernel (`crates/policy`):** Declarative policy precedence hierarchy, capability tokens, audience separation.
- **Durable State Store (`crates/state-store`):** SQLite WAL mode with dedicated writer thread actor, migrations (`refinery`), integrity constraints, tamper-evident hash-chained audit events.
- **Durable Scheduler (`crates/scheduler`):** Client request deduplication, worker lease management, monotonic claim fencing, retry classification.
- **Encrypted Content Store (`crates/content-store`):** Project-keyed content addressing, AEAD envelopes with bound associated data, transactional quota reservations, recovery extents, cross-store reconciliation.
- **Platform Filesystem Confinement (`crates/platform-fs`):** Handle-relative file access, Linux `openat2` resolution, Windows 11 24H2+ volume/file ID verification, reparse-point defense, credential store provider.
- **Constrained Git Inspector (`crates/git-engine/inspect`):** Subprocess execution barrier (blocking hooks, filters, external diff, signing, helpers), structured inspection (HEAD, index, status, attributes, tree).
- **Project Registry & Baseline Capture (`crates/project-registry`):** Project/workspace registration with security grades, dirty tracked + Git-visible untracked baseline capture.

## Dependency Graph

| Ticket | Blocks | Concrete reason |
| --- | --- | --- |
| T0001 | T0002, T0003, T0004, T0005 | Core domain models, protocol envelope, and policy ports are required to compile downstream crates. |
| T0002 | T0003, T0004, T0005 | SQLite state schema and scheduler lease/deduplication provide the persistence backbone for content tracking and project registration. |
| T0003 | T0005 | Content store and quota reservations are required by baseline snapshotting during project registration. |
| T0004 | T0005 | Platform handle security and the constrained Git inspector provide the low-level primitives required for baseline capture. |

## Coordination Risks

| Tickets | Risk | Strategy |
| --- | --- | --- |
| T0003, T0004 | Both interact with platform storage and key management | T0003 relies strictly on the `KeyProvider` trait from T0001; T0004 implements the platform-specific keyring without circular dependency. |
| T0002, T0003 | Cross-store commit protocol coordination (SQLite linearization point vs temporary blob files) | Follow KTD4 contract: State store exposes atomic batch head and reference commit; content store manages temporary-to-finalized blob files. |

## Parallel Candidates

- **T0003** (Content store and quotas) and **T0004** (Platform paths and Git inspector) can proceed concurrently once T0001 and T0002 are in place.

## Recommended Order

1. **T0001** (U1: Domain models, protocol schemas, and policy kernel)
2. **T0002** (U2: SQLite state store and durable scheduler)
3. **T0003** (U3: Encrypted content store and quota reservation)
4. **T0004** (U4-Part 1: Platform path confinement and constrained Git inspector)
5. **T0005** (U4-Part 2: Project registration and baseline capture)

## Ticket Index

| Ticket | File | Status | Outcome |
| --- | --- | --- | --- |
| T0001 | [T0001-foundation-domain-protocol-policy.md](./T0001-foundation-domain-protocol-policy.md) | **Done** | Modular Cargo workspace, pure domain transitions, versioned protocol envelopes, and declarative policy kernel. |
| T0002 | [T0002-durable-state-store-and-scheduler.md](./T0002-durable-state-store-and-scheduler.md) | **Done** | Dedicated SQLite WAL writer actor, hash-chained audit events, client deduplication, worker fencing, and retry classifier. |
| T0003 | [T0003-encrypted-content-store-and-quotas.md](./T0003-encrypted-content-store-and-quotas.md) | **Done** | Encrypted project-keyed blob store, transactional quota reservations, recovery reserves, and cross-store commit protocol. |
| T0004 | [T0004-platform-confinement-and-git-inspector.md](./T0004-platform-confinement-and-git-inspector.md) | **In Progress** | Handle-relative path confinement (Linux openat2), capability probes, identity extraction, and Git inspector. |
| T0005 | [T0005-project-registry-and-baseline-capture.md](./T0005-project-registry-and-baseline-capture.md) | **Done** | Project/workspace registration with security grades, SQLite baseline table persistence, and race detection. |
