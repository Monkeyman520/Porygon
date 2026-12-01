# Quota and cleanup (operator runbook)

## Soft vs hard
| Limit | Default | Behavior |
|-------|---------|----------|
| Soft | 80% | Persistent warning; no GC |
| Hard | 95% | Atomic reject; abort only owning unpublished batch |

## Reservations
- Tracked per batch; failed reserve is not held.
- Post-commit-point publish uses recovery reserve, not cancelled by hard limit.

## Cleanup / GC / migration
- User-triggered only.
- Migration never switches routing before full authenticated target coverage.
- Source deletion is a later approved GC action, not part of migration success.

## Unavailable store
- New writes blocked until quota raised, store migrated, or explicit cleanup.
