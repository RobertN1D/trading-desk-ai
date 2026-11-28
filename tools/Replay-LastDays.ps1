# Short-horizon replay — load ticks from last N days and run shadow engine once.
# Writes replay_summary.json with PnL + diagnostics.
#
#   .\tools\Replay-LastDays.ps1
#   .\tools\Replay-LastDays.ps1 -Days 7 -Equity 2000
#   .\tools\Replay-LastDays.ps1 -ArchiveDir "D:\copy\archive"

param(
    [int]$Days = 14,
    [double]$Equity = 1000,
    [string]$ArchiveDir = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $ArchiveDir) {
    $ArchiveDir = Join-Path $env:LOCALAPPDATA "mt5-scalp-desk\archive"
    # Engine treats the literal "archive" as desk.toml persist.archive_dir
    $env:TG_REPLAY = "archive"
} else {
    $env:TG_REPLAY = $ArchiveDir
}
if (-not (Test-Path $ArchiveDir)) {
    Write-Error "archive not found: $ArchiveDir — run the live desk first to collect ticks"
}

$env:TG_REPLAY_DAYS = "$Days"
$env:TG_REPLAY_LOOP = "0"
$env:TG_FAST_REPLAY = "1"
$env:TG_EQUITY = "$Equity"

Write-Host "# Replay Last $Days Days (shadow only)"
Write-Host "archive=$ArchiveDir equity=$Equity fast=1 loop=0"

$bin = Join-Path $root "bin\tg-engine.exe"
$config = Join-Path $root "config\desk.toml"

if (Test-Path $bin) {
    Write-Host "running bin\tg-engine.exe"
    & $bin $config
} else {
    Write-Host "running cargo run -p tg-engine"
    & cargo run -p tg-engine -- $config
}

$code = $LASTEXITCODE
$stateDir = Join-Path $env:LOCALAPPDATA "mt5-scalp-desk"
$summary = Join-Path $stateDir "replay_summary.json"

if (Test-Path $summary) {
    Write-Host ""
    Write-Host "## Replay Summary"
    Get-Content $summary | ConvertFrom-Json | ConvertTo-Json -Depth 10
} else {
    Write-Host "replay_summary.json not found at $summary"
}

exit $code
