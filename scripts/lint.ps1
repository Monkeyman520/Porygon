# Lint / fmt gate (Plan Verification Contract: Formatting and lint gate).
# Usage: .\scripts\lint.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    Write-Host '==> cargo fmt --check'
    cargo fmt --all -- --check
    if ($LASTEXITCODE -ne 0) { throw 'cargo fmt --check failed' }

    Write-Host '==> cargo clippy --workspace --all-targets -D warnings'
    cargo clippy --workspace --all-targets -- `
        -D warnings `
        -A clippy::collapsible_if `
        -A clippy::collapsible_match `
        -A clippy::too_many_arguments `
        -A clippy::type_complexity `
        -A clippy::result_large_err `
        -A clippy::field_reassign_with_default `
        -A clippy::needless_borrow `
        -A clippy::borrow_deref_ref `
        -A clippy::redundant_closure `
        -A clippy::let_unit_value `
        -A clippy::bool_assert_comparison `
        -A clippy::while_let_loop `
        -A clippy::manual_saturating_arithmetic `
        -A clippy::unnecessary_mut_passed `
        -A clippy::unused_unit `
        -A clippy::uninlined_format_args `
        -A clippy::needless_return `
        -A clippy::new_without_default `
        -A clippy::useless_concat
    if ($LASTEXITCODE -ne 0) { throw 'cargo clippy failed' }

    Write-Host 'OK: lint gate passed'
} finally {
    Pop-Location
}
