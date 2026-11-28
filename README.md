# mt5-scalp-desk

Multi-symbol MT5 scalp desk (**Rust engine** + **Python MT5 sidecar** + **shadow dashboard**).

**Complete system guide (learn / heal / exits / ops):** [`docs/SYSTEM_COMPLETE_GUIDE.md`](docs/SYSTEM_COMPLETE_GUIDE.md) · HTML: [`docs/SYSTEM_COMPLETE_GUIDE.html`](docs/SYSTEM_COMPLETE_GUIDE.html)  
**Capability overview:** [`docs/DESK_SYSTEM_GUIDE.md`](docs/DESK_SYSTEM_GUIDE.md)  
**Research / improvement agenda:** [`docs/RESEARCH_IMPROVEMENT_AGENDA.md`](docs/RESEARCH_IMPROVEMENT_AGENDA.md)

**Default = shadow:** watch ticks, run strategies, pick best-of-best, show would-have trades & $ P/L. **Never** sends orders to MT5. Live mode is hard-gated.

## Locked trading defaults (Robert, 2026-11-08)

| Knob | Value |
|------|--------|
| Mode | **shadow** (default) |
| Target / edge | **Adaptive edge** — per-trade G/L from costs, tape noise, equity %, confidence (variable; not a fixed $2 profit target) |
| Edge filter | Catch any positive edge that clears confidence / spread filters |
| Risk | **Never lose more than winning** — R≥1; L/G from `[adaptive_edge]` (legacy `scalp.target_profit_usd = 2` only if adaptive edge is off) |
| Hold | **1–5 minutes** (tunable) |
| Selection | Continuous multi-strategy → **best-of-best only** |
| Lot | **Max 0.01** hard cap |
| Watchlist | `.DXA-`, `XAUUSD`, `EURUSD`, `GBPUSD`, `XAGUSD`, `USDJPY`, `UKOIL.sp` (no crypto) |
| Dashboard | http://127.0.0.1:8790/ |
| Persist | `%LOCALAPPDATA%/mt5-scalp-desk/` — `brain_checkpoint.json`, `runtime_state.json`, `archive/{ticks,signals,trades}` |

## Crate map

| Crate | Role |
|-------|------|
| `tg-core` | Domain, config (`TradingMode::Shadow`), traits, `ShadowIntent` / blotter types |
| `tg-feed` | `StubFeed` + HTTP `SidecarFeed` (`/ticks` only) |
| `tg-scanner` | Confidence / spread scanner |
| `tg-strategy` | Base roster + micro-horizon mesh (no crypto-thrust) |
| `tg-risk` | R≥1, lot≤0.01, daily loss, `max_risk_per_trade_pct`, kill switch |
| `tg-allocator` | Slot/size only — **AdaptiveBrain owns ranking** |
| `tg-exec` | **`ShadowExecution`** — net PnL after costs; zero broker I/O |
| `tg-persist` | Lean SQLite + ZSTD archive (signals/trades/ticks) |
| `tg-api` | Dashboard + `/api/desk` on **:8790** (no order routes) |
| `tg-engine` | Shadow loop |
| `bridge/python_sidecar` | MetaTrader5 ticks (no order endpoints) |

## Quick start (stub feed — any OS)

```bash
cargo check --workspace
cargo test --workspace
TG_CYCLES=80 TG_POLL_MS=50 TG_SHADOW_FAST=1 cargo run -p tg-engine -- config/desk.toml
# Dashboard: http://127.0.0.1:8790/
```

## Windows beside open MT5 (real ticks, still no orders)

See [`docs/windows-local-run.md`](docs/windows-local-run.md) in Project Context, or:

```powershell
# Terminal A — sidecar
cd bridge\python_sidecar
pip install -r requirements.txt
pip install MetaTrader5
python sidecar.py

# config/desk.toml → bridge.enabled = true, trading_mode = "shadow"

# Terminal B — engine
$env:TG_CYCLES="0"
cargo run -p tg-engine -- config/desk.toml
```

**Dashboard:** http://127.0.0.1:8790/

### Adaptive edge (not a $2 cap)

Per-trade **L** (risk) and **G** (reward) are sized from round-trip cost, tape noise, equity %, and confidence (`[adaptive_edge]` in `config/desk.toml`). SL/TP pads follow those dollar budgets via symbol tick value. Soft-bank / scale-out are fractions of **G**; strong survival can extend TP past initial G so winners are not clipped at $2. Legacy `scalp.target_profit_usd = 2` is only a fallback when `adaptive_edge.enabled = false`.

### Research / replay (shadow only)

```powershell
# OOS scorecard + I1 pre-live gate (never unlocks live by itself)
cargo run -p tg-persist --example research_report -- $env:LOCALAPPDATA\mt5-scalp-desk\archive
cargo run -p tg-persist --example walk_forward -- $env:LOCALAPPDATA\mt5-scalp-desk\archive
# Offline brain WF — hard-only retrain; add --promote only if gates PASS
cargo run -p tg-persist --example offline_brain_wf -- $env:LOCALAPPDATA\mt5-scalp-desk\archive
cargo run -p tg-persist --example exit_search -- $env:LOCALAPPDATA\mt5-scalp-desk\archive

# Moving-tape proof when MT5 is flat (weekend): synthetic StubFeed
$env:TG_REPLAY="1"; $env:TG_CYCLES="40"; $env:TG_API_OPTIONAL="1"
cargo run -p tg-engine -- config/desk.toml

# Flatten drill (shadow force-close once)
$env:TG_FLATTEN_DRILL="1"
```

Alerts append to `%LOCALAPPDATA%/mt5-scalp-desk/alerts.log` (optional `alerts.webhook_url` in `desk.toml`).

## Zero order paths (confirm)

1. Sidecar exposes only `/health`, `/subscribe`, `/ticks`
2. Engine uses `ShadowExecution` — logs `SHADOW open/close`; never calls MT5 trade APIs
3. HTTP API has no place-order routes (`/`, `/api/desk`, `/health` only)
4. `trading_mode = "live"` is rejected at startup

## Explicit non-goals

- No live trading, no auto-unpause spend, no real order placement
- No dumping into existing Python/MT5 repos
