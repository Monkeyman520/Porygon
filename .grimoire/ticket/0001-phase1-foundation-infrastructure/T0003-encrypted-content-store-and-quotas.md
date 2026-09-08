# Encrypted Content Store and Quota Management (U3)

**Ticket ID:** T0003  
**Source:** `docs/unified-durable-tool-runtime-architecture-spec.md` §11.3, §16.2, §16.3, §19; `docs/unified-tool-runtime-plan.md` U3; KTD4, KTD5, KTD18  
**Status:** Done

## Goal

Implement the project-keyed encrypted content addressing engine, versioned AEAD blob envelopes, ChangeBlob persistence, transactional quota reservations with soft/hard limits, preallocated recovery extents, and the cross-store commit protocol with crash reconciliation.

## Affected Surfaces

- **Content Store (`crates/content-store`):**
  - Project-keyed blob digest calculation (`HMAC-SHA256(project_secret, plaintext)`).
  - Encrypted envelope format: format/key versions, nonce, plaintext length, authenticated metadata digest, ciphertext + AEAD tag (AES-GCM or ChaCha20-Poly1305).
  - Associated Data binding: `project_id`, `blob_id`, `plaintext_len`, `content_kind`, `compression`, `key_version`.
  - Storage path layout with temporary files, atomic finalize rename, and parent directory `fsync`.
  - ChangeBlob record structure and serialization.
- **Quota Accounting (`crates/content-store/quota`):**
  - Logical and physical byte tracking per project and store.
  - Preallocated recovery capacity: `max(5% of quota, 2 GiB)` physical reserve.
  - Transactional reservations: 80% soft warning emission; 95% hard limit rejection.
  - Batch quota abort state machine (`ABORTING_QUOTA` -> `ABORTED_QUOTA`).
- **Cross-Store Commit Protocol:**
  - Intent reservation -> Write temporary blobs -> Flush & atomic rename -> SQLite linearization point commit (in coordination with `crates/state-store`).
  - Startup reconciliation: identifying orphans, unfinalized temporaries, missing references, and incomplete reservations.

## Approach

1. Implement `BlobStore` utilizing a mock/provided `KeyProvider` port to encrypt and decrypt blob contents with authenticated associated data.
2. Implement cross-store commit sequence (KTD4): write temporary blob, flush and fsync, rename to final digest path, fsync parent directory, and finally trigger SQLite atomic reference commit.
3. Enforce project-local deduplication: verify plaintext equality before reusing an existing digest; cross-project deduplication is strictly prohibited.
4. Implement atomic quota reservation: reservations check `current_usage + reserved_usage + new_reservation <= hard_limit`. Crossing 80% triggers a deduplicated warning; crossing 95% aborts only the owning unpublished batch.
5. Create recovery reserve allocator: preallocate physical zeroed or fallocate extents for emergency recovery operations.
6. Write startup reconciliation engine to clean up dangling temporary files and verify that all SQLite-referenced blobs exist and pass AEAD authentication.

## Dependencies and Coordination

- **Blocked by:** T0001 (Domain models and `KeyProvider` port), T0002 (SQLite linearization transaction for blob reference commits).
- **Blocks:** T0005 (Project baseline capture requires content store and quota reservation).
- **Coordination risks:** Interaction with T0002 on the two-phase linearization commit: SQLite commits must happen strictly after blob flush and directory sync.

## Acceptance

- [x] All persisted blobs are encrypted; missing key or ciphertext tampering produces an explicit authentication error, never an empty read or raw corrupted buffer.
- [x] Project-local deduplication works; attempts to deduplicate across different projects are rejected.
- [x] AE5 verified: Concurrent reservations approaching 95% hard limit cause only the batch exceeding the threshold to transition into `ABORTED_QUOTA`.
- [x] Historical ChangeBlobs and finalized blobs are preserved after a quota abort; automatic GC is never triggered without user direction.
- [x] Recovery reserve is maintained on disk (`max(5%, 2 GiB)`) with platform physical fallocate/preallocation verification (Windows `SetFileInformationByHandle` verified on Windows 11; Unix `posix_fallocate` verified on native ext4 filesystem under Arch Linux WSL via `production_reserve_fixture` allocating exact 2 GiB non-sparse file).
- [x] SQLite blob reference schema migration and linearization point commit: `blobs`, `change_blobs`, and `mutation_intents` tables committed in a single atomic SQLite transaction via `CrossStoreCoordinator::commit_prepared_mutations` with pre-write intent journaling.
- [x] Process termination fault-injection tests: Killing the process between temporary blob write and SQLite commit leaves an orphaned temporary blob that is safely quarantined/cleaned upon restart without partial database references (`test_real_process_kill_fault_injection_and_reconciliation` verified with exit code 99 and state-store reboot).
- [x] Missing referenced blob is flagged as database/store corruption during startup reconciliation, halting safely.
## Out of Scope

- Remote cloud blob storage or multi-tenant sync.
- Interactive user GC CLI commands (deferred to U9/U10).
