# Storage and recovery (operator runbook)

## Layout
- SQLite WAL state DB (durable index).
- Encrypted content store: `blobs/<project_id>/<digest>.blob`
- Temp: `blobs/tmp/*.tmp` (cleaned at startup if dangling)
- Recovery reserve: `blobs/recovery_reserve.bin` (never consumed by ordinary work)

## Quota
- Soft 80%: warning only; **no auto-GC**.
- Hard 95%: reject reservation; abort only the owning unpublished batch.
- History ChangeBlobs are **not** freed by quota abort.

## Recovery
- Missing referenced blob = **corruption**, not empty content.
- Lost key = explicit LOCKED/corruption state; use portable recovery key from backup.
- Authenticated equality: address reuse only after decrypt match.

## Cleanup
- GC is **user-directed** only (`porygon gc`).
- Retention ages are eligibility thresholds, not permission to delete.
