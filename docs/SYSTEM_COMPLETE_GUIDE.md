# MT5 Scalp Desk — Complete System Guide

**Audience:** operators, researchers, and future-you who need *everything* in one place: how the desk runs, how it learns, how it heals, how exits work, what is hard vs soft, and what is deliberately *not* live trading.

**Companion docs (deeper math / agenda):**

| Doc | Focus |
|-----|--------|
| [`DESK_SYSTEM_GUIDE.md`](./DESK_SYSTEM_GUIDE.md) | Earlier full capability overview |
| [`PROBABILITIES_BEST_OF_BEST.md`](./PROBABILITIES_BEST_OF_BEST.md) | Calibration, selection, PBO |
| [`LEARNING_META_LEARNING_MATH.md`](./LEARNING_META_LEARNING_MATH.md) | Hedge, Bayes, meta-η theory |
| [`TRADING_STRATEGIES_FULL_MATH.md`](./TRADING_STRATEGIES_FULL_MATH.md) | Strategy math encyclopedia |
| [`RESEARCH_IMPROVEMENT_AGENDA.md`](./RESEARCH_IMPROVEMENT_AGENDA.md) | Measurement / OOS backlog |
| [`windows-local-run.md`](./windows-local-run.md) | Windows + MT5 sidecar ops |
| **This file + HTML twin** | End-to-end narrative including **heal / self-improve** |

**HTML twin:** open [`SYSTEM_COMPLETE_GUIDE.html`](./SYSTEM_COMPLETE_GUIDE.html) in a browser for a navigable, styled copy of this guide.

**Dashboard:** http://127.0.0.1:8790/  
**Config:** `config/desk.toml`  
**State:** `%LOCALAPPDATA%\mt5-scalp-desk\`

---

## Table of contents

1. [What this system is (and is not)](#1-what-this-system-is-and-is-not)
2. [North star & safety invariants](#2-north-star--safety-invariants)
3. [Architecture & crate map](#3-architecture--crate-map)
4. [Data plane: ticks, sidecar, latency](#4-data-plane-ticks-sidecar-latency)
5. [One poll cycle, step by step](#5-one-poll-cycle-step-by-step)
6. [Scanner & opportunities](#6-scanner--opportunities)
7. [Strategies & micro-horizon mesh](#7-strategies--micro-horizon-mesh)
8. [Adaptive edge (G/L sizing)](#8-adaptive-edge-gl-sizing)
9. [AdaptiveBrain — how it learns](#9-adaptivebrain--how-it-learns)
10. [Hard vs soft authority (critical)](#10-hard-vs-soft-authority-critical)
11. [Ranking, best-of-best, challenger](#11-ranking-best-of-best-challenger)
12. [Entry gates (`approve_entry`)](#12-entry-gates-approve_entry)
13. [Risk, exposure, defense](#13-risk-exposure-defense)
14. [Shadow execution & exits](#14-shadow-execution--exits)
15. [Would-have / regret (OPE)](#15-would-have--regret-ope)
16. [Self-heal & self-improve](#16-self-heal--self-improve)
17. [Heartbeat strategy](#17-heartbeat-strategy)
18. [Persistence, checkpoint, resume](#18-persistence-checkpoint-resume)
19. [Dashboard & API](#19-dashboard--api)
20. [Research & offline tools](#20-research--offline-tools)
21. [Config knobs (current defaults)](#21-config-knobs-current-defaults)
22. [Operational runbook](#22-operational-runbook)
23. [Lessons learned (session evidence)](#23-lessons-learned-session-evidence)
24. [Glossary](#24-glossary)

---

## 1. What this system is (and is not)

### Is

A **shadow-only multi-symbol scalp research desk**:

- Watches real (or synthetic) ticks.
- Runs a **named strategy roster** plus a **micro-horizon mesh** (many short-horizon arms).
- Ranks every proposal with a learning organism called **AdaptiveBrain**.
- May open **at most one** hypothetical shadow position.
- Manages exits with adaptive dollar targets, costs, fill realism, and path survival.
- Learns from hard closes (Bayes authority) and soft phantoms (Hedge teaching only).
- **Heals itself** when stuck (meta-label freeze, death spirals, exit mismatch, calib rot).
- Persists firehose archives + checkpoints for offline research.

### Is not

- A live autotrader. **No MT5 orders** on the default path.
- A guarantee of profit. Markets are non-stationary; edges decay.
- A system where “soft equations learned” means “ready for live.” Soft count can explode while hard fills lose money.

---

## 2. North star & safety invariants

1. Get **honest** shadow fills (spread costs, miss-TP, latency, exposure).
2. Prove **net** expectancy out-of-sample after costs.
3. Only then discuss demo / tiny live — and even then **I1 gates never unlock live by themselves**.

**Invariants:**

| Rule | Why |
|------|-----|
| `trading_mode = "shadow"` default | No broker I/O |
| Live mode rejected at startup | Hard lock |
| Sidecar has only `/health`, `/subscribe`, `/ticks` | No order surface |
| API has no place-order routes | Dashboard is read-only |
| Max lot `0.01` | Notional cap |
| R ≥ 1 | Never risk more than reward budget |
| One open max | Concurrency deferred until OOS edge |
| Soft ≠ hard | Phantoms cannot alone quarantine or open |

Idle is the default. Shadow capital moves only when near-sure **entry gates** clear.

---

## 3. Architecture & crate map

```
MT5 (terminal logged in)
   │
   ▼
