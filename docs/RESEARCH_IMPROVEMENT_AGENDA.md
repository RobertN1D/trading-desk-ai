# Research & improvement agenda

This is the **honest next-layer checklist** for the scalp desk: what to measure and fix so we stay smart (OOS, costs, anti-overfit) instead of adding arms or UI.

**Priority order:** Data / fills / cost realism → hard-fill statistical validity → AdaptiveBrain ablations → strategies / mesh → adaptive edge / exits → risk / defense → research process discipline.

**Status key**

| Tag | Meaning |
|-----|---------|
| **DONE** | Shipped and usable in tree (may still need richer reporting) |
| **PARTIAL** | Mechanism exists; distribution / ablation / CI not yet research-grade |
| **MISSING** | Not implemented or not measurable from archive yet |
| **POLICY** | Process rule — code optional, commitment required |

Legend for “evidence”: what would prove the item is answered.

---

## 0) Decision rule (pre-commit — POLICY)

**Kill an arm or config change when all of:**

1. Hard closes on that arm ≥ **N** (default **12** OOS; **8** minimum to even discuss),
2. Purged walk-forward **OOS net ≤ 0** after costs,
3. Hard-fill ECE or cell Brier worse than desk thresholds (`entry_max_brier` / I1 ECE),
4. No redeeming regime slice with ≥ N/2 hard fills and OOS net > 0.

Document every kill in MEMORY / checkpoint `disabled_arms` so dead weight does not re-accumulate.

---

## 1) Data, fills, and cost realism — **highest priority**

| # | Item | Status | Evidence / next build |
|---|------|--------|------------------------|
| 1.1 | Realized vs modeled **spread distribution** on hard fills (not just mean) | **PARTIAL** | `research_report` prints rel_spread p50/p90/p95 at opens; modeled distribution comparison still open. |
| 1.2 | **Miss-TP** frequency and avg miss size by symbol × vol regime | **PARTIAL** | `research_report` P0 miss-TP section; regime slice still open. |
| 1.3 | **Open-reject** rate and trigger conditions (widen, latency, …) | **PARTIAL** | Widen reject + optional `open_reject_prob` exist; latency gates opps before open. Need reject counters in `/api/desk` + archive event stream. |
| 1.4 | Exchange→decision **latency distribution** on live ticks (not only threshold) | **PARTIAL** | `TapeMid.lag_ms` + `research_report` p50/p90/p95/p99; API histogram still open. |
| 1.5 | Path-vol survival: **predicted vs actual** on held trades | **PARTIAL** | `survive_probability_vol` blended in exec; need logged p̂_survive at open + outcome hit-TP vs hit-SL. |
| 1.6 | Net expectancy sensitivity to **poll interval** (200 ms / 500 ms / 1 s) | **MISSING** | Controlled `TG_POLL_MS` replay campaigns on same archive; compare funnel + net. |
| 1.7 | Cost model completeness: **commission, swap**, non-spread charges | **PARTIAL** | Commission + slip knobs exist; swap / overnight not modeled. Shadow closes may understate multi-hold cost. |
| 1.8 | **Adverse selection**: next 3–5 ticks after fill | **PARTIAL** | `research_report` P0 against-entry rate; per-symbol table still open. |
| 1.9 | Shadow net vs **no-ranking baseline** (same side, same costs) | **MISSING** | Counterfactual: every scanner opp (or random eligible) with same costs; compare to ranked desk. Extend `counterfactual_ope`. |
| 1.10 | Tick archive **completeness / gap rate** | **PARTIAL** | `research_report` gap_rate (>2.5s); richer gap diagnostics still open. |

**Shipped:** `research_report` P0/P1/P2 + mesh/exits/would-have/path sections; signal archive v4 market-state; trade archive v3 path/decision context; `offline_brain_wf` + `tools/run_offline_brain_wf.ps1` (hard-only rolling/purged WF + gated versioned checkpoint); soft secondary (`min_hard_trades_for_rank`, soft_damp, cold soft skips Hedge/calib); UCB/challenger with min-hard.

---

## 2) Hard-fill sample and statistical validity

