# Exceptional desk roadmap — what to add next (profit-grade)

**As of:** 2026-11-15  
**Live evidence:** warm brain (`trades≈6`, `eqs≈18`), funnel stuck **`opps 5 → signals 0 → ranked 0`**, idle = quiet-tape / mom floor, tick archive writing (`archive/ticks`, ~2k+ rows/session), shadow-only, **no MT5 orders**.  
**Already shipped (do not rebuild):** brain checkpoint + warm-start, trade replay, quiet-tape funnel + idle taxonomy, resume open/phantoms/would-have, compact tick/mid ZSTD archive.

This is a **build list for a next-level, P&L-seeking desk** grounded in *this* repo — not generic hedge-fund folklore. Shadow PnL is a lab meter until costs, fills, and walk-forward are real.

---

## 0) Brutal truth (read first)

| Reality | Why it blocks “HF profit” |
|---------|---------------------------|
| Desk is **shadow-only** by design | Learning compound is real; banked cash is not |
| Funnel **5→0** most cycles | Almost no new shadow fills → Bayes barely updates → soft eqs dominate |
| PnL uses **mid marks**, lot **0.01**, equity **hardcoded $10k** | Ignores commission, slip, half-spread, tick value, account truth |
| `$2` progress mapping ignores `qty` / contract size | `estimate_unrealized` is geometry theater, not broker dollars |
| Soft batch + phantoms teach Hedge when fills are rare | Can look “smart” while producing **zero** tradable proposals |
| Docs math (purged CV, PBO, Kelly-under-uncertainty) ≫ code | Reading docs as “system capability” is false confidence |

**North star sequence:** *get honest fills in shadow → prove edge after costs → then talk live.*

*Audit cross-check:* [Capability audit](f45e6b1d-0a2b-4b7c-87ae-f30d72d4d9dd) — same conclusion: economic truth + event definition + offline measurement before more arms or live.

---

## 1) What already exists (keep / leverage)

1. **AdaptiveBrain** — Hedge / Bayes cells / meta-η / Brier / UCB / regime / Kelly / phantoms / batch soft / `approve_entry` / would-have regret (`tg-learn`).
2. **Micro-horizon mesh** — many short TF arms scored every poll (`tg-strategy/multi_horizon.rs`).
3. **Adaptive exits + would-have tracks** (`tg-exec`).
4. **Lean SQLite + ZSTD archive** — signals, trades, **ticks** (`tg-persist`).
5. **Persistence** — `brain_checkpoint.json`, `runtime_state.json`, warm resume.
6. **Ops UI** — race ladder, funnel, idle hist, warm badge, archive footer (`tg-api`).
7. **Hard gates** — shadow mode, live locked, lot≤0.01, R≥1, daily loss % (`desk.toml` / `tg-risk`).

---

## 2) FULL ADD LIST (detailed) — ordered by P&L leverage

### A. IMMEDIATE — unblock the fill pipeline (without this, nothing compounds)

#### A1. Mom-floor / quiet-tape retune from archived mids
- **Add:** Offline (and then online) analyzer: from `archive/ticks`, compute poll-to-poll and N-second mom per symbol; histogram vs mesh floors (`1.5e-5…1e-4`) and strategy floors (e.g. metal `8e-5`, impulse-scale).
- **Add:** Unify event definition on **time windows** (`MidBook.momentum_secs`) for scanner + named strats — stop using fragile poll-delta (`~500ms`) as the primary gate (`impulse`/`mean-revert` today often only see `opp.momentum`).
- **Add:** Per-symbol / per-family **σ-adaptive floors** (realized mid-return vol over 30–120s or spread-multiple), not one global absolute.
- **Add:** Funnel split: `strategy_emits` vs `mesh_emits` + reject histograms per family×horizon (today both collapse into `signals=0`).
- **Why P&L:** Live proves scanner clears 5 symbols while strategies emit **nothing** — zero proposals ⇒ zero shadow fills ⇒ brain stuck on soft eqs.
- **Evidence paths:** `tg-scanner` (spread opps), `multi_horizon.rs` `mom_floor`, engine idle `"quiet tape — opps without strategy/mesh emits"`.
- **Done when:** Sustained `signals>0` on real tape without dumping garbage; idle hist shows entry gates (not only quiet_tape).

