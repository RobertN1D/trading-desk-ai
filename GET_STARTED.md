# Get Started

Shadow Desk is a **shadow-only** MT5 scalp desk (Rust engine + Python tick sidecar + dashboard).  
It watches the book and scores would-have trades — **it never places broker orders**.

## Windows + logged-in MT5

1. Clone this repo
2. `.\Setup-Python.ps1`
3. `.\Start-Desk.ps1`
4. Open http://127.0.0.1:8793/

## What’s in the box

| Path | Purpose |
|------|---------|
| `bin\tg-engine.exe` | Prebuilt desk (no Rust required day-to-day) |
| `bridge\python_sidecar\` | MT5 tick feed |
| `config\desk.toml` | Settings (`Start-Desk.ps1` patches local paths) |
| `START_HERE.md` | Portable pack walkthrough |
| `docs\` | Full system guides |

Runtime state lives in `%LOCALAPPDATA%\mt5-scalp-desk\` on your machine — not in the repo.