| # | Item | Status | Evidence / next build |
|---|------|--------|------------------------|
| 2.1 | Current hard-close count + **how many more per arm** for stable expectancy | **PARTIAL** | Soft/hard on dashboard; research by-strategy n. Need “N needed” table (e.g. target SE of mean net). |
| 2.2 | Net EV, max DD, WR on **purged walk-forward only** | **DONE** | `walk_forward` + `offline_brain_wf`. Don’t quote TRAIN as truth. |
| 2.3 | Stability when OOS window **shifted / lengthened** | **PARTIAL** | `offline_brain_wf` rolling folds; expanding-window report still open. |
| 2.4 | Single symbol or session **carrying** the result | **PARTIAL** | `research_report` by-symbol + session buckets; I1 concentration fail. |
| 2.5 | **Bootstrap / block-bootstrap** CIs on net expectancy | **PARTIAL** | `research_report` iid bootstrap mean CI; block-bootstrap still open. |
| 2.6 | Trades needed before **I1 stops flip-flopping** | **MISSING** | Sequential I1 on expanding n; report flip count. |
| 2.7 | Soft-to-hard ratio; soft still dominating rank? | **PARTIAL** | Soft/hard telemetry + soft_damp; need ranking ablation with soft damp forced off vs on. |
| 2.8 | Quarantine effectiveness (re-enter still worse?) | **PARTIAL** | Quarantine gates on hard calib_err; need post-quarantine OOS if arm re-enabled. |

**Build slice B:** rolling walk-forward + by-symbol/session tables + bootstrap CI in `walk_forward` / `research_report`.

---

## 3) AdaptiveBrain and ranking

| # | Item | Status | Evidence / next build |
|---|------|--------|------------------------|
| 3.1 | Ablation: full brain vs **highest confidence** vs **highest raw EV** | **PARTIAL** | `ranking_ablation` example (conf / p̂ / EV / selected / state / explore). |
| 3.2 | UCB explore contribution to **OOS PnL** | **PARTIAL** | UCB gated by min_hard; `explore_kind` logged on selected; prefer_non_explore ablation. |
| 3.3 | Regime detector accuracy + reweight OOS lift | **PARTIAL** | Regime enable exists; no labeled accuracy or OOS lift report. |
| 3.4 | Meta-η: help vs recent-noise overfit | **PARTIAL** | Meta-η clamps exist; need surprise-vs-forward-PnL study. |
| 3.5 | Brier / ECE hard-only by **conf bucket × family** | **PARTIAL** | Global ECE on join; need slices. |
| 3.6 | Calibrated p̂ vs raw confidence for ranking **with costs** | **PARTIAL** | `ranking_ablation` conf vs p̂; costs still via joined net. |
| 3.7 | Soft-damp aggressiveness when hard scarce | **PARTIAL** | Config knobs; need sensitivity grid. |
| 3.8 | Exceptional-switch: improve net vs hold | **PARTIAL** | Feature live; need outcome log + counterfactual hold. |
| 3.9 | Would-have / regret: improve rank vs add variance | **PARTIAL** | Soft regret + horizon credit cells; `research_report` would-have OPE section. Soft never drives hard Bayes. |

**Build slice C:** offline ranking ablations on archive (no live needed).

---

## 4) Strategies and micro-horizon mesh

| # | Item | Status | Evidence / next build |
|---|------|--------|------------------------|
| 4.1 | Per-strategy OOS expectancy (named roster only) | **PARTIAL** | Walk-forward by arm; filter `mh-` prefix out for roster-only table. |
| 4.2 | Mesh vs named roster ablation | **PARTIAL** | `research_report` mesh vs roster scorecard; live toggle still open. |
| 4.3 | Horizon stability (5s–180s) through walk-forward | **PARTIAL** | `research_report` mesh-by-horizon; WF per-hz still open. |
| 4.4 | σ-adaptive floor pass rates by regime | **PARTIAL** | `mom_floor_report` exists; add quiet/normal/noisy σ buckets. |
| 4.5 | Family edge only from floor relaxation? | **MISSING** | Replay with fixed floors vs adaptive; compare. |
| 4.6 | Mesh signal correlation / redundancy same symbol | **MISSING** | Co-occurrence matrix of emits per cycle. |
| 4.7 | Cross features (`fx-pair-sync`, `pairs-spread-mr`) lift | **PARTIAL** | Strategies exist; need OOS vs disabled. |
| 4.8 | `session-drift` / `metal-pulse` regime-specific or artifact | **MISSING** | Slice OOS by session × metal vs FX. |

---

## 5) Adaptive edge and exit geometry