#### A2. Broker economics + cost-aware shadow PnL
- **Add:** Sidecar `symbol_info` → tick size, point, **tick value**, contract size, min stop — map `$2` risk to real dollars per symbol (today `estimate_unrealized` ignores `qty`/contract).
- **Add:** On open/close: pay half-spread (or bid/ask side), commission $/lot, optional slip (bps or ticks); adverse/touch fill model.
- **Add:** Desk config `[costs]` + blotter columns `gross_pnl` / `net_pnl`.
- **Why P&L:** Mid-mark `$2` wins are fantasy on gold/oil; scalps at 0.01 are cost-dominated; HF desks survive on **net** expectancy.
- **Done when:** `approve_entry` / ranking use **net EV**; blotter regret also net; $ risk matches tick value.

#### A3. Real account equity into risk + Kelly
- **Add:** Sidecar `/account` (balance, equity, margin) → replace hardcoded `10_000.0` in engine/risk.
- **Add:** Wire unused `max_risk_per_trade_pct` in `DeskRisk` to real equity (today configured, not enforced).
- **Add:** Daily loss meter from **account** equity, not cosmetic book.
- **Why P&L:** Kelly + daily-loss % are meaningless on fake equity; size stays cosmetic at 0.01 until this is true.
- **Done when:** Dashboard shows live account equity; kill switch + per-trade % use it.

#### A4. Persist-error surfacing (stop swallowing `let _ =`)
- **Add:** Counters + dashboard warn when `push_*` / `insert_*` / checkpoint save fail; optional halt-on-persist-fail flag.
- **Why P&L:** Silent disk failure looks like “learning” while memory dies again.
- **Done when:** Failures visible in `/api/desk` and logs with rate.

---

### B. ALPHA — make best-of-best actually exceptional

#### B1. PackedSignal enrichment + outcome join
- **Add fields:** mid, mom, rel_spread, selected?, idle_reason, regime, calibrated_p, later `outcome_pnl` / `phantom_pnl`.
- **Add:** Join key (signal id already) + offline job: signal → tick path → graded outcome.
- **Why P&L:** Enables calibration reports, OPE, and supervised “which arms were right.”
- **Done when:** Parquet/JSONL join yields hit-rate by arm×symbol×regime.

#### B2. Walk-forward / OPE harness on archive
- **Add:** Tool: train cutoff T, evaluate T..T+Δ on archived ticks+signals+trades; report net EV, max DD, fill count, calibration ECE.
- **Add:** Promote/demote arms by **OOS** cell stats, not only online Hedge.
- **Why P&L:** Online Hedge can overfit quiet sessions; HF standard is **out-of-sample** promotion.
- **Done when:** One command prints OOS scorecard; CI can gate “arm enabled.”

#### B3. Soft-batch vs Bayes authority controls
- **Add:** Telemetry `soft_eqs` vs `hard_fills`; config to damp/disable soft marks when `global_trades` low or Brier rising.
- **Add:** Soft marks must never move cold-start Bayes gates (already partly true — keep invariant + tests).
- **Why P&L:** Live `eqs` can rise while `signals=0` — looks alive, teaches noise.
- **Done when:** Dashboard shows soft/hard ratio; soft cannot open the door alone.

#### B3b. Archive-fit reliability + meta-labeler (use the mesh firehose)
- **Add:** Reliability curves / isotonic (or Platt) per cell from archived fills vs phantoms separately — replace heuristic `calibrated_p` blend as authority.
- **Add:** Meta-labeler: binary “take this mesh proposal?” on features already in proposals (mom, range, spread, regime, cell WR) trained on archive.
- **Why P&L:** Ranking/gates believe a geometry toy `survive_probability` (logistic distance + mom×6000); docs already demand better calibration than code delivers.
- **Done when:** Opens use reliability-adjusted **net EV**; meta-labeler OOS lift > baseline approve_entry.