Python sidecar :8765  ── /health /subscribe /ticks ──► SidecarFeed
                                                      │
StubFeed / ReplayFeed (TG_REPLAY) ────────────────────┤
                                                      ▼
                                               tg-engine (poll loop)
                                                      │
         ┌──────────────┬──────────────┬──────────────┼──────────────┐
         ▼              ▼              ▼              ▼              ▼
     tg-scanner    tg-strategy    tg-learn      tg-risk/exp     tg-exec
     (opps)        + mesh         AdaptiveBrain  defense        ShadowExecution
                                                      │
                              ┌───────────────────────┼───────────────────────┐
                              ▼                       ▼                       ▼
                         tg-persist              checkpoint              tg-api :8790
                         archive+SQLite          + runtime               dashboard
```

| Crate | Role |
|-------|------|
| **tg-core** | Domain types, `DeskConfig`, adaptive edge math, costs, symbol specs |
| **tg-feed** | Sidecar / stub / replay tick sources |
| **tg-scanner** | Rel-spread + confidence opportunities; window mom + σ |
| **tg-strategy** | Named roster + `MicroHorizonMesh` |
| **tg-learn** | AdaptiveBrain: Hedge, Bayes, meta-η, UCB, regime, Kelly, phantoms, **heal** |
| **tg-allocator** | Slot/size only — **does not rank** |
| **tg-risk** | R, lot, daily loss, exposure, defense/halt |
| **tg-exec** | Shadow book, exits, costs, fill model, would-have tracks |
| **tg-persist** | Lean SQLite + ZSTD archive streams |
| **tg-api** | HTML dashboard + `/api/desk` + `/health` |
| **tg-engine** | Orchestrates the poll loop |
| **bridge/python_sidecar** | MetaTrader5 tick bridge |

---

## 4. Data plane: ticks, sidecar, latency

### Sidecar

- Process: `bridge/python_sidecar/sidecar.py`
- Port: `127.0.0.1:8765`
- When MT5 is up: `"mode":"mt5","mt5_connected":true`
- Watchlist subscribed from `config/desk.toml` `[universe].symbols`

### Latency / freshness (important)

Exchange timestamps can be **ahead** of local (broker clock) or one symbol can lag badly (historically `.DXA-` ~20+ minutes).

**Policy (current engine):**

- Compute lag per tick: `max(0, ts_local − ts_exch)`.
- If lag ≤ `latency.max_lag_ms` (2500) **or** lag ≥ 1 hour (treat as clock skew), tick is **fresh**.
- **Drop only stale symbols** from the scanner snapshot.
- Whole-feed idle `stale_feed` only if *every* tick fails freshness.

This fixed a bug where one lagged index symbol zeroed **all** opportunities.

---

## 5. One poll cycle, step by step

Every cycle (~hundreds of ms depending on poll):

1. **Pull ticks** from feed; optionally build M1 bars.
2. **Freshness filter** — drop lagged symbols for scanning.
3. **Heal tick** — `brain.tick_cycle`; may run `heal_and_improve`; push `ExitPolicyHints` into exec.
4. **Archive ticks**; resolve phantoms / would-haves; manage open shadow vs ticks.
5. **Scan** → `Opportunity[]` (or empty → idle `no scanner opportunities`).
6. **Strategies + mesh** emit `Signal[]` on each opp.
7. **Rank** via AdaptiveBrain → scored list; optional challenger explore.
8. **Best-of-best** — typically only #1 may open; exceptional switch can replace.
9. **`approve_entry`** — near-sure gates (see §12).
10. **Risk / exposure / defense** — lot, R, daily loss, metals/FX/DXY, score bump.
11. **Shadow open** (if all clear) or **note_idle_skip** with reason.
12. **Learn** — batch soft phantoms; hard learn on close.
13. **Publish** snapshot to dashboard; periodically save checkpoint + runtime.

Funnel telemetry on the UI:  
`opps → strategy emits · mesh emits → signals → ranked · idle: <reason>`

---

## 6. Scanner & opportunities

`ConfidenceScanner::scan_stateful`:

- Relative spread vs a ceiling derived from `min_reward_to_spread`.
- Poll-to-poll momentum and **~8s window momentum** (`momentum_secs`).
- Optional `sigma_per_sec` from the mid ring (never invents quiet σ).
- Confidence ≈ `0.52 + 0.40×spread_score + mom_boost`.
- Rejects if confidence `< scalp.min_confidence` (0.65).

Strategies and ranking prefer **window mom** over fragile ~500ms poll deltas (A1 anti-overfit).

---

## 7. Strategies & micro-horizon mesh

### Named roster (examples)

| Arm | Intent |
|-----|--------|
| `impulse-m1` | Follow short thrust |
| `mean-revert-scalp` | Fade extension |
| `micro-breakout` | Tight spread + mom spike |
| `metal-pulse` | Metals pulse |
| `twin-tick` | Twin directional ticks |
| `heartbeat` | Proper high/low vs personal average beat (§17) |
| `vol-squeeze`, `range-fade`, `session-drift`, … | Family specialists |

### Micro-horizon mesh

When `brain.micro_horizons_enable = true`:

- Families: `mh-impulse`, `mh-fade`, `mh-breakout`, `mh-squeeze`, `mh-burst`, `mh-twin`
- Horizons (current config): **`30, 45, 60, 90, 120, 180` seconds**
- Sub-30s horizons were **removed** after hard blotter showed cost > edge on `@5/@10/@15`
- Code still **demotes** any re-enabled `<30s` arm in ranking (`×0.55`)

Arms look like `mh-fade@90s`. Mesh uses σ-adaptive mom floors: quiet tape relaxes toward `0.6×` base; noisy tape tightens to `1.8×`; flat tape emits **0**.

---

## 8. Adaptive edge (G/L sizing)

Fixed `$2` is **legacy fallback** only (`scalp.target_*` when adaptive edge off).

With `[adaptive_edge] enabled`:

| Symbol | Meaning |
|--------|---------|
| **L** | Risk dollars from cost cover × noise σ × equity % — clamped |
| **G** | Reward = `L × R`, R in `[reward_risk_base, reward_risk_max]` |
| **Geometry** | SL/TP pads from dollar budgets via symbol tick value |
| **Soft bank** | Early bank near `soft_bank_frac × G` |
| **Scale-out** | Optional ~½ at `scale_out_frac × G` |
| **Expand** | High path survival can extend TP so winners aren’t clipped at a fixed dollar |

---

## 9. AdaptiveBrain — how it learns

The brain is a **multiplicative-weights / Hedge organism** with Bayesian win-rate cells, calibration tracking, and meta learning-rate control.

### Cell hierarchy

- **Global** ledger
- **Strategy** cells (`impulse-m1`, `mh-impulse@30s`, …)
- **Symbol** cells (`EURUSD`, …)
- **Pair** cells (`strategy|symbol`)

Micro-horizon arms also blend **family** keys (`mh-impulse@30s` → family `mh-impulse`) so strength transfers across horizons.

### What updates on a hard close (`observe_close`)

1. Increment `hard_fills`.
2. Use **net** PnL when costs are charged.
3. Update strategy / symbol / pair cells: trades, wins, EWMA PnL/EV, Hedge weight, Brier, high-conf loss streak.
4. Update global ledger.
5. Update **confidence-bucket** hits/trials (**hard only**).
6. Adapt **meta-η** (faster when surprise high).
7. Push a `HardCloseFact` into heal’s rolling window; may trigger heal on large losses.

### Soft / phantom learning

- Proposals that don’t open are tracked as **phantoms** and resolved against future tape.
- Soft batch learning runs every cycle on the mesh firehose.
- Soft strength is **damped** while `hard_fills < soft_damp_when_hard_below` (currently **40**).
- Soft outcomes update Hedge teaching paths but **must not** move hard calibration / meta-label buckets / quarantine alone.

### Meta-η

- Floor / ceiling / base from config (`meta_eta_*`).
- Bumps up when high-confidence losses or surprise occur.
- Anneals toward base when calibration is stable.
- Heal can **pull η toward base** when calib is rotten.

### Regime

Quiet / trend / chop (when `regime_enable`) reweights momentum vs mean-revert families.

### Fractional Kelly

Produces a **size hint** ≤ 1; lot still capped at `0.01`.

---

## 10. Hard vs soft authority (critical)

| Authority | Source | May do | Must not do alone |
|-----------|--------|--------|-------------------|
| **Hard** | Shadow closes (net PnL) | Bayes trades/wins, hard Brier, hard calib_err, meta-label buckets, heal quarantines | — |
| **Soft** | Phantoms, would-have regret, soft batch | Teach Hedge weights (when not soft-cold) | Open the door; freeze meta-label; ECE quarantine |

**Soft-poison incident (historical):** phantoms once incremented meta-label confidence buckets → ~50k “trials” at conf≈0.9 with terrible hit rate → permanent refuse. **Fix:** conf buckets are hard-only; restore auto-resets if trials dwarf hard fills.

**Soft / hard ratio** on the dashboard is a health metric: huge soft with tiny hard = cosplay, not edge.

---

## 11. Ranking, best-of-best, challenger

`rank_signals` builds a learned score from:

- Confidence, speed (est secs), EV, cell EV
- Hedge weight, calibration trust `(1 − γ·Brier)`
- Regime family multiplier
- Tape agreement / streak terms
- UCB explore bonus (only after `min_hard_trades_for_rank` hard samples on that pair)
- Demotions: HC loss streak, sub-30s mesh, scrape-only arms, weak symbols
- Soft-cold boost for **named roster** vs mesh firehose

**Undersampled arms** (`plays < min_hard_trades_for_rank`, currently **12**): stay near-neutral — no learned edge pull, no UCB.

**Best-of-best:** only the top scored arm is considered for open (when `pick_best_of_best`).

**Challenger explore:** with small probability, force an under-weighted arm that already has min hard samples to the front (`challenger_explore_frac`).

**Exceptional switch:** if already open, a challenger can flatten+replace only if it clears very high confidence / survive / score / EV bars.

---

## 12. Entry gates (`approve_entry`)

All must clear (summary):

| Gate | Current idea |
|------|----------------|
| Confidence | ≥ `entry_min_confidence` (0.80) |
| Calibrated p̂ | ≥ `entry_min_calibrated_p` (0.56) |
| EV USD | ≥ `entry_min_ev_usd` (0.40) |
| Learned score | ≥ `entry_min_score` + defense bump (0.40 + …) |
| Cell Brier | ≤ `entry_max_brier` |
| Hard calib quarantine | After ≥4 hard trades, \|p̂−y\| EWMA ≤ max |
| HC loss streak | ≤ configured max |
| Uncertain-p width | After 1–11 fills, CI width must not explode |
| **Meta-label** | Conf bucket hit rate; only after ≥ `meta_label_min_trials` (**12**) hard trials in that bucket **and** global hard fills ≥ that |
| Disabled / heal quarantine | Config `disabled_arms` or dynamic `sym:` / arm quarantine |
| Tape family rules | Mom/favor readiness for strategy family |

Idle reasons are bucketed (`confidence`, `meta_label`, `quiet_tape`, `ev_gate`, …) for the funnel histogram.

Raised EV / p̂ floors after post-heal evidence: many opens were **cost scrapes** that died at stale with ~0 OPE regret.

---

## 13. Risk, exposure, defense

| Layer | Behavior |
|-------|----------|
| DeskRisk | R≥1, lot≤0.01, per-trade equity %, daily loss %, kill flatten flag |
| Exposure | Max metals, max correlated FX, block DXY-vs-FX |
| Defense | After loss streak / DD%: raise entry score floor; deeper DD → halt |
| Resume | Boot resets **today** PnL counters so prior session DD cannot false-trip daily loss |

Defense streak threshold was loosened (3→5) so thin shadow samples don’t lock the desk before any edge can print.

---

## 14. Shadow execution & exits

`ShadowExecution` never talks to MT5. It:

1. Opens a shadow intent with adaptive G/L geometry.
2. Marks unrealized vs ticks; tracks peak, survive probability (mom + path-vol blend).
3. Applies exit policy (priority sketch):

| Exit | When |
|------|------|
| **prob_bank** | Green scrap + edge dead (low survive) |
| **giveback_bank** | Had peak, gave back, survive weak |
| **soft_tp** | Near soft_bank fraction of G + survive softens |
| **scale_out** | Bank ~½ at scale fraction; runner stays |
| **cost_scrap** | After min hold, \|uPnL\| < round-trip cost, survive low — free slot early |
| **stale_exit** | Held ≥ heal `stale_floor_secs` (and horizon-aware floor), near flat, survive `< stale_survive_max` |
| **cut_loss** | Red past noise floor + time + collapsed odds (metals use heal `metal_cut_wait` / `metal_noise_floor`) |
| **stop_loss / take_profit / time_stop** | Geometry / max hold |

Exit floors for stale/cut are **brain-owned** via `ExitPolicyHints` pushed every cycle from heal state.

Fill model: TP may miss by N ticks; widen-spread can reject opens.

---

## 15. Would-have / regret (OPE)

After an early close, the desk keeps tracking original SL/TP:

- `would_have_pnl`, `would_have_status` (`would_tp`, `would_sl`, `would_time`, `tracking`, …)
- `regret_usd` ≈ would − actual (positive ⇒ holding was better)

Used as **offline OPE labels** and soft teaching. **Do not** let soft regret drive hard ranking authority.

Research report tallies `early_cut_cost` and `would_better` rates — this drove stale-floor and cost_scrap policy.

---

## 16. Self-heal & self-improve

Implemented in `tg-learn` (`heal.rs` + `AdaptiveBrain::heal_and_improve`).

### When it runs

- Every ~40 cycles from `tick_cycle`.
- When `meta_refuse_streak` ≥ 60.
- On painful hard closes (PnL ≤ −$2, forced).
- On warm-start / blotter seed (`seed_hard_closes_from_trades`).

### What it detects & does

| Symptom | Action |
|---------|--------|
| Meta-label freeze (failing high-conf bucket + refuse streak) | Decay / reset that conf bucket so desk can re-learn |
| Calib rot (`ewma_calib_err` high) | Pull calib/Brier/η toward priors (**only if change is meaningful** — no spam) |
| Symbol death spiral (n≥3 & sum≤−3) or scrape bleed (n≥6 & avg≤−0.08) | Quarantine `sym:SYMBOL` for ~1.5–2.5k cycles |
| Arm death / scrape | Quarantine arm name (no re-spam if already quarantined) |
| High-regret stale cluster | Raise `stale_floor_secs` (cap ~300) |
| Low-regret stale scrapes | **Lower** stale floor toward 150 (`stale_floor_scrape_cut`) |
| Metal cut pain | Raise metal cut wait / noise floor (only if knobs move) |
| Recent expectancy recovering | Gently relax stale floor |

Heal events persist inside `brain_checkpoint.json` → `heal` object (`quarantine_until`, `exit_hints`, `last_events`, `recent`, `heal_count`).

### Design rule

Heal must **not** spam no-op events (e.g. `metal_cut_soften 60→60`). Actions only count when state actually changes.

---

## 17. Heartbeat strategy

`heartbeat` is a **named strategy**, not a governor.

Metaphor:

- Every symbol has a personal **average beat** (EWMA step size).
- Near the average → living pulse, **no trade** (not “flat idle”).
- **Proper high** vs baseline → fade against the overshoot.
- **Proper low** vs baseline → restore with direction.

It competes in best-of-best like any other arm. Soft phantoms may resolve for heartbeat often; hard opens still need gates.

---

## 18. Persistence, checkpoint, resume

### Paths (`%LOCALAPPDATA%\mt5-scalp-desk\`)

| Path | Contents |
|------|----------|
| `brain_checkpoint.json` | Cells, conf buckets, soft/hard counts, **heal state**, phantoms |
| `runtime_state.json` | Open shadow, closed blotter slice, would-haves, realized PnL |
| `archive/{ticks,signals,trades}/` | ZSTD parts — research firehose |
| `desk_lean.sqlite3` | Rare rows (intents, equity snaps, kill events) |
| `engine.log` / `sidecar.log` | Process logs |
| `alerts.log` | Optional alerts |

### Resume behavior

1. Restore brain checkpoint (warm).
2. Restore runtime blotter / open.
3. Seed heal recent from closed trades → may quarantine / retune exits immediately.
4. Continue learning; soft≠hard rules still apply.

P&L scoreboard can be reset by clearing `runtime_state` closed/realized while keeping the brain (ops choice).

---

## 19. Dashboard & API

| Route | Purpose |
|-------|---------|
| `GET /` or `/dashboard` | HTML UI (polls every 500ms) |
| `GET /api/desk` | Full live snapshot JSON |
| `GET /health` | Liveness |
| `GET /status` | Compact status |

**No order endpoints.**

UI shows: P/L, race ladder, open manage, ticks, organism (WR, η, Brier, soft/hard eqs), funnel + idle hist, blotter vs would-have, proposal journal, archive footer, defense, lag.

**Note:** If P/L stays `$0` while cycle/race/ticks move, the desk is alive but **flat** (gates refusing opens). That is expected under selective entry — not a frozen UI.

---

## 20. Research & offline tools

```powershell
$arch = "$env:LOCALAPPDATA\mt5-scalp-desk\archive"

