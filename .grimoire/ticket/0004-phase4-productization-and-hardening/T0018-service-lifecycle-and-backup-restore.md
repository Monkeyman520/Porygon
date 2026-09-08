# T0018: Service Lifecycle, Backup, and Disaster Recovery

**Folder:** `.grimoire/ticket/0004-phase4-productization-and-hardening/`  
**Unit reference:** U10 (Part 3, `docs/unified-tool-runtime-plan.md`), Spec §19, §24, R25, R28  
**Execution profile:** Systems administration, disaster recovery, cryptography

## Goal

Provide per-user OS background service installation (Windows Service & Linux user systemd), zero-downtime migrations, and offline disaster recovery tooling (signed backup creation, wrapped portable keys, offline integrity verification, and quarantined restoration).

## Surfaces

- `crates/cli/src/service/`:
  - `windows_service.rs`: Service control manager integration (`windows-service` crate) for Windows background daemon execution.
  - `systemd.rs`: Generate and manage systemd user units (`systemctl --user enable/start porygon.service`).
  - `installer.rs`: Automated setup commands (`porygon service install`, `status`, `start`, `stop`, `uninstall`).
- `crates/daemon/src/backup/`:
  - `export.rs`: Point-in-time snapshot generator combining SQLite online backup, referenced encrypted blobs, wrapped portable recovery keys, and signed manifest.
  - `restore.rs`: Offline restore into empty quarantine directory, verifying blob digests, audit hash chain, and database epoch before activation.
- `crates/cli/src/commands/`:
  - `backup.rs`: CLI commands `porygon backup create`, `verify`, and `restore`.
- `crates/cli/tests/`:
  - `service_lifecycle.rs`: Test service install, start, restart, and uninstall sequences.
  - `backup_restore_verification.rs`: Create backup under simulated write load, restore to clean directory, and verify full consistency.

## Approach

1. **OS Service Management:** Package daemon startup scripts and wrappers conforming to native OS conventions (Linux XDG runtime directories, Windows per-user AppData paths).
2. **Consistent Snapshotting:** Create backups using SQLite's online backup API (`sqlite3_backup_*`) while pinning referenced blobs in the content store to prevent race conditions with background GC or migrations.
3. **Wrapped Recovery Keys:** Encrypt master encryption keys with an offline passphrase-derived key (KDF) so that backups are restorable onto new machines where platform credential stores (DPAPI/Secret Service) are absent.
4. **Quarantine-First Restoration:** Restoration always unfolds into an isolated quarantine target. Only after all blob checksums, hash chains, and database epochs pass validation does the tool offer atomic activation.

## Dependencies and Coordination

- **Depends on:** `T0002` (SQLite WAL), `T0003` (Blob Store & Quotas), `T0004` (Platform Credential Store), `T0014` (Daemon Coordinator).
- **Coordinates with:** `T0019` for release verification.

## Acceptance

1. **Service Autostart:** Installing the service ensures that the daemon launches automatically upon user login without showing an interactive console window.
2. **Hot Backup Consistency (AE11):** Taking a backup while concurrent tool operations are writing blobs generates a self-consistent snapshot with valid signatures.
3. **Offline Restoration (AE11):** Restoring a backup on a completely clean test machine restores all projects, ChangeBlobs, and audit trails without data loss.
4. **Tamper Rejection:** Corrupting a single byte in a backed-up blob or altering the database epoch causes the restore verification to fail closed with an error.

## Out of Scope

- Cloud object storage (S3/GCS) automated backup push.
- Active-active multi-daemon failover.