#### B4. Regime features that match the book
- **Add:** Session clock, vol regime from tick realized vol, spread regime; wire into `MarketRegime` beyond quiet/trend/chop heuristic.
- **Add:** Family×regime matrix learned from archive (not only static mults).
- **Why P&L:** Gold noise vs FX drift need different arms; static mults are a first guess.
- **Done when:** Regime label correlates with cell WR in OOS report.

#### B5. Cross-asset / book features
- **Add:** DXY (`.DXA-`) as feature for EUR/GBP/XAU; XAU↔XAG; oil↔DXY — not only independent symbols.
- **Exists seed:** `fx-pair-sync`, metals — extend with explicit feature bus into mesh score.
- **Why P&L:** Scalp edge often is **relative**, not single-name mom.
- **Done when:** At least 2 cross features appear in MathNote / PackedSignal.

#### B6. Bar / synthetic M1 path (optional after ticks)
- **Add:** Build 1s/5s/1m bars from tick archive (sidecar bars later).
- **Why P&L:** `session_drift` / “M1” names deserve real structure; mesh can stay seconds-first.
- **Done when:** `UniverseSnapshot.bars` non-empty in engine.

---

### C. EXITS — turn would-have into a policy, not a postmortem

#### C1. Exit-parameter cells (learnable)
- **Add:** Per symbol/regime cells for noise floor, soft_tp, giveback, trail distance, min_hold — updated from would-have regret + net PnL.
- **Add:** Cost-aware bank rule: soft_tp / trail only if mark > round-trip cost + buffer (don’t bank scraps that are net-negative).
- **Add:** Path-vol survive (hit TP before SL from realized vol + spread), not only logistic distance in `survive_probability`.
- **Exists:** Fixed heuristics in `adapt_open` + soft `observe_would_have`.
- **Why P&L:** Early cuts on gold were a real pain; fixed pads won’t track changing vol; toy survive mis-ranks exits.
- **Done when:** Exit knobs move with cells; OOS regret shrinks; survive uses vol path.

#### C2. Offline exit policy search
- **Add:** Grid/Bayesian search over exit knobs on archived tick paths of closed trades.
- **Why P&L:** Faster than waiting for online regret; HF-style research loop.
- **Done when:** Recommended knobs written back to `desk.toml` or checkpoint sidecar.

#### C3. Partial scale-out / time-stop curriculum
- **Add:** Optional bank 50% at +$1, runner to TP; time-stop that is symbol-vol aware.
- **Why P&L:** All-or-nothing $2 under noisy metals is brittle.
- **Done when:** Shadow supports multi-leg close; blotter shows legs.

---

### D. RISK / PORTFOLIO — look like a desk, not a single lottery ticket

#### D1. Correlation / exposure caps
- **Add:** Max metals exposure, max correlated FX, DXY conflict checks before open.
- **Why P&L:** One open is simple; when you raise concurrency, correlation kills.
- **Done when:** Risk verdict cites exposure reason in funnel.

#### D2. Controlled concurrency (after A1–A2)
- **Add:** 2–3 slots with Kelly share, not “max 1 forever” as religion — only after net EV proven.
- **Why P&L:** Throughput of learning + PnL; still hard-cap risk $.
- **Done when:** Config + risk tests; never exceeds $ risk budget.

#### D3. Drawdown state machine
- **Add:** Reduce size / raise entry gates after N losses or DD%; auto-recover schedule.
- **Exists:** Daily loss % halt (binary).
- **Why P&L:** HF desks degrade gracefully; binary halt wastes the day.
- **Done when:** States visible on dashboard (`normal` / `defense` / `halt`).

#### D4. Kill-switch drill + flatten proof
- **Add:** Simulated flatten path for future demo/live; audit log.
- **Why P&L:** Live without tested flatten is recklessness.
- **Done when:** One command triggers flatten in shadow/demo and logs it.