cargo run -p tg-persist --example research_report -- $arch
cargo run -p tg-persist --example walk_forward -- $arch
cargo run -p tg-persist --example offline_brain_wf -- $arch
# Promote only after PASS: .\tools\run_offline_brain_wf.ps1 -Promote

cargo run -p tg-persist --example ranking_ablation -- $arch
cargo run -p tg-persist --example mom_floor_report -- $arch
cargo run -p tg-persist --example exit_search -- $arch
cargo run -p tg-persist --example counterfactual_ope -- $arch
```

**I1 pre-live gate** (`research_report`): needs enough hard fills, **sum net > 0**, bounded DD, non-catastrophic WR, ECE not terrible. Soft-eq cosplay cannot PASS. Passing never unlocks live mode by itself.

---

## 21. Config knobs (current defaults)

See `config/desk.toml` for the source of truth. Snapshot of important `[brain]` / `[defense]` / mesh choices:

| Knob | Approx value | Intent |
|------|--------------|--------|
| `micro_horizons_secs` | 30…180 | Skip sub-30s scrapers |
| `entry_min_confidence` | 0.80 | Near-sure |
| `entry_min_calibrated_p` | 0.56 | Avoid weak p̂ opens |
| `entry_min_ev_usd` | 0.40 | Cover cost scrapes |
| `soft_damp_when_hard_below` | 40 | Soft cold until hard sample |
| `min_hard_trades_for_rank` | 12 | Neutral ranking until hard n |
| `meta_label_min_trials` | 12 | Don’t freeze on n=4 |
| `loss_streak_defense` | 5 | Less hair-trigger defense |

---

## 22. Operational runbook

### Start (Windows + MT5)

```powershell
# A — sidecar
cd bridge\python_sidecar
python sidecar.py
# expect http://127.0.0.1:8765/health → mt5_connected true

