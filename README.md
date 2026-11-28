# Shadow Desk

**Shadow-only MT5 scalp desk** — Rust engine + Python tick sidecar + local dashboard.

Watches a full multi-symbol book, ranks proposals with AdaptiveBrain, sizes risk/reward with adaptive edge, and records would-have fills with costs. **Never places broker orders by default.** Live mode is rejected at startup.

| | |
|:--|:--|
| Mode | `shadow` (hard default) |
| Lot | Max **0.01** hard cap |
| Opens | Full strategy book — best-of-best across mesh + roster (pair cooloff / heal still apply) |
| Sizing | **Adaptive edge** — variable G/L (not a fixed $2 profit target) |
| Dashboard | http://127.0.0.1:8793/ (bind from `config/desk.toml`) |
| State | `%LOCALAPPDATA%\mt5-scalp-desk\` |

Deep dive: [`docs/SYSTEM_COMPLETE_GUIDE.md`](docs/SYSTEM_COMPLETE_GUIDE.md) · [`docs/SYSTEM_COMPLETE_GUIDE.html`](docs/SYSTEM_COMPLETE_GUIDE.html) · [`docs/DESK_SYSTEM_GUIDE.md`](docs/DESK_SYSTEM_GUIDE.md)

---

## Architecture

```mermaid
flowchart LR
  MT5[MetaTrader 5] --> SC[Python sidecar :8765]
  SC --> ENG[tg-engine]
  Stub[Stub / Replay feed] --> ENG
  ENG --> Scan[Scanner]
  Scan --> Strat[Strategies + mesh]
  Strat --> Brain[AdaptiveBrain rank]
  Brain --> Risk[Risk / exposure / defense]
  Risk --> Exec[ShadowExecution]
  Exec --> Store[Archive + SQLite + checkpoint]
  Store --> UI[Shadow Desk UI :8793]
