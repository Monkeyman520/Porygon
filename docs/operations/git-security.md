# Git security (operator runbook)

## Principles
- No checkout for batch worktrees; daemon-controlled materialization.
- All Git via constrained runner: scrubbed env, hooksPath→NUL, fsmonitor off, filters/textconv/signing/pagers disabled.
- Staging uses plumbing (`hash-object --no-filters` + `update-index`), never `git add`.

## Adversarial coverage
`cargo test -p conformance-tests --test adversarial_git_extension_points`

## Operator notes
- Repository config cannot grant authority.
- LFS/filter content is unavailable unless snapshotted safely or via approved trusted profile.
- Worktree registration uses a durable ownership journal — never auto-prune to guess ownership.