# B — engine (detached; quote paths with spaces)
$root = "…\mt5-scalp-desk"
Start-Process "$root\target\release\tg-engine.exe" `
  -ArgumentList "`"$root\config\desk.toml`"" `
  -WorkingDirectory $root `
  -RedirectStandardOutput "$env:LOCALAPPDATA\mt5-scalp-desk\engine.log" `
  -RedirectStandardError "$env:LOCALAPPDATA\mt5-scalp-desk\engine.log.err" `
  -WindowStyle Hidden
```

Dashboard: http://127.0.0.1:8790/

### Stub / weekend proof

```powershell
$env:TG_REPLAY="1"; $env:TG_CYCLES="40"; $env:TG_API_OPTIONAL="1"
cargo run -p tg-engine -- config/desk.toml
```

### Common idle meanings

| Idle text | Meaning |
|-----------|---------|
| `no scanner opportunities` | No ticks or all failed scanner confidence / freshness |
| `quiet tape / mom floor` | Opps exist but strategies/mesh emit 0 |
| `entry_p … < min` | Calibrated p̂ gate |
| `meta-label refuse` | High-conf bucket empirically failing (heal should unstick) |
| `symbol quarantined (heal)` | Self-heal blocked that symbol |
| `tape not ready` | Family mom/favor not aligned |

