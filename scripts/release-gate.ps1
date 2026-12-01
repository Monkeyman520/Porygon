# Local / release gate entrypoint
# Usage: .\scripts\release-gate.ps1 [-Full]
param([switch]$Full)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if ($Full) {
        Write-Host '==> cargo xtask release-gate'
        cargo xtask release-gate
    } else {
        Write-Host '==> cargo xtask local-gate'
        cargo xtask local-gate
    }
    if ($LASTEXITCODE -ne 0) { throw "gate failed ($LASTEXITCODE)" }
    Write-Host 'OK: gate passed'
} finally {
    Pop-Location
}
