# MT5 Scalp Desk — Full System Guide

> **Newer complete narrative (heal, soft≠hard lessons, exits, runbook):**  
> [`SYSTEM_COMPLETE_GUIDE.md`](./SYSTEM_COMPLETE_GUIDE.md) · [`SYSTEM_COMPLETE_GUIDE.html`](./SYSTEM_COMPLETE_GUIDE.html)

**What this is:** a shadow-only, multi-symbol scalping research and learning desk. A Rust engine watches ticks (from MT5 via a Python sidecar, or from synthetic/replay feeds), runs a roster of strategies plus a micro-horizon mesh, ranks every proposal with a learning organism (**AdaptiveBrain**), may open **at most one** hypothetical shadow position, manages exits with adaptive targets/costs/fills, and persists everything for offline research.

**What this is not:** a live autotrader. By default and by design it **never places MT5 orders**. Live mode is rejected at startup. Demo submit is behind an explicit flag and still does not talk to the broker for fills in the current path.

**Dashboard:** [http://127.0.0.1:8790/](http://127.0.0.1:8790/)  
**Config:** `config/desk.toml`  
**State / archive:** `%LOCALAPPDATA%/mt5-scalp-desk/` (`brain_checkpoint.json`, `runtime_state.json`, `archive/{ticks,signals,trades}`, lean SQLite)

---

## 1. North star

1. Get **honest** shadow fills (costs, miss-TP, latency, exposure).
2. Prove **net** expectancy out-of-sample after costs.
3. Only then talk about demo / tiny live (I1 gate — never unlocks live by itself).

Idle is the default. Capital (even shadow capital) moves only when near-sure entry gates clear.

---

## 2. Architecture (crate map)

| Crate | What it does |
|-------|----------------|
| **tg-core** | Domain types (`Tick`, `Opportunity`, `Signal`, `ShadowTrade`, …), `DeskConfig`, adaptive edge math, costs / symbol specs, traits |
| **tg-feed** | `SidecarFeed` (HTTP ticks from Python), `StubFeed` (synthetic moving tape), `ReplayFeed` (archive frames) |
| **tg-scanner** | Relative-spread + confidence opportunity scanner; exchange-time momentum window + σ per √second for adaptive floors |
| **tg-strategy** | Named scalp roster + **MicroHorizonMesh** (families × short horizons) |
| **tg-learn** | **AdaptiveBrain** — Hedge cells, Bayes, meta-η, UCB, regime, Kelly, phantoms, soft batch, approve_entry, quarantine, would-have |
| **tg-allocator** | Slot / size only — **does not rank**; brain owns best-of-best |
| **tg-risk** | R≥1, lot≤0.01, daily loss %, equity-aware risk, exposure groups, defense / halt |
| **tg-exec** | **ShadowExecution** — open/close, adaptive G/L geometry, soft-bank, scale-out, fill model, path-vol survive, net PnL after costs |
| **tg-persist** | Lean SQLite (intents, equity snaps, kill events, shadow rows) + **ZSTD compact archive** (all signals / trades / ticks) |
| **tg-api** | Shadow dashboard + `/api/desk` + `/health` on `:8790` (no order routes) |
| **tg-engine** | Main poll loop: feed → scan → strategies/mesh → rank → risk → shadow exec → archive → UI |
| **bridge/python_sidecar** | MetaTrader5 tick bridge (`/health`, `/subscribe`, `/ticks` only — no trade endpoints) |

```
MT5 ──► Python sidecar :8765 ──► SidecarFeed ──► tg-engine
                                      │
StubFeed / ReplayFeed (TG_REPLAY) ────┤
                                      ▼
              Scanner → Strategies + Mesh → AdaptiveBrain rank
                                      │
                    approve_entry + DeskRisk + exposure/defense
                                      │
                         ShadowExecution (costs, fills, exits)
                                      │
              Archive (ZSTD) + SQLite + checkpoint + dashboard :8790
```

---

## 3. Watchlist & modes

### Symbols (no crypto)

`.DXA-`, `XAUUSD`, `EURUSD`, `GBPUSD`, `XAGUSD`, `USDJPY`, `UKOIL.sp`

### Trading modes

| Mode | Behavior |
|------|----------|
| **shadow** (default) | Full learning + would-have blotter; **zero** MT5 orders |
| **demo / paper** | Still no live; `allow_demo_submit` stays false unless you flip it |
| **live** | **Rejected at startup** |

Hard gates: `require_live_confirmation`, lot cap `0.01`, `min_reward_risk ≥ 1`, daily loss % halt.

---

## 4. What runs every poll cycle

1. **Ticks** — pull from sidecar / stub / replay; optionally build M1 bars; check **latency** (`ts_exch` vs local; stale → idle `stale_feed`).
2. **Scan** — `ConfidenceScanner::scan_stateful` emits opportunities with mid, rel spread, poll mom, **window mom** (`momentum_secs`, ~8s), and **`sigma_per_sec`**.
3. **Strategies** — each roster strategy may emit on an opp (MidBook σ-adaptive floors where applicable).
4. **Micro-horizon mesh** — same symbol scored across families × horizons (5s…180s) → many arms per symbol.
5. **Funnel telemetry** — opps → strategy emits → mesh emits → ranked → idle reason.
6. **AdaptiveBrain.rank_signals** — EV, calibrated p̂, Brier penalty, Hedge weight, regime, UCB explore → learned score.
7. **Best-of-best** — optionally truncate to rank #1; exceptional switch may flatten+replace if challenger is near-certain better.
8. **approve_entry** — confidence, calibrated p̂, EV, score, tape family rules, Brier, **hard-fill calib quarantine**, loss streak, uncertain-p width, meta-label buckets, disabled arms.
9. **Risk / exposure / defense** — lot, R, daily loss, metals/FX/DXY caps, defense score bump / halt.
10. **Shadow open/manage/close** — costs, fill model, adaptive G/L, soft-bank, scale-out, path-vol survive, would-have tracks.
11. **Learn** — hard close updates Bayes; soft batch + phantoms update Hedge (not hard calibration authority).
12. **Persist** — enriched signals (mid/mom/spread/selected/calibrated_p), trades (gross/costs/net), ticks; checkpoint + runtime resume.

---

## 5. Adaptive edge (not a $2 cap)

Fixed `$2` target / max-loss is **legacy fallback** only (`scalp.target_profit_usd` when `adaptive_edge.enabled = false`).

With adaptive edge on:

| Idea | Meaning |
|------|---------|
| **L (risk)** | From round-trip cost cover, tape noise (σ), and equity % — clamped to `[min_risk_usd, max_risk_usd]` |
| **G (reward)** | `L × R` with R in `[reward_risk_base, reward_risk_max]` |
| **Geometry** | SL/TP pads from dollar budgets via symbol tick value / contract specs |
| **Soft bank** | Bank early near `soft_bank_frac × G` |
| **Scale-out** | Optional ½ at `scale_out_frac × G`; runner continues |
| **Expand** | If path survival is high (`expand_on_survive`), TP can extend so winners are not clipped at a fixed dollar |

Config section: `[adaptive_edge]` in `desk.toml`.

---

## 6. Strategy roster (named arms)

Base professional set (display order):

| Strategy | Intent (short) |
|----------|----------------|
| `impulse-m1` | Follow short upthrusts; window mom + σ-adaptive floor |
| `mean-revert-scalp` | Fade extensions over the scanner window |
| `micro-breakout` | Tight spread + momentum spike |
| `spread-compress` | Enter when relative spread compresses vs recent average |
| `range-fade` | Fade micro-range edges (MidBook window mom) |
| `momentum-burst` | Multi-tick directional streak + adaptive floor |
| `vol-squeeze` | Compression then directional release |
| `twin-tick` | Short same-direction twin moves |
| `liquidity-poke` | Probe thin / poke-style setups |
| `session-drift` | Session-scale drift bias (enriched by bars when present) |
| `metal-pulse` | Metals-specific pulse / noise handling |
| `heartbeat` | Living average beat per symbol; proper high → fade against direction; proper low → restore with direction; near-average = normal pulse (not “flat”) |
| `fx-pair-sync` | Cross FX agreement feature |
| `pairs-spread-mr` | Relative pairs mean-reversion |

Each emit goes through shared `emit()` → adaptive G/L (or legacy), confidence gates, R≥1.

### Micro-horizon mesh

When `brain.micro_horizons_enable = true`, every opportunity is also scored by families:

`mh-impulse`, `mh-fade`, `mh-breakout`, `mh-squeeze`, `mh-burst`, `mh-twin`

× horizons (default): `5, 10, 15, 30, 45, 60, 90, 120, 180` seconds.

Arms are named like `mh-fade@30s`. Rust scores the whole mesh every poll (typically ~50+ arms per symbol). Mesh uses MidBook time-window mom + **σ-adaptive floors** (quiet tape relaxes toward 0.6×base; noisy tape tightens to 1.8× — never invents edge on flat tape).

---

## 7. AdaptiveBrain (learning organism)

What it offers:

| Capability | Role |
|------------|------|
| **Pair / strategy / symbol cells** | Hedge weights, EWMA PnL/EV, Bayes win rate from **hard** fills |
| **Soft batch + phantoms** | Learn from proposals that did not open; **must not** alone open the door or quarantine |
| **Calibrated p̂** | Blend path survival + Bayes + confidence; Brier distrusts path when calibration is poor |
| **`tape_mom`** | Prefers `momentum_secs` over poll delta for survive / rank / entry / archive |
| **Meta-η** | Faster Hedge when surprise rises; anneals when stable |
| **UCB exploration** | Mild explore bonus capped in config |
| **Regime** | Quiet / trend / chop family reweight (when enabled) |
| **Fractional Kelly** | Size hint (still lot ≤ 0.01) |
| **approve_entry** | Near-sure gate: conf, p̂, EV, score, Brier, **hard calib quarantine**, HC loss streak, uncertain-p, meta-label buckets, disabled arms |
| **Exceptional switch** | Flatten+replace only if challenger clears high bars |
| **Would-have / regret** | Soft teaching from counterfactual paths after close |
| **Checkpoint warm-start** | `brain_checkpoint.json` resumes cells, idle hist, soft/hard counts |
| **Soft damp** | When hard fills are scarce, soft learning strength is reduced |

**Authority rule:** Bayes / hard Brier / hard calib_err drive entry quarantine. Soft phantoms teach Hedge only.

---

## 8. Execution realism (shadow)

| Feature | What it does |
|---------|----------------|
| **Costs** | Round-trip spread (and optional commission/slip) → **net** PnL; blotter + brain use net when costs charged |
| **Fill model** | TP can miss by N ticks; widen-spread reject; optional open reject prob |
| **Latency gate** | Skip entries when exchange lag > `latency.max_lag_ms` |
| **Path-vol survive** | Once enough mids, blend logistic survive with vol/spread barrier estimate |
| **Adaptive exits** | Soft bank, giveback, trail-style manages tied to adaptive G |
| **Scale-out** | Half bank at fraction of G; runner continues; parent id tagged in `exit_reason` |
| **Would-have tracks** | After close, keep asking “if we held…” for regret learning |

---

## 9. Risk, exposure, defense

| Layer | Offers |
|-------|--------|
| **DeskRisk** | R≥1, lot≤0.01, `max_risk_per_trade_pct`, daily loss %, kill-switch flatten flag |
| **Exposure** | Max metals, max correlated FX, block DXY-vs-FX conflicts |
| **Defense** | After loss streak or DD%: raise entry score floor; deeper DD → halt |
| **Resume safety** | Process boot resets **today** PnL counters to 0 so prior-session drawdown cannot false-trip daily loss |

Concurrency is multi-open (`max_open_positions` in `desk.toml`) with symbol/side diversity caps so clones don’t dominate learning.

---

## 10. Persistence & archive

### Lean SQLite

Rare rows only: order intents, equity snapshots, kill events, lean shadow trade index. Not the firehose.

### Compact ZSTD archive (`archive/`)

| Stream | Contents |
|--------|----------|
| **signals/** | Every proposal: geometry, confidence, mid/mom/rel_spread, **selected**, **calibrated_p** (v3 dual-read v1/v2) |
| **trades/** | Closes with would-have/regret; **gross / costs / net** (v2 dual-read legacy) |
| **ticks/** | Bid/ask polls for offline mom / path grading |

Corrupt parts are **skipped** with a warning so one bad file cannot kill research or warm-start.

### Runtime resume

`runtime_state.json` restores open shadow position, closed blotter slice, would-have tracks. Brain checkpoint restores learning cells separately.

---

## 11. Dashboard & API

- **UI:** race ladder (best-of-best field), funnel (opps → strategy/mesh → ranked), idle histogram, warm-brain badge, archive footer, defense state, latency, soft/hard equation counts.
- **HTTP:** `GET /`, `GET /api/desk`, `GET /health` only — **no place-order routes**.

---

## 12. Research & ops tooling

Run from repo root (PowerShell examples):

```powershell
$arch = "$env:LOCALAPPDATA\mt5-scalp-desk\archive"

# Daily scorecard + I1 pre-live gate (PASS never unlocks live)
cargo run -p tg-persist --example research_report -- $arch

# Purged rolling offline brain WF (hard fills only) → gated versioned checkpoint
cargo run -p tg-persist --example offline_brain_wf -- $arch
# Safer cadence (copies archive first):  .\tools\run_offline_brain_wf.ps1
# Promote only after PASS:               .\tools\run_offline_brain_wf.ps1 -Promote

# Ranking ablations on joined hard fills (conf / p̂ / EV / state / explore)
cargo run -p tg-persist --example ranking_ablation -- $arch

# Purged 70/30 walk-forward; OOS-only arm promote/demote
cargo run -p tg-persist --example walk_forward -- $arch

# A1: |mom| percentiles vs σ-adaptive floors (anti-overfit guidance)
cargo run -p tg-persist --example mom_floor_report -- $arch

# Offline exit knob search on archived paths
cargo run -p tg-persist --example exit_search -- $arch

# Counterfactual / OPE-style experiments
cargo run -p tg-persist --example counterfactual_ope -- $arch

# Tick backfill helper
cargo run -p tg-persist --example tick_backfill -- …

# Parquet export for notebooks
cargo run -p tg-persist --example export_parquet -- …
```

### I1 pre-live gate (research_report)

Fails unless (among other checks): enough closed shadow trades, **sum net > 0**, bounded max DD, WR not catastrophic, and ECE on **joined hard fills** not terrible. Soft-eq cosplay cannot PASS.

### Replay / drills

| Env | Effect |
|-----|--------|
| `TG_REPLAY=1` | Synthetic moving StubFeed (proves funnel when MT5 is flat/weekend) |
| `TG_REPLAY=<archive>` | Deterministic archive tick frames |
| `TG_FLATTEN_DRILL=1` | One shadow force-flatten + audit |
| `TG_EQUITY` | Override starting equity |
| `TG_CYCLES` / `TG_POLL_MS` | Loop length / poll speed |
| `TG_API_OPTIONAL=1` | Allow API bind failures in short replay runs |

Alerts append to `%LOCALAPPDATA%/mt5-scalp-desk/alerts.log` (optional webhook).

---

## 13. A1 funnel intelligence (anti-overfit)

- Scanner and strategies prefer **time-window momentum**, not fragile ~500ms poll deltas.
- **σ-adaptive floors** clamp to `[0.6, 1.8]×` symbol-scaled base — quiet tape relaxes; noisy tape tightens; flat tape still emits **0** (correct).
- Funnel splits **strategy_emits** vs **mesh_emits**.
- Offline `mom_floor_report` shows pass rates — **do not** lower base floors just to force weekend fills.
- Moving-tape proof: `TG_REPLAY=1` → large `funnel_signals` when the tape actually moves.

---

## 14. Safety & non-goals

**Guarantees / practices**

- Shadow-only default; live rejected.
- Sidecar has no order endpoints.
- Engine uses `ShadowExecution` only for the blotter path.
- API has no order routes.
- Soft learning cannot quarantine or open alone.
- Promotion / I1 uses **cost-aware net** and OOS discipline.

**Explicit non-goals**

- Live MT5 orders before I1 multi-day OOS proof.
- Raising concurrency (D2) before single-slot net edge.
- Rewriting the brain from scratch while the fill pipeline is the bottleneck.
- Treating soft equation count as “the desk is profitable.”
- Crypto symbols / multi-hour swing stack as primary product.

---

## 15. How to run (quick)

### Stub (any OS)

```bash
cargo test --workspace
cargo run -p tg-engine -- config/desk.toml
# Dashboard http://127.0.0.1:8790/
```

### Windows + open MT5 (real ticks, still no orders)

1. Start `bridge/python_sidecar/sidecar.py` (MetaTrader5 installed, terminal logged in).
2. `config/desk.toml` → `bridge.enabled = true`, `trading_mode = "shadow"`.
3. Run `tg-engine` with `config/desk.toml`.
4. Prefer a **detached** process on Windows (paths with spaces must be quoted) so the desk does not die with the shell.

See also: `docs/windows-local-run.md`, `docs/EXCEPTIONAL_DESK_ROADMAP.md`, **[`docs/RESEARCH_IMPROVEMENT_AGENDA.md`](RESEARCH_IMPROVEMENT_AGENDA.md)** (fills/costs/OOS measurement backlog), math docs under `docs/*MATH*.md` and `docs/PROBABILITIES_BEST_OF_BEST.md`.

---

## 16. What “exceptional” means for *this* desk

All of the following must be true before claiming next-level readiness:

1. Funnel regularly produces **ranked** candidates on live moving tape (not eternal quiet_tape alone).
2. Shadow **net** expectancy after costs > 0 on walk-forward / multi-day windows.
3. Calibration (Brier/ECE) monitored; overconfident arms quarantined.
4. Costs, fills, latency, exposure, and defense behave like a desk — not a single lottery ticket.
5. Demo/live ladder only after I1-style gates pass repeatedly — still with hard notional caps.

Until then: this system is a **learning lab with an honest shadow blotter**, not a money printer.

---

*Generated from the current tree (adaptive edge, A1 σ floors, archive v3 signals / v2 trades, hard-fill quarantine, research/I1 tooling, shadow-only gates). Update this file when major capabilities ship.*
