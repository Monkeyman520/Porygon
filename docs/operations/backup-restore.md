# Backup and restore (operator runbook)

## Backup contents
- Consistent SQLite snapshot
- All reachable blobs
- Store routing / migration journals
- Policy/schema versions, encryption parameters
- Wrapped portable recovery keys
- Signed inventory + audit checkpoint + DB epoch

## Restore
1. Restore **offline** into an empty or quarantined destination.
2. Verify every blob, migration, checkpoint, and epoch (rejects downgrade/rollback).
3. Discard sessions, approvals, leases, pending privileged actions.
4. Re-register project/store before atomic activation.

## Gate
`cargo test -p cli --test backup_restore_verification` (also `cargo xtask backup-restore-smoke`).
