# Offline brain walk-forward with optional days filter.
# Writes wf_summary.json with PASS/FAIL and key metrics.
#
#   .\tools\Run-WalkForward.ps1
#   .\tools\Run-WalkForward.ps1 -Days 30
#   .\tools\Run-WalkForward.ps1 -Days 14 -Promote
#   .\tools\Run-WalkForward.ps1 -ArchiveDir "D:\copy\archive"

param(
    [int]$Days = 0,
    [switch]$Promote,
    [string]$ArchiveDir = ""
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

$args = @("run", "-p", "tg-persist", "--example", "offline_brain_wf", "--", $copy)
if ($Days -gt 0) {
    $args += @("--days", "$Days")
}
if ($Promote) {
    $args += "--promote"
}

Write-Host "cargo $($args -join ' ')"
& cargo @args
$code = $LASTEXITCODE

$state = Split-Path -Parent $ArchiveDir
$meta = Join-Path $state "brain_checkpoint_active.txt"
if (Test-Path $meta) {
    Write-Host ""
    Write-Host "## Active checkpoint meta"
    Get-Content $meta
}

$wfSummary = Join-Path $state "wf_summary.json"
if (Test-Path $wfSummary) {
    Write-Host ""
    Write-Host "## WF Summary"
    Get-Content $wfSummary | ConvertFrom-Json | ConvertTo-Json -Depth 10
}

Write-Host "work copy left at $work (safe to delete)"
exit $code