---

### E. EXECUTION REALISM — bridge from shadow fantasy to broker truth

#### E1. Fill model: queue / reject / partial
- **Add:** Shadow can miss TP touch by N ticks; random reject on widen; requote delay.
- **Why P&L:** Touch-fill mid paths overstate win rate.
- **Done when:** Net WR drops vs mid-touch baseline in reports (expected).

#### E2. Latency clock
- **Add:** `ts_exch` vs `ts_local` histograms; gate entries when latency > threshold.
- **Why P&L:** Stale sidecar ticks are poison for scalps.
- **Done when:** Dashboard latency pill; idle reason `stale_feed`.

#### E3. Symbol contract metadata
- **Add:** Tick size, contract size, min stop distance from broker (sidecar).
- **Why P&L:** SL/TP geometry must be legal; $2 mapping differs XAU vs EUR.
- **Done when:** Intent builder uses contract specs.

#### E4. Demo mode before live (gated ladder)
- **Add:** Explicit `demo` path: still no live, but MT5 **demo** orders optional behind flags + confirmation.
- **Why P&L:** Shadow→demo→tiny live is the only sane ladder.
- **Done when:** Mode enum + confirmations; default remains shadow.

---

### F. DATA / RESEARCH PLATFORM

#### F1. Historical tick backfill
- **Add:** Sidecar or importer for multi-day ticks into `archive/ticks` (not only forward collection).
- **Why P&L:** Need years? No — need **enough OOS days** across sessions/regimes.
- **Done when:** ≥5 session-days per major symbol on disk.

#### F2. Research notebook / report CLI
- **Add:** `cargo run -p tg-persist --example research_report` → calibration, funnel, arm leaderboard, cost sensitivity.
- **Why P&L:** Makes archive actionable every morning.
- **Done when:** One report HTML/MD generated from AppData archive.

#### F3. Dataset versioning
- **Add:** Manifest of part files + desk.toml hash + brain checkpoint id used for each report.
- **Why P&L:** Reproducibility; no “it worked yesterday” amnesia at research layer.
- **Done when:** Report header includes manifest hash.

#### F4. Archive health truth after reopen
- **Add:** On boot, scan part counts/bytes into stats (today session counters reset).
- **Why P&L:** Ops trust; know you have data before claiming learning.
- **Done when:** Dashboard shows lifetime parts/bytes + session deltas.

---

### G. LEARNING ORGANISM — next-level brain (after fills exist)

#### G1. Hierarchical experts
- **Add:** Family experts → symbol experts → arm experts (Hedge of Hedges).
- **Why P&L:** 50+ arms need hierarchy or weights diffuse.
- **Done when:** Snapshot shows family masses + arm masses.

#### G2. Uncertainty-aware entry
- **Add:** Interval on calibrated_p (beta / bootstrap); refuse when interval spans 0.5 widely.
- **Why P&L:** Point p̂ overtrades noise.
- **Done when:** Idle reason `uncertain_p`.

#### G3. Counterfactual policy evaluation loop
- **Add:** Nightly: replay “what if we used policy θ'” on tick archive.
- **Why P&L:** Improves gates/exits without risking capital.
- **Done when:** Diff report θ vs θ'.

#### G4. Human veto / allow-list arms
- **Add:** Config enable/disable arms; temporary quarantine after disaster streak.
- **Why P&L:** Operator control without code edits.
- **Done when:** Roster chips reflect disabled state.

---

### H. PRODUCT / OPS (desk professionalism)

#### H1. Fix stale README / runbooks
- **Add:** Remove BTC/crypto-thrust; port `:8790`; document checkpoint/archive paths; funnel meaning.
- **Why:** Wrong ops docs → wrong experiments (README still lists BTC / `:8787`).
- **Done when:** README matches `desk.toml`.

#### H1b. Kill dual ranking logic
- **Add:** Remove or clearly demote unused `EdgeAllocator::score` path — engine ranking is owned by `AdaptiveBrain` (dual logic = ops confusion).
- **Done when:** One documented rank owner; allocator only sizes/slots.

