# One-time Python deps for the tick sidecar
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$req = Join-Path $Root "bridge\python_sidecar\requirements.txt"

$py = Get-Command python -ErrorAction SilentlyContinue
if (-not $py) { $py = Get-Command py -ErrorAction SilentlyContinue }
if (-not $py) { throw "Install Python 3 from python.org and re-run this script." }

Write-Host "Using $($py.Source)"
& $py.Source -m pip install --upgrade pip
& $py.Source -m pip install -r $req
Write-Host "Installing MetaTrader5 (Windows + MT5 terminal required for live ticks)..."
& $py.Source -m pip install MetaTrader5
Write-Host ""
Write-Host "OK. Open MetaTrader 5, log in, then run .\Start-Desk.ps1"
