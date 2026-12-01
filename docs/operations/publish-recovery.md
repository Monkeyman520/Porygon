# Publish recovery (operator runbook)

## Barriers
- `START_PUBLISH` — pre-commit; recovery rolls back to journaled preimage when observed state matches.
- `COMMIT_DECIDED` — irrevocable commit point; recovery only rolls forward metadata/cleanup.
- After `COMMIT_DECIDED`, cancellation is rejected; use a reversal batch.

## Manual recovery
If recovery returns `MANUAL_RECOVERY_REQUIRED`:
1. Do **not** overwrite the workspace file.
2. Compare live target vs `observed_before_hash` / `intended_after_hash` in `publish_journal`.
3. Choose inspect / discard / derive batch via trusted CLI/UI.

## Windows
- Failed `ReplaceFileW` may have changed state; recovery probes target/temp/backup identities.
- Ambiguous → `APPLY_RESULT_UNCERTAIN` / `RECOVERY_REQUIRED`.
