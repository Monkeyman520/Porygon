# Platform matrix gate (Plan Verification Contract).
# Usage: .\scripts\platform-matrix.ps1
#
# Runs host-available suites. Real ReFS + machine reboot remain VM release gates
# (format a ReFS volume and set PORYGON_REFS_ROOT; reboot VMs on NTFS/ReFS/ext4/btrfs).
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    Write-Host '==> platform-matrix: volume_fs_type'
    cargo test -p conformance-tests --test volume_fs_type -- --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'volume_fs_type failed' }

    Write-Host '==> platform-matrix: windows_ntfs_refs'
    cargo test -p conformance-tests --test windows_ntfs_refs -- --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'windows_ntfs_refs failed' }

    Write-Host '==> platform-matrix: forced_reboot_matrix'
    cargo test -p conformance-tests --test forced_reboot_matrix -- --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'forced_reboot_matrix failed' }

    Write-Host '==> platform-matrix: linux_ext4_btrfs (host skip on Windows)'
    cargo test -p conformance-tests --test linux_ext4_btrfs
    if ($LASTEXITCODE -ne 0) { throw 'linux_ext4_btrfs failed' }

    Write-Host ''
    Write-Host 'OK: host platform-matrix suites passed'
    Write-Host 'VM release gates still required (Spec §26):'
    Write-Host '  - ReFS volume: format R: as ReFS, set PORYGON_REFS_ROOT=R:\porygon-refs-test, re-run volume_fs_type'
    Write-Host '  - Forced reboot on real NTFS, ReFS, ext4, btrfs (not mock): see docs/unified-tool-runtime-plan.md Verification Contract'
} finally {
    Pop-Location
}
