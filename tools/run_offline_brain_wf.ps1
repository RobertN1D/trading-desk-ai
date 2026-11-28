# Repeatable offline AdaptiveBrain walk-forward (hard fills only).
# Copies the live archive so a bad job cannot corrupt desk state, then runs
# purged rolling WF + promotion gates. Pass -Promote only after reviewing PASS.
#
#   .\tools\run_offline_brain_wf.ps1
#   .\tools\run_offline_brain_wf.ps1 -Promote
#   .\tools\run_offline_brain_wf.ps1 -ArchiveDir "D:\copy\archive"

param(
    [string]$ArchiveDir = "",
    [switch]$Promote
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $ArchiveDir) {
    $ArchiveDir = Join-Path $env:LOCALAPPDATA "mt5-scalp-desk\archive"
}
if (-not (Test-Path $ArchiveDir)) {
    Write-Error "archive not found: $ArchiveDir"
}

$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$work = Join-Path $env:TEMP "mt5-scalp-desk-wf-$stamp"
$copy = Join-Path $work "archive"
New-Item -ItemType Directory -Path $copy -Force | Out-Null
Write-Host "copying archive -> $copy"
Copy-Item -Path (Join-Path $ArchiveDir "*") -Destination $copy -Recurse -Force

$args = @("--offline", "--", $copy)
if ($Promote) { $args = @("--offline", "--", $copy, "--promote") }

Write-Host "cargo run -p tg-persist --example offline_brain_wf $($args -join ' ')"
& cargo run -p tg-persist --example offline_brain_wf @args
$code = $LASTEXITCODE

$state = Split-Path -Parent $ArchiveDir
$meta = Join-Path $state "brain_checkpoint_active.txt"
if (Test-Path $meta) {
    Write-Host "active checkpoint meta:"
    Get-Content $meta
}

Write-Host "work copy left at $work (safe to delete)"
exit $code