#### H2. Single-instance / port guard
- **Add:** Lockfile or clear fatal if `:8790` busy (seen: API died with 10048 while engine kept running).
- **Why:** Blind engine without dashboard wastes sessions.
- **Done when:** Second start fails loud.

#### H3. Alerting
- **Add:** Optional webhook/toast: halt, persist fail, stale feed, daily loss, zero signals for N minutes when opps>0.
- **Why:** Unattended desk needs a pager.
- **Done when:** One alert path documented.

#### H4. Deterministic replay mode
- **Add:** Engine flag: play archive ticks as feed (no MT5) for regression.
- **Why P&L:** Debug strategies against known days.
- **Done when:** `TG_REPLAY=path` runs N cycles identically.

---

### I. LIVE MONEY (last — only after proof)

#### I1. Pre-live scorecard gate
- **Require:** N days shadow **net** EV>0 after costs; max DD bound; calibration not catastrophic; funnel healthy; kill-switch drill passed.
- **Why:** Otherwise “HF” is cosplay.

#### I2. Tiny live / demo with hard notional caps
- **Add:** Max daily trades, max loss $, require dual confirm; separate checkpoint from shadow research brain optional.
- **Why:** Protect the learning organism from live blow-ups.

#### I3. Post-trade TCA
- **Add:** Compare intended vs filled; slip report; feed back into cost model.
- **Why:** Close the loop HF desks actually run.

---

## 3) Suggested BUILD ORDER (do in this sequence)

| # | Item | One-line why |
|---|------|--------------|
| 1 | **A2** Broker economics + net PnL | Without tick value/costs every EV/$2 gate is fiction |
| 2 | **A1** Mom-floor / MidBook time-window retune | Unblocks `signals>0` on live quiet tape |
| 3 | **A3** Real equity + wire `max_risk_per_trade_pct` | Makes risk/Kelly honest |
| 4 | **A4** Persist-error surfacing | Protects memory layer you just built |
| 5 | **B1** PackedSignal enrichment + join | Turns archive into supervised dataset |
| 6 | **B2** Walk-forward / OOS scorecard (costs on) | Truth before more online complexity |
| 7 | **B3 / B3b** Soft/hard telemetry + reliability/meta-label | Stops soft-eq cosplay; trustworthy p̂ |
| 8 | **C1–C2** Learnable exits + path-vol survive | Fix cut-too-early structurally |
| 9 | **E1–E3** Fill model, latency, contracts | Shadow→broker realism |
| 10 | **F1–F2** Backfill + daily research report | Compound research loop |
| 11 | **D1–D3** Exposure / DD states / concurrency | Scale only after single-slot OOS net edge |
| 12 | **G\*** Brain hierarchy / uncertainty | Only after fills+OOS exist |
| 13 | **H\*** Ops hardening (+ kill dual allocator rank) | Reliability |
| 14 | **I\*** Demo/live ladder | Money last |

---

## 4) Explicit NON-goals (avoid distraction)

- Rewriting the brain from scratch (organism is ahead of the **fill pipeline**).
- Adding more arms before A1 (more arms still emit 0 under quiet floors).
- Live MT5 orders before cost model + OOS scorecard.
- 4H / swing stack (desk is a **scalp** lab; bars are optional enrichment).
- Chasing UI chrome over net EV.

---

## 5) Definition of “exceptional / next-level” for *this* desk

All of the following must be true:

1. Funnel regularly produces **ranked candidates** on live tape (not eternal quiet_tape).
2. Shadow **net** expectancy after costs > 0 over walk-forward windows.
3. Calibration (Brier/ECE) monitored; overconfident arms quarantined.
4. Exits improve would-have regret over time (learned, not only hand-tuned).
5. Risk uses **real equity**; kill / defense states proven.
6. Research report reproducible from archive manifests.
7. Only then: demo/live with tiny caps and TCA.

Until (1)–(2), the desk is an **excellent learning simulator**, not a profit engine.
