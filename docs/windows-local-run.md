# Windows local run — shadow beside open MT5

**Shadow only.** The engine watches ticks, runs all strategies, picks **best-of-best**, and shows **would-have** entries/exits/$ P/L on a local dashboard. It does **not** send any trade requests to MT5.

## What you get

| Piece | Role |
|-------|------|
| MetaTrader 5 | Open, logged into **demo** (or any account — we never order) |
| Python sidecar | Reads ticks via `MetaTrader5` → `http://127.0.0.1:8765/ticks` |
| Rust `tg-engine` | Scan → strategies → best-of-best → **shadow blotter** |
| Dashboard | `http://127.0.0.1:8788/` — ticks, scores, winner, shadow P/L |

## Prerequisites

- Windows PC with MT5 open
- [Rust](https://rustup.rs/) (`cargo --version`)
- Python 3.10+

## 1. Get the code

Unpack `artifacts/mt5-scalp-desk-scaffold.tgz` from Project Context, or use `/agent/mt5-scalp-desk` if already checked out.

```powershell
cd path\to\mt5-scalp-desk
```

## 2. Start the sidecar (ticks only)

```powershell
cd bridge\python_sidecar
pip install -r requirements.txt
pip install MetaTrader5
python sidecar.py
```

Confirm: open http://127.0.0.1:8765/health — expect `"mt5_connected": true` when MT5 is up.  
If MetaTrader5 import fails, sidecar stays in stub mode with a clear `error` string (still **no orders**).

There are **no** `/order` / `/trade` endpoints on the sidecar.

## 3. Enable bridge + shadow in config

`config/desk.toml`:

```toml
[mode]
trading_mode = "shadow"

[bridge]
enabled = true
sidecar_url = "http://127.0.0.1:8765"
```

Keep `max_lot_size = 0.01`, `pick_best_of_best = true`, and `[adaptive_edge] enabled = true` (primary sizing). Legacy `scalp.target_profit_usd = 2.0` is only the fallback when adaptive edge is off.

## 4. Run the engine + open the dashboard

```powershell
cd path\to\mt5-scalp-desk
cargo check --workspace
$env:TG_CYCLES="0"          # 0 = run until Ctrl+C
$env:TG_POLL_MS="500"       # optional poll interval
cargo run -p tg-engine -- config/desk.toml
```

**Dashboard:** http://127.0.0.1:8788/  
Also: `/health`, `/api/desk` (JSON), `/dashboard`.

Without the sidecar (`bridge.enabled = false`), the engine uses a **stub feed** so you can still exercise the dashboard on any OS.

## 5. Safety checklist (zero order paths)

- [ ] `trading_mode = "shadow"`
- [ ] Sidecar has **no** order endpoints
- [ ] Engine uses `ShadowExecution` only (would-have fills from ticks)
- [ ] API has **no** place-order routes
- [ ] `live` mode remains hard-gated in config
- [ ] Lot cap `0.01` still enforced on shadow intents

## Working signs

- Dashboard ticks update from your Market Watch symbols
- Strategy scores refresh; at most **one** best-of-best winner highlighted
- Shadow blotter fills with would-have entries/exits and running $ P/L
- Engine logs contain `SHADOW open` / `SHADOW close` and `NO ORDERS`
- MT5 Toolkit / Trade tab shows **no** new orders from this stack

## Stub-only smoke (no MT5)

```powershell
# bridge.enabled = false in desk.toml
$env:TG_CYCLES="80"
$env:TG_POLL_MS="50"
$env:TG_SHADOW_FAST="1"   # short shadow holds so TP/time-stop can fire in a smoke run
cargo run -p tg-engine -- config/desk.toml
```

Expect symbol-aware stub mids (BTC ≈ 95k, XAU ≈ 2650, EUR ≈ 1.08), rotating winners, and `SHADOW close` lines. Dashboard still at http://127.0.0.1:8787/ while the process runs.

SQLite lives at `target/desk.sqlite3` (not Desktop `data/`) so OneDrive/sync locks do not break WAL writes.