---

## 23. Lessons learned (session evidence)

These are **empirical** lessons that shaped the current code — not eternal truths.

1. **Soft can cosplay authority** — meta-label must be hard-only.
2. **Sub-30s mesh** burned hard sample (spread costs dominate).
3. **Stale @ mesh ETA (~75s)** cut before TP; later **stale @ 280s with ~0 regret** meant cost scrapes — free earlier (`cost_scrap` / scrape_cut) and raise entry EV.
4. **Metals cut_loss** (−$2–$3) → quarantine XAU/XAG + soften metal cut floors via heal.
5. **One lagged symbol** (`.DXA-`) used to wipe the whole opp set — now per-symbol freshness.
6. **Heal spam** at knob caps wasted log noise — only act on real changes.
7. **Dashboard “not moving”** often means P/L flat while cycle/race update — selective idle, not a dead API.

Until multi-day OOS **net** expectancy is positive under I1 discipline, this remains a **learning lab with an honest shadow blotter**, not a money printer.

---

## 24. Glossary

| Term | Meaning |
|------|---------|
| **Arm** | A strategy name, often `family@horizon` |
| **Hard fill** | Closed shadow trade used for Bayes / quarantine |
| **Soft / phantom** | What-if proposal never opened (or soft regret) |
| **Hedge** | Multiplicative weights update on experts/cells |
| **Meta-η** | Adaptive learning rate |
| **p̂** | Calibrated survival / win probability |
| **Brier** | Calibration score \((p−y)^2\) |
| **UCB** | Upper confidence bound exploration bonus |
| **OPE** | Off-policy evaluation (would-have / regret) |
| **I1** | Pre-live research gate (never auto-enables live) |
| **Heal** | Closed-loop self-correct from hard evidence |
| **Cost scrap** | Exit when flat vs round-trip cost after min hold |

---

*Document version: reflects the tree including AdaptiveBrain heal/self-improve, hard-only meta-label, cost_scrap exits, per-symbol latency filtering, raised entry EV gates, and mesh horizons ≥30s. Update this file when major behavior ships.*

**Also available as:** [`SYSTEM_COMPLETE_GUIDE.html`](./SYSTEM_COMPLETE_GUIDE.html)
