# Counterfactual OPE — learn from skipped phantom paths.
# Runs the counterfactual_ope example for off-policy evaluation.
#
#   .\tools\Run-Counterfactual.ps1
#   .\tools\Run-Counterfactual.ps1 -Days 14
#   .\tools\Run-Counterfactual.ps1 -ArchiveDir "D:\copy\archive"

param(
    [int]$Days = 0,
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

Write-Host "# Counterfactual OPE"
Write-Host "archive=$ArchiveDir"
if ($Days -gt 0) {
    Write-Host "days=$Days (note: add --days support to counterfactual_ope if needed)"
}

$args = @("run", "-p", "tg-persist", "--example", "counterfactual_ope", "--", $ArchiveDir)
if ($Days -gt 0) {
    $args += @("--days", "$Days")
}

Write-Host "cargo $($args -join ' ')"
& cargo @args

exit $LASTEXITCODE
