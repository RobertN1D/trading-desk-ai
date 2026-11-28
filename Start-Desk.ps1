# Start MT5 Scalp Desk (shadow) — portable pack
# Requires: MT5 logged in + Python sidecar (this script can start it)
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $Root

$cfg = Join-Path $Root "config\desk.toml"
$state = Join-Path $env:LOCALAPPDATA "mt5-scalp-desk"
$sqlite = (Join-Path $state "desk_lean.sqlite3") -replace '\\', '/'
$archive = (Join-Path $state "archive") -replace '\\', '/'

# Prefer bin\, fall back if AV/lock blocks tg-engine.exe name
$exeCandidates = @(
  (Join-Path $Root "bin\tg-engine.exe"),
  (Join-Path $Root "bin\engine.exe"),
  (Join-Path $Root "target\release\tg-engine.exe")
)
$exe = $exeCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $exe) { throw "Missing engine binary — rebuild with cargo build -p tg-engine --release" }
Write-Host "Using engine: $exe"
if (-not (Test-Path $cfg)) { throw "Missing config\desk.toml" }

New-Item -ItemType Directory -Path $state -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $state "archive") -Force | Out-Null

# Patch persist paths for THIS PC
$toml = Get-Content $cfg -Raw
$toml = $toml -replace 'sqlite_path\s*=\s*"[^"]*"', ("sqlite_path = `"{0}`"" -f $sqlite)
$toml = $toml -replace 'archive_dir\s*=\s*"[^"]*"', ("archive_dir = `"{0}`"" -f $archive)
Set-Content -Path $cfg -Value $toml -Encoding UTF8

# Start sidecar if not already up
$sidecarOk = $false
try {
  $h = Invoke-WebRequest "http://127.0.0.1:8765/health" -UseBasicParsing -TimeoutSec 2
  $sidecarOk = $true
  Write-Host "Sidecar already up: $($h.Content)"
} catch {
  Write-Host "Starting Python sidecar..."
  $sideDir = Join-Path $Root "bridge\python_sidecar"
  $py = Get-Command python -ErrorAction SilentlyContinue
  if (-not $py) { $py = Get-Command py -ErrorAction SilentlyContinue }
  if (-not $py) { throw "Python not found. Install Python 3, then: pip install -r bridge\python_sidecar\requirements.txt && pip install MetaTrader5" }
  $sideOut = Join-Path $state "sidecar.log"
  $sideErr = Join-Path $state "sidecar.log.err"
  Start-Process -FilePath $py.Source -ArgumentList "sidecar.py" -WorkingDirectory $sideDir `
    -RedirectStandardOutput $sideOut -RedirectStandardError $sideErr -WindowStyle Hidden | Out-Null
  for ($i = 0; $i -lt 25; $i++) {
    Start-Sleep -Seconds 1
    try {
      $h = Invoke-WebRequest "http://127.0.0.1:8765/health" -UseBasicParsing -TimeoutSec 2
      Write-Host "Sidecar ready: $($h.Content)"
      $sidecarOk = $true
      break
    } catch {}
  }
  if (-not $sidecarOk) {
    Write-Host "WARN: sidecar not healthy yet — check MT5 is open/logged in. Logs: $sideOut / $sideErr"
  }
}

# Stop prior engine if any (bin may be tg-engine.exe or engine.exe).
# Only kill LISTEN holders — never client connections (Cursor/browser → API).
Get-Process tg-engine,engine -ErrorAction SilentlyContinue | Stop-Process -Force
foreach ($port in 8790, 8791) {
  Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue |
    Select-Object -ExpandProperty OwningProcess -Unique |
    Where-Object { $_ -and $_ -ne 0 } |
    ForEach-Object {
      $proc = Get-Process -Id $_ -ErrorAction SilentlyContinue
      if ($proc -and $proc.ProcessName -match '^(tg-engine|engine)$') {
        Stop-Process -Id $_ -Force -ErrorAction SilentlyContinue
      }
    }
}
for ($i = 0; $i -lt 25; $i++) {
  Start-Sleep -Milliseconds 500
  $listen8790 = Get-NetTCPConnection -LocalPort 8790 -State Listen -ErrorAction SilentlyContinue
  $listen8791 = Get-NetTCPConnection -LocalPort 8791 -State Listen -ErrorAction SilentlyContinue
  if (-not $listen8790 -and -not $listen8791) { break }
  Get-Process tg-engine,engine -ErrorAction SilentlyContinue | Stop-Process -Force
}

$out = Join-Path $state "engine.log"
$err = Join-Path $state "engine.log.err"
"" | Set-Content $out
"" | Set-Content $err

# Set $1000 equity for the multi-open experiment (overrides live MT5 equity)
$env:TG_EQUITY = "1000"

$p = Start-Process -FilePath $exe -ArgumentList "`"$cfg`"" -WorkingDirectory $Root `
  -RedirectStandardOutput $out -RedirectStandardError $err -PassThru -WindowStyle Hidden

Start-Sleep -Seconds 4
if ($p.HasExited) {
  Write-Host "Engine exited early. Tail of log:"
  Get-Content $err -Tail 20 -ErrorAction SilentlyContinue
  Get-Content $out -Tail 30 -ErrorAction SilentlyContinue
  throw "tg-engine failed to stay up"
}

Write-Host ""
Write-Host "Desk running  PID=$($p.Id)"
# Prefer bind from desk.toml (8791) with 8790 fallback message
$apiBind = if ($toml -match 'bind\s*=\s*"([^"]+)"') { $Matches[1] } else { "127.0.0.1:8791" }
Write-Host "Dashboard     http://$apiBind/"
Write-Host "State folder  $state"
Write-Host "SHADOW ONLY — no MT5 orders"
Write-Host ""
try { Start-Process "http://$apiBind/" } catch {}
