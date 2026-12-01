# Daemon lifecycle (operator runbook)

## Start
- Per-user service: `porygon service start` (or platform installer unit).
- Startup order (Spec §24): schema check → integrity → external audit anchor → stale leases → content reconcile → publish recovery → **then** accept mutations.

## Stop
1. Stop accepting new IPC mutations.
2. Drain/reclaim unclaimed work.
3. Cooperative cancel of transient tasks.
4. Close worker pools.
5. Checkpoint and close SQLite.

## Health
- `porygon service status`
- Inspect `state.db` integrity via startup logs (integrity_check must be `ok`).
- External anchor file `audit.anchor` must exist beside the state DB after first successful start.

## Failure modes
| Symptom | Action |
|---------|--------|
| Startup fails audit anchor | Do not force start; restore from verified backup or investigate rollback |
| Stale leases reclaimed | Normal after crash; ops enter RECOVERY_REQUIRED |
| Publish recovery triggered | Inspect batch barriers before allowing more publishes |
