# MT5 Scalp Desk — Portable Pack

Clean copy: **source + docs + prebuilt `bin\tg-engine.exe`**. No Rust `target/` trash.

**Shadow only — never places MT5 orders.**

## On a new Windows PC

### 1. Prerequisites
- Windows 10/11
- [MetaTrader 5](https://www.metatrader5.com/) installed and **logged into your broker**
- [Python 3](https://www.python.org/downloads/) (check “Add to PATH”)
- Optional: [VC++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist) if the exe won’t start

### 2. One-time setup
```powershell
cd path\to\mt5-scalp-desk-portable
Set-ExecutionPolicy -Scope Process Bypass
.\Setup-Python.ps1
```

### 3. Start
```powershell
.\Start-Desk.ps1
```
Opens http://127.0.0.1:8791/ (port in `config\desk.toml`)

### 4. Stop
```powershell
.\Stop-Desk.ps1
```

## What’s included
| Path | Purpose |
|------|---------|
| `bin\tg-engine.exe` | Prebuilt desk (no cargo needed day-to-day) |
| `bridge\python_sidecar\` | MT5 tick feed (`:8765`) |
| `config\desk.toml` | Settings (paths auto-patched on start) |
| `docs\` | Full system guide (MD + HTML) |
| `crates\` | Source (rebuild if you change code) |

## State on the new PC
Runtime data goes to `%LOCALAPPDATA%\mt5-scalp-desk\` (ticks archive, brain, blotter) — **not** inside this zip.

## Rebuild from source (optional)
```powershell
cargo build -p tg-engine --release
Copy-Item target\release\tg-engine.exe bin\tg-engine.exe -Force
```

## Short backtests (~2 weeks, not years)

Uses **your** live archive ticks (same costs/side-fills as shadow). Still no MT5 orders.

```powershell
# A) Full desk replay of last 14 days → %LOCALAPPDATA%\mt5-scalp-desk\replay_summary.json
.\tools\Replay-LastDays.ps1 -Days 14 -Equity 1000

# B) Walk-forward on hard fills (promotion gates). Add -Promote only after PASS.
.\tools\Run-WalkForward.ps1 -Days 14
# .\tools\Run-WalkForward.ps1 -Days 14 -Promote

# C) Counterfactual exits (actual vs would-have)
.\tools\Run-Counterfactual.ps1 -Days 14
```

Live multi-open is diversity-capped (`max_open_positions=12`, ≤2/symbol, 1 per symbol+side, no opposite-side hedge, mesh ≤1/symbol, horizons ≥45s) so clones don’t spam learning.

## Docs
Open `docs\SYSTEM_COMPLETE_GUIDE.html` in a browser.