| # | Item | Status | Evidence / next build |
|---|------|--------|------------------------|
| 5.1 | Realized L/G vs model intended | **PARTIAL** | `research_report` planned vs realized G/L section. |
| 5.2 | Soft-bank / scale-out hit rates & net effect | **PARTIAL** | `research_report` exits by reason + soft_bank/scale slice. |
| 5.3 | Expand-on-survive: frequency & net of extensions | **PARTIAL** | Config present; need manage-note / event logging. |
| 5.4 | Path-vol barrier vs fixed-tick / ATR stops | **MISSING** | Offline exit_search already grids; add ATR baseline. |
| 5.5 | Sensitivity to reward-risk range | **MISSING** | Config grid + walk-forward. |
| 5.6 | Equity-% sizing vs **0.01 lot cap** binding | **PARTIAL** | Kelly hints; lot hard-capped — report how often size_mult wants > cap. |

---

## 6) Risk, exposure, and defense

| # | Item | Status | Evidence / next build |
|---|------|--------|------------------------|
| 6.1 | Defense after loss streak: expectancy vs fewer trades | **PARTIAL** | Defense bump live; need before/after OOS. |
| 6.2 | Exposure binds: blocked trades would have been +/- | **PARTIAL** | Exposure reject idle; need counterfactual blocked log. |
| 6.3 | Daily-loss halt frequency; resume-safety hiding multi-day DD | **PARTIAL** | Resume today-PnL reset fixed; need multi-day equity curve from archive (not process-local “today”). |
| 6.4 | Single-position: skipped high-quality signals while open | **PARTIAL** | exceptional_switch + one slot; count ranked#1 skipped while open. |

---

## 7) Research process and infrastructure

| # | Item | Status | Evidence / next build |
|---|------|--------|------------------------|
| 7.1 | Actually **run** walk-forward / mom-floor / exit-search on a cadence | **POLICY** | Weekly minimum when tape is live; log date + manifest hash. |
| 7.2 | Archive dual-read robustness; silent data loss | **PARTIAL** | v1–v4 signals (+market-state), v1/v2 trades, skip corrupt; report skipped parts count in research header. |
| 7.3 | Dashboard funnel / idle hist vs archive truth | **PARTIAL** | Live funnel; need archive-derived funnel reconciliation. |
| 7.4 | `TG_REPLAY` mom/spread distribution vs live | **PARTIAL** | Replay proves signals; need KS / quantile compare report. |
| 7.5 | Pre-committed **kill criteria** (section 0) | **POLICY** | Enforce in walk_forward output as DEMOTE + optional auto-append proposal to `disabled_arms`. |

---

## 8) Suggested execution order (code + research)

Do not reorder for shiny ablations before fill truth.

| Phase | Focus | Deliverables |
|-------|--------|--------------|
| **P0** | Fill/cost/latency/gap reporting | `research_report` sections 1.1–1.5, 1.8, 1.10 |
| **P1** | Hard-fill stats | Rolling WF, bootstrap CI, by-symbol/session, I1 flip study |
| **P2** | Ranking ablations | Confidence / EV / full brain; UCB off; p̂ vs conf |
| **P3** | Mesh / horizon / floor | Roster-only vs mesh, horizon OOS, floor fixed vs adaptive |
| **P4** | Exits / adaptive G/L | Soft-bank/scale-out/expand OPE |
| **P5** | Risk/defense counterfactuals | Blocked trades, skipped #1 while open |
| **P6** | Process | Cadence + kill criteria automation |

---

## 9) What is already “good enough” to rely on today

- Shadow-only + no MT5 orders.
- Adaptive G/L from costs / tape / equity.
- Cost-aware net on close (spread path); archive stores gross/costs/net going forward.
- Soft ≠ hard authority for quarantine / Bayes.
- Purged walk-forward + I1 gate that correctly **FAIL**s on current sample.
- σ-adaptive mom floors + `mom_floor_report` (don’t lower floors to fake weekend fills).
- Detached desk process; resume doesn’t false-trip daily loss.

**Not good enough yet:** treating point-estimate blotter PnL as edge; trusting ECE without better p̂ logging history; promoting mesh arms without OOS; raising concurrency (D2); live/demo.

---

## 10) How this relates to other docs

| Doc | Role |
|-----|------|
| [`DESK_SYSTEM_GUIDE.md`](DESK_SYSTEM_GUIDE.md) | What the desk **is** and offers |
| [`EXCEPTIONAL_DESK_ROADMAP.md`](EXCEPTIONAL_DESK_ROADMAP.md) | Build list A→I (product capabilities) |
| **This file** | Measurement / research / kill-discipline agenda |
| Math docs (`*MATH*`, `PROBABILITIES_*`) | Theory — never confuse with shipped capability |

---

*Living document. When an item moves to DONE, require a command or dashboard field that proves it — not a vibes update.*