```

| Piece | Role |
|-------|------|
| `bridge/python_sidecar` | MT5 ticks only (`/health`, `/subscribe`, `/ticks`) — no trade endpoints |
| `tg-scanner` | Spread / confidence / window momentum / σ |
| `tg-strategy` | Named roster + micro-horizon mesh |
| `tg-learn` | AdaptiveBrain — EV gates, heal, pair-scoped cooloff/quarantine, scar recovery |
| `tg-risk` | R≥1, lot≤0.01, daily loss, exposure, defense / halt |
| `tg-exec` | Shadow fills, adaptive G/L geometry, metal exit hygiene, gap-clamped SL |
| `tg-persist` | Lean SQLite + ZSTD archive (ticks / signals / trades) |
| `tg-api` | **Shadow Desk** dashboard + `/api/desk` + `/health` — no order routes |
| `bin/tg-engine.exe` | Prebuilt engine for Windows (no cargo needed day-to-day) |

---

## What it does now

### Full-book best-of-best
Ranks across the watchlist (DXA, metals, majors, oil) — not XAU-only. Diversity caps keep clones from flooding learning (`max_open_positions`, per-symbol / family / side limits).

**Watchlist (no crypto):** `.DXA-`, `XAUUSD`, `XAGUSD`, `EURUSD`, `GBPUSD`, `USDJPY`, `AUDUSD`, `USDCAD`, `USDCHF`, `UKOIL.sp`

### Full strategy book
Hard opens are **not** locked to twin/breakout@45. Continuous mesh + named roster compete via AdaptiveBrain rank → `approve_entry`. Pair-scoped cooloff / symbol quarantine / disabled arms still apply; scar recovery only *lifts* floored metal momentum cells (impulse/breakout/twin), it does not ban the rest of the book.

### AdaptiveBrain
- Scores by calibrated p̂, EV, Hedge cells, regime, exploration
- Entry gates (confidence, EV, score, Brier / calib, loss streak, …)
- **Heal:** pair-scoped cooloff / quarantine (`pair:arm|symbol`) — **not** bare-arm global freezes that once iced an arm book-wide after one symbol’s loss
- Scar recovery lifts floor-smashed metal momentum cells; shallow risk-cap / DOA hygiene cuts update WR/EWMA without stacking hard scars like thesis failures

### Adaptive edge (not a $2 target)
Per-trade **L** (risk) and **G** (reward) come from round-trip cost cover, tape noise, equity %, and confidence (`[adaptive_edge]` in `config/desk.toml`).

| | |
|:--|:--|
| Primary | Adaptive G/L — variable; soft-bank / scale-out are fractions of **G** |
| Legacy | `scalp.target_profit_usd = 2` only when `adaptive_edge.enabled = false` |

### Exit hygiene
- Metal trail / peak-regret / DOA cuts for never-green and giveback paths
- Hard SL fills **gap-clamped** at the stop (not a gapped print past L)
- Soft-bank and optional scale-out vs adaptive **G**

### Honest lab meter
Shadow PnL is a **research meter** (side fills, costs, miss-TP model) — not broker cash. Weekend / idle / flat tape may print **no fills**; that is expected, not a hang.

---

## Quick start (Windows + MT5)

**Needs:** Windows 10/11, MetaTrader 5 **logged into the broker**, Python 3 on PATH.

```powershell
cd path\to\trading-desk-ai
Set-ExecutionPolicy -Scope Process Bypass
.\Setup-Python.ps1
.\Start-Desk.ps1
```

Opens the dashboard at the bind in `config/desk.toml` (default **http://127.0.0.1:8793/**).

```powershell
.\Stop-Desk.ps1
```

`Start-Desk.ps1` starts the sidecar if needed, patches persist paths to this PC’s `%LOCALAPPDATA%\mt5-scalp-desk\`, and launches `bin\tg-engine.exe`.

| Path | Purpose |
|------|---------|
| `bin\tg-engine.exe` | Prebuilt desk |
| `config\desk.toml` | Mode, universe, brain, adaptive edge, API bind |
| `bridge\python_sidecar\` | MT5 tick feed (`:8765`) |
| `%LOCALAPPDATA%\mt5-scalp-desk\` | Brain checkpoint, runtime state, archive, logs |

---

## Defaults (current)

| Knob | Value |
|------|--------|
| Mode | **shadow** |
| Target / edge | **Adaptive edge** — variable G/L from costs / tape / equity / confidence |
| Risk | R≥1; L/G from `[adaptive_edge]`; lot ≤ **0.01** |
| Selection | Continuous mesh → **best-of-best** across the full strategy book |
| Hold | Roughly 35s–6m (config `min_hold` / `max_hold`) |
| Equity lab | Shadow experiment equity via `TG_EQUITY` / `starting_equity_usd` |
| Alerts | Optional `alerts.webhook_url` (empty by default) |

---

## Zero order paths

1. Sidecar exposes only `/health`, `/subscribe`, `/ticks`
2. Engine uses `ShadowExecution` — logs `SHADOW open/close`; never calls MT5 trade APIs
3. HTTP API has no place-order routes
4. `trading_mode = "live"` is **rejected at startup**

---

## Develop / rebuild (optional)

```powershell
cargo check --workspace
cargo test --workspace
cargo build -p tg-engine --release
Copy-Item target\release\tg-engine.exe bin\tg-engine.exe -Force
```

Stub / fast shadow (no MT5):

```bash
TG_CYCLES=80 TG_POLL_MS=50 TG_SHADOW_FAST=1 cargo run -p tg-engine -- config/desk.toml
```

Research helpers (shadow archive only): `tools\Replay-LastDays.ps1`, `tools\Run-WalkForward.ps1`, `tools\Run-Counterfactual.ps1` — see [`START_HERE.md`](START_HERE.md).

---

## Docs

| Doc | Contents |
|-----|----------|
| [`START_HERE.md`](START_HERE.md) | Portable pack runbook |
| [`docs/SYSTEM_COMPLETE_GUIDE.md`](docs/SYSTEM_COMPLETE_GUIDE.md) | Learn / heal / exits / ops |
| [`docs/DESK_SYSTEM_GUIDE.md`](docs/DESK_SYSTEM_GUIDE.md) | Capability overview |
| [`docs/windows-local-run.md`](docs/windows-local-run.md) | Manual sidecar + engine notes |
| [`GET_STARTED.md`](GET_STARTED.md) | Clone → run in four steps |

---

## Non-goals

- No live autotrading, no broker order placement in the default path
- No claim that shadow dollars equal account P&L
- No crypto in the default universe
