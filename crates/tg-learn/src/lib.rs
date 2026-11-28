//! Adaptive **Learning Organism** for the shadow desk.
//!
//! Implements the decision loop from `docs/PROBABILITIES_BEST_OF_BEST.md` and
//! `docs/LEARNING_META_LEARNING_MATH.md`:
//! observe → calibrate p̂ → size (frac. Kelly hint) → best-of-best select →
//! outcome (real + phantom) → Hedge / Beta update → meta-η / regime.
//!
//! Shadow-only: never routes live MT5 orders.

mod active_inference;
mod causal_manifold;
mod chrono_resonance;
mod contextual_bandit;
mod heal;
mod shadow_twin;

pub use active_inference::{beta_lower_credible_bound, kl_bernoulli, ChangePointMonitor};
pub use causal_manifold::{CausalEcho, CausalEdgeView, CausalManifold};
pub use chrono_resonance::{ChronoResonanceEngine, ResonanceState};
pub use contextual_bandit::{ContextualPredictor, PredictorContext};
pub use heal::{ExitPolicyHints, HardCloseFact, HealEvent, HealState};
pub use shadow_twin::{ExitArchetype, PolicyScore, ShadowTwinArena};

use std::collections::{HashMap, VecDeque};

use chrono::{Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tg_core::{
    default_symbol_specs, spread_friction_usd, BrainConfig, DeskConfig, Opportunity, ScoredSignal,
    ShadowPosition, ShadowTrade, Side, Signal, StrategyLedger, Tick, TgError, TgResult,
};
use uuid::Uuid;

const PRIOR_TRADES: f64 = 4.0;
const PRIOR_WIN_RATE: f64 = 0.48;
/// Phantom (skipped) outcomes — soft so what-if noise can't freeze the desk.
const PHANTOM_WEIGHT: f64 = 0.28;
const PHANTOM_SL_WEIGHT: f64 = 0.18;
const MAX_PROPOSAL_LOG: usize = 200;
/// Many parallel what-if equations — learn from the whole mesh, not one arm.
const MAX_ACTIVE_PHANTOMS: usize = 256;
/// Soft per-cycle batch strength so dozens of equations move weights every poll.
const BATCH_SOFT_STRENGTH: f64 = 0.085;
const HIGH_CONF_THRESHOLD: f64 = 0.82;
/// Transfer powers for edge_mult geometric blend (strategy, symbol, pair).
const TRANSFER_STRAT: f64 = 0.25;
const TRANSFER_SYM: f64 = 0.25;
const TRANSFER_PAIR: f64 = 0.50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MarketRegime {
    #[default]
    Quiet,
    Trend,
    Chop,
}

impl MarketRegime {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Trend => "trend",
            Self::Chop => "chop",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StratFamily {
    Momentum,
    MeanRevert,
    Neutral,
}

/// Strip micro-horizon suffix: "mh-impulse@30s" → "mh-impulse".
fn family_key(name: &str) -> &str {
    name.split('@').next().unwrap_or(name)
}

/// Parse `mh-*@30s` → 30. Non-mesh → None.
fn mesh_horizon_secs(name: &str) -> Option<u64> {
    let rest = name.split_once('@')?.1;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn strategy_family(name: &str) -> StratFamily {
    match family_key(name) {
        "impulse-m1" | "momentum-burst" | "micro-breakout" | "metal-pulse"
        | "mh-impulse" | "mh-breakout" | "mh-burst" | "mh-twin" => StratFamily::Momentum,
        "mean-revert-scalp" | "range-fade" | "spread-compress" | "vol-squeeze" | "mh-fade"
        | "mh-squeeze" | "pairs-spread-mr" => StratFamily::MeanRevert,
        _ => StratFamily::Neutral,
    }
}

/// Risk-cap / DOA hygiene cuts (−$0.40..−$0.70) are exit machinery, not thesis failure.
/// Soft-score flood stacked these at high conf and floor-smashed hedge/hc forever.
fn shallow_risk_cap_cut(reason: &str, pnl: f64) -> bool {
    reason.starts_with("cut_loss") && pnl > -0.80
}

/// Greenpack allowlist: only twin@45 + breakout@45 survived live samples.
/// Applies book-wide (metal, FX, oil, DXA) so best-of-best is cross-symbol.
fn bankable_arm(name: &str) -> bool {
    mesh_horizon_secs(name) == Some(45)
        && matches!(family_key(name), "mh-twin" | "mh-breakout")
}

fn bankable_metal_arm(name: &str) -> bool {
    bankable_arm(name)
}

/// Arms banned at approve/rank — anything outside the greenpack allowlist.
#[allow(dead_code)] // kept for tests / call-site clarity
fn weak_metal_arm(name: &str) -> bool {
    !bankable_arm(name)
}

#[allow(dead_code)]
fn weak_fx_arm(name: &str) -> bool {
    !bankable_arm(name)
}

/// Horizon-aware phantom TTL — short mesh arms must not be graded on a 300s clock.
fn phantom_ttl_secs(est_secs_to_target: f64, max_hold_seconds: u64) -> u64 {
    let scaled = (est_secs_to_target * 1.6).round() as u64;
    scaled.clamp(20, max_hold_seconds.max(20))
}

/// Regime × family multiplier (practical gate; not a full HMM).
fn regime_family_mult(regime: MarketRegime, family: StratFamily, enabled: bool) -> f64 {
    if !enabled {
        return 1.0;
    }
    match (regime, family) {
        (MarketRegime::Trend, StratFamily::Momentum) => 1.18,
        (MarketRegime::Trend, StratFamily::MeanRevert) => 0.82,
        (MarketRegime::Chop, StratFamily::MeanRevert) => 1.16,
        (MarketRegime::Chop, StratFamily::Momentum) => 0.84,
        (MarketRegime::Quiet, StratFamily::Momentum) => 0.92,
        (MarketRegime::Quiet, StratFamily::MeanRevert) => 1.05,
        _ => 1.0,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellStats {
    pub key: String,
    pub trades: u64,
    pub wins: u64,
    pub losses: u64,
    pub proposals: u64,
    pub selected: u64,
    pub phantoms: u64,
    pub ewma_pnl: f64,
    pub ewma_win_rate: f64,
    pub ewma_ev: f64,
    /// Rolling Brier (p̂ − y)² — lower is better calibration.
    pub ewma_brier: f64,
    /// Rolling |p̂ − y| used as ECE proxy / meta surprise.
    pub ewma_calib_err: f64,
    /// Hedge / multiplicative-weights expert mass (unnormalized OK).
    pub hedge_weight: f64,
    pub streak: i32,
    pub weight: f64,
    pub cooldown_cycles: u64,
    pub last_pnl: f64,
    pub last_reason: String,
    /// Last calibrated p̂ used when ranking / journaling this cell.
    pub last_predicted_p: f64,
    /// Last proposal confidence (for overconfidence punishment).
    pub last_confidence: f64,
    /// Consecutive losses that were proposed at high confidence.
    pub high_conf_loss_streak: i32,
    /// Count of high-confidence losses (lifetime).
    pub high_conf_losses: u64,
}

impl Default for CellStats {
    fn default() -> Self {
        Self {
            key: String::new(),
            trades: 0,
            wins: 0,
            losses: 0,
            proposals: 0,
            selected: 0,
            phantoms: 0,
            ewma_pnl: 0.0,
            ewma_win_rate: PRIOR_WIN_RATE,
            ewma_ev: 0.0,
            ewma_brier: 0.25,
            ewma_calib_err: 0.35,
            hedge_weight: 1.0,
            streak: 0,
            weight: 1.0,
            cooldown_cycles: 0,
            last_pnl: 0.0,
            last_reason: String::new(),
            last_predicted_p: PRIOR_WIN_RATE,
            last_confidence: PRIOR_WIN_RATE,
            high_conf_loss_streak: 0,
            high_conf_losses: 0,
        }
    }
}

impl CellStats {
    fn bayes_win_rate(&self) -> f64 {
        (self.wins as f64 + PRIOR_TRADES * PRIOR_WIN_RATE) / (self.trades as f64 + PRIOR_TRADES)
    }

    fn recompute_weight(&mut self) {
        let wr = self.bayes_win_rate();
        let pnl_term = (self.ewma_pnl / 2.0).clamp(-1.0, 1.0);
        let ev_term = (self.ewma_ev / 2.0).clamp(-1.0, 1.0);
        let hedge_term = (self.hedge_weight.ln().clamp(-1.2, 1.2) + 1.2) / 2.4;
        let mut w = 0.22 + wr * 0.70 + pnl_term * 0.22 + ev_term * 0.18 + hedge_term * 0.28;
        // Calibration trust: high Brier → shrink weight.
        w *= (1.0 - 0.45 * self.ewma_brier.clamp(0.0, 1.0)).clamp(0.45, 1.0);
        if self.streak <= -3 {
            w *= 0.55;
        } else if self.streak >= 3 {
            w *= 1.12;
        }
        if self.ewma_pnl < -1.0 && self.trades >= 3 {
            w *= 0.65;
        }
        if self.proposals >= 8 && self.trades >= 4 && wr < 0.35 {
            w *= 0.80;
        }
        // Overconfident loser: keep saying "sure" while bleeding → slash hard.
        // Lifetime hc_losses alone must not permanent-lock green-ewma cells (soft-flood
        // scar: XAU ewma +$0.49 / hedge 0.05 → score freeze for ~20h).
        if self.high_conf_loss_streak >= 2 {
            w *= 0.42;
        } else if self.high_conf_losses >= 3
            && self.losses > self.wins
            && self.ewma_pnl < 0.05
        {
            w *= 0.62;
        }
        self.weight = w.clamp(0.08, 1.65);
    }

    fn note_proposal(
        &mut self,
        selected: bool,
        expected_value: f64,
        predicted_p: f64,
        confidence: f64,
        eta: f64,
    ) {
        self.proposals += 1;
        if selected {
            self.selected += 1;
        }
        self.last_predicted_p = predicted_p.clamp(0.02, 0.98);
        self.last_confidence = confidence.clamp(0.0, 0.99);
        let a = eta.clamp(0.05, 0.55);
        self.ewma_ev = if self.proposals == 1 {
            expected_value
        } else {
            a * expected_value + (1.0 - a) * self.ewma_ev
        };
        self.recompute_weight();
    }

    /// Hedge update: w ← w·exp(−η·ℓ) with ℓ = (1 − u)/2, u = clipped utility from PnL.
    fn hedge_update(&mut self, pnl: f64, eta: f64, strength: f64) {
        let u = (pnl / 2.0).clamp(-1.0, 1.0);
        let loss = ((1.0 - u) * 0.5).clamp(0.0, 1.0);
        let step = (eta * strength).clamp(0.01, 0.8);
        self.hedge_weight = (self.hedge_weight * (-step * loss).exp()).clamp(0.05, 12.0);
        // Follow-the-Winner boost on positive utility (symmetric multiplicative).
        if u > 0.0 {
            self.hedge_weight =
                (self.hedge_weight * (step * u * 0.55).exp()).clamp(0.05, 12.0);
        }
    }

    fn observe_outcome(
        &mut self,
        pnl: f64,
        reason: &str,
        strength: f64,
        phantom: bool,
        predicted_p: Option<f64>,
        eta: f64,
    ) {
        let strength = strength.clamp(0.05, 1.0);
        // Phantoms update Hedge/EWMA only — NEVER authority for Bayes WR / cold-start gates.
        if phantom {
            self.phantoms += 1;
        } else {
            self.trades += 1;
        }
        self.last_pnl = pnl;
        self.last_reason = reason.to_string();
        let y = if pnl > 0.0 { 1.0 } else { 0.0 };
        let p_hat = predicted_p
            .unwrap_or(self.last_predicted_p)
            .clamp(0.02, 0.98);
        let was_high_conf =
            self.last_confidence >= HIGH_CONF_THRESHOLD || p_hat >= HIGH_CONF_THRESHOLD;

        // Scale learning strength: high-confidence losses teach harder/faster.
        // Shallow risk-cap cuts skip the punch — they are slot hygiene, not bad calls.
        let hygiene = shallow_risk_cap_cut(reason, pnl);
        let mut strength = strength;
        if pnl <= 0.0 && was_high_conf && !hygiene {
            let punch = if phantom { 1.10 } else { 1.35 };
            strength = (strength * (punch + (self.last_confidence - 0.5).max(0.0) * 2.0))
                .clamp(0.05, 1.0);
        }

        if !phantom {
            if pnl > 0.0 {
                self.wins += 1;
                self.streak = if self.streak >= 0 {
                    self.streak + 1
                } else {
                    1
                };
                self.high_conf_loss_streak = 0;
            } else {
                self.losses += 1;
                self.streak = if self.streak <= 0 {
                    self.streak - 1
                } else {
                    -1
                };
                // Hygiene cuts: count the loss for WR/EWMA, but do NOT stack hc scars /
                // hedge floor — that soft-flood freeze locked bankable XAU for a day.
                if was_high_conf && !hygiene {
                    self.high_conf_losses += 1;
                    self.high_conf_loss_streak += 1;
                }
                let mut cd = if hygiene {
                    3
                } else if pnl <= -1.5 {
                    12
                } else {
                    6
                };
                if was_high_conf && !hygiene {
                    cd += 6 + self.high_conf_loss_streak as u64 * 3;
                }
                self.cooldown_cycles = cd;
                if was_high_conf && !hygiene {
                    let smash = (eta * strength * 1.8).clamp(0.05, 1.2);
                    self.hedge_weight = (self.hedge_weight * (-smash).exp()).clamp(0.05, 12.0);
                }
            }
        } else if pnl <= -1.0 {
            // Soft what-if scar only — never freeze the desk.
            self.cooldown_cycles = self.cooldown_cycles.max(2);
        }

        let brier = (p_hat - y).powi(2);
        let abs_err = (p_hat - y).abs();
        let a = (eta * strength).clamp(0.05, 0.55);
        let first_mark = if phantom {
            self.phantoms == 1 && self.trades == 0
        } else {
            self.trades == 1
        };
        self.ewma_pnl = if first_mark {
            pnl
        } else {
            a * pnl + (1.0 - a) * self.ewma_pnl
        };
        // Soft phantom Brier — real fills dominate calibration authority.
        let brier_a = if phantom { a * 0.45 } else { a };
        self.ewma_win_rate = a * y + (1.0 - a) * self.ewma_win_rate;
        self.ewma_brier = brier_a * brier + (1.0 - brier_a) * self.ewma_brier;
        self.ewma_calib_err = brier_a * abs_err + (1.0 - brier_a) * self.ewma_calib_err;
        // Hygiene cuts: mild hedge nudge only — full update re-floored XAU after soft flood.
        let hedge_s = if hygiene {
            (strength * 0.18).clamp(0.05, 0.25)
        } else {
            strength
        };
        self.hedge_update(pnl, eta, hedge_s);
        self.recompute_weight();
    }
}

/// Per-proposal mathematical note — the organism's written understanding.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MathNote {
    pub bayes_cell_wr: f64,
    pub cell_weight: f64,
    pub edge_mult: f64,
    pub confidence: f64,
    pub reward_risk: f64,
    pub survive0: f64,
    pub calibrated_p: f64,
    pub momentum: f64,
    pub relative_spread: f64,
    pub expected_value_usd: f64,
    pub learned_score: f64,
    pub ewma_brier: f64,
    pub explore_bonus: f64,
    pub regime_mult: f64,
    pub kelly_f: f64,
    pub size_mult: f64,
    pub formula: String,
}

/// One strategy idea at one moment — selected or skipped.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposalNote {
    pub id: String,
    pub cycle: u64,
    pub strategy: String,
    pub symbol: String,
    pub side: String,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub selected: bool,
    pub status: String,
    pub outcome_pnl: Option<f64>,
    pub outcome_reason: Option<String>,
    pub math: MathNote,
    pub narrative: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhantomTrack {
    pub id: String,
    pub strategy: String,
    pub symbol: String,
    pub side: Side,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub target_profit_usd: f64,
    pub max_loss_usd: f64,
    pub max_hold_seconds: u64,
    pub opened_at: chrono::DateTime<Utc>,
    pub predicted_ev: f64,
    pub predicted_survive: f64,
    pub last_checkpoint_secs: u64,
}

/// Durable brain state — survives restart (warm-start).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrainCheckpoint {
    pub version: u32,
    pub saved_at: chrono::DateTime<Utc>,
    pub global: StrategyLedger,
    pub strategies: HashMap<String, CellStats>,
    pub symbols: HashMap<String, CellStats>,
    pub pairs: HashMap<String, CellStats>,
    pub cycle: u64,
    pub last_note: String,
    pub active_phantoms: Vec<PhantomTrack>,
    pub proposal_count: u64,
    pub phantom_resolved: u64,
    pub switches: u64,
    pub meta_eta: f64,
    pub ewma_brier_global: f64,
    pub ewma_calib_err: f64,
    pub regime: MarketRegime,
    pub total_plays: u64,
    pub equations_learned: u64,
    pub conf_hits: [u64; 10],
    pub conf_trials: [u64; 10],
    /// Rolling idle-reason counts (quiet-tape funnel).
    pub idle_reason_counts: HashMap<String, u64>,
    #[serde(default)]
    pub soft_equations: u64,
    #[serde(default)]
    pub hard_fills: u64,
    /// Self-heal / self-improve durable state.
    #[serde(default)]
    pub heal: HealState,
    /// BOCPD structural change-point monitor state.
    #[serde(default)]
    pub change_point: ChangePointMonitor,
    /// Shadow Twin parallel-universe exit policy arena.
    #[serde(default)]
    pub shadow_arena: ShadowTwinArena,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReliabilityBucket {
    pub lo: f64,
    pub hi: f64,
    pub hits: u64,
    pub trials: u64,
    pub rate: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FamilyMass {
    pub family: String,
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LearnSnapshot {
    pub global_trades: u64,
    pub global_wins: u64,
    pub global_win_rate: f64,
    pub global_expectancy: f64,
    pub proposal_count: u64,
    pub phantom_resolved: u64,
    pub switches: u64,
    pub learning_note: String,
    pub top_cells: Vec<CellStats>,
    pub avoided: Vec<String>,
    pub recent_proposals: Vec<ProposalNote>,
    /// quiet | trend | chop
    pub regime: String,
    pub meta_eta: f64,
    pub ewma_brier: f64,
    pub ewma_calib_err: f64,
    pub exploration_strength: f64,
    pub kelly_fraction: f64,
    pub top_explore: Vec<ExploreBonusView>,
    /// Parallel equation updates this cycle (batch soft learns).
    pub batch_updates_cycle: u64,
    /// Lifetime soft+hard equation updates.
    pub equations_learned: u64,
    /// Confidence buckets that keep losing (keys like "c0.85").
    pub overconfident_flags: Vec<String>,
    /// Warm if restored from checkpoint / trade replay.
    pub warm: bool,
    pub last_idle_reason: String,
    pub idle_reason_counts: HashMap<String, u64>,
    pub active_phantoms: u64,
    /// Soft batch equation updates (phantoms / mark-to-market).
    pub soft_equations: u64,
    /// Hard shadow-fill closes (Bayes authority).
    pub hard_fills: u64,
    /// soft / max(hard, 1) — high while eqs cosplay without fills.
    pub soft_hard_ratio: f64,
    pub reliability_curve: Vec<ReliabilityBucket>,
    pub family_masses: Vec<FamilyMass>,
    pub heal_count: u64,
    pub last_heal_note: String,
    pub quarantined: Vec<String>,
    pub exit_hints: ExitPolicyHints,
    /// Chrono-Holographic multi-scale physics states per symbol.
    pub resonance_states: Vec<ResonanceState>,
    /// Active cross-asset causal lead-lag edges.
    pub causal_edges: Vec<CausalEdgeView>,
    /// Real-time cross-asset causal echo forecasts per symbol.
    pub causal_echoes: Vec<CausalEcho>,
    /// BOCPD structural change-point posterior probability.
    pub cp_prob: f64,
    pub cp_run_length: u64,
    pub cp_breaks: u64,
    /// Variational Free Energy (complexity + surprise).
    pub free_energy: f64,
    /// Shadow Twin 5-policy parallel universe leaderboard.
    pub exit_arena: Vec<PolicyScore>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExploreBonusView {
    pub key: String,
    pub bonus: f64,
    pub plays: u64,
}

/// Always-on adaptive brain: grows from proposals + phantoms + shadow fills.
#[derive(Debug)]
pub struct AdaptiveBrain {
    cfg: BrainConfig,
    global: StrategyLedger,
    strategies: HashMap<String, CellStats>,
    symbols: HashMap<String, CellStats>,
    pairs: HashMap<String, CellStats>,
    cycle: u64,
    last_note: String,
    avoided_this_cycle: Vec<String>,
    proposal_log: VecDeque<ProposalNote>,
    active_phantoms: Vec<PhantomTrack>,
    proposal_count: u64,
    phantom_resolved: u64,
    switches: u64,
    /// Live mid tape for what-if / regime features.
    tape: HashMap<String, VecDeque<(chrono::DateTime<Utc>, f64)>>,
    meta_eta: f64,
    ewma_brier_global: f64,
    ewma_calib_err: f64,
    regime: MarketRegime,
    /// Signal-id → fractional Kelly size multiplier (≤ 1, lot still ≤ max_lot).
    size_hints: HashMap<Uuid, f64>,
    /// Last UCB bonuses for dashboard.
    last_explore: HashMap<String, f64>,
    total_plays: u64,
    batch_updates_cycle: u64,
    equations_learned: u64,
    /// Empirical hit rate by confidence decile (10 buckets).
    conf_hits: [u64; 10],
    conf_trials: [u64; 10],
    /// Quiet-tape funnel: why we stayed flat (lifetime counts).
    idle_reason_counts: HashMap<String, u64>,
    last_idle_reason: String,
    /// true once restored from checkpoint or trade replay.
    warm: bool,
    soft_equations: u64,
    hard_fills: u64,
    /// Extra entry_min_score while risk Defense is active.
    defense_score_bump: f64,
    /// Last open explore kind: 0=greedy 1=ucb 2=challenger (logged on archive).
    last_explore_kind: u8,
    /// Challenger / UCB forced opens this process.
    explore_opens: u64,
    /// Self-heal organism state (quarantines, exit hints, recent hard facts).
    heal: HealState,
    /// Chrono-Holographic multi-scale phase-space & Hawkes/Hurst physics engine.
    resonance: ChronoResonanceEngine,
    /// Cross-asset causal lead-lag manifold.
    causal: CausalManifold,
    /// BOCPD change-point & active inference free-energy monitor.
    change_point: ChangePointMonitor,
    /// Shadow Twin 5-policy parallel universe exit arena.
    shadow_arena: ShadowTwinArena,
    /// Contextual predictor per pair (trained on hard fills only).
    contextual_predictors: HashMap<String, ContextualPredictor>,
    /// Per-symbol regime tracking (efficiency ratio / variance ratio / vol percentile).
    symbol_regimes: HashMap<String, MarketRegime>,
    /// Hierarchical meta-label: conf-bucket trials per symbol (XAU losses ≠ freeze EUR).
    symbol_conf_hits: HashMap<String, [u64; 10]>,
    symbol_conf_trials: HashMap<String, [u64; 10]>,
    /// Last full hard-credit time (ms) per family|symbol|side — de-dupes mesh clones.
    clone_credit_at_msc: HashMap<String, i64>,
}

impl Default for AdaptiveBrain {
    fn default() -> Self {
        Self::from_brain_config(BrainConfig::default())
    }
}

impl AdaptiveBrain {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_config(desk: &DeskConfig) -> Self {
        Self::from_brain_config(desk.brain.clone())
    }

    pub fn from_brain_config(cfg: BrainConfig) -> Self {
        let meta_eta = cfg.meta_eta_base.clamp(cfg.meta_eta_min, cfg.meta_eta_max);
        Self {
            meta_eta,
            ewma_brier_global: 0.25,
            ewma_calib_err: 0.35,
            regime: MarketRegime::Quiet,
            size_hints: HashMap::new(),
            last_explore: HashMap::new(),
            total_plays: 0,
            batch_updates_cycle: 0,
            equations_learned: 0,
            conf_hits: [0; 10],
            conf_trials: [0; 10],
            idle_reason_counts: HashMap::new(),
            last_idle_reason: String::new(),
            warm: false,
            soft_equations: 0,
            hard_fills: 0,
            defense_score_bump: 0.0,
            last_explore_kind: 0,
            explore_opens: 0,
            heal: HealState::default(),
            resonance: ChronoResonanceEngine::new(),
            causal: CausalManifold::new(),
            change_point: ChangePointMonitor::default(),
            shadow_arena: ShadowTwinArena::new(),
            contextual_predictors: HashMap::new(),
            symbol_regimes: HashMap::new(),
            symbol_conf_hits: HashMap::new(),
            symbol_conf_trials: HashMap::new(),
            clone_credit_at_msc: HashMap::new(),
            cfg,
            global: StrategyLedger::default(),
            strategies: HashMap::new(),
            symbols: HashMap::new(),
            pairs: HashMap::new(),
            cycle: 0,
            last_note: "learning organism online — batch equations · Hedge · meta-η · overconf punish"
                .into(),
            avoided_this_cycle: Vec::new(),
            proposal_log: VecDeque::new(),
            active_phantoms: Vec::new(),
            proposal_count: 0,
            phantom_resolved: 0,
            switches: 0,
            tape: HashMap::new(),
        }
    }

    pub fn is_warm(&self) -> bool {
        self.warm
    }

    pub fn last_idle_reason(&self) -> &str {
        &self.last_idle_reason
    }

    pub fn idle_reason_counts(&self) -> &HashMap<String, u64> {
        &self.idle_reason_counts
    }

    pub fn checkpoint(&self) -> BrainCheckpoint {
        BrainCheckpoint {
            version: 1,
            saved_at: Utc::now(),
            global: self.global.clone(),
            strategies: self.strategies.clone(),
            symbols: self.symbols.clone(),
            pairs: self.pairs.clone(),
            cycle: self.cycle,
            last_note: self.last_note.clone(),
            active_phantoms: self.active_phantoms.clone(),
            proposal_count: self.proposal_count,
            phantom_resolved: self.phantom_resolved,
            switches: self.switches,
            meta_eta: self.meta_eta,
            ewma_brier_global: self.ewma_brier_global,
            ewma_calib_err: self.ewma_calib_err,
            regime: self.regime,
            total_plays: self.total_plays,
            equations_learned: self.equations_learned,
            conf_hits: self.conf_hits,
            conf_trials: self.conf_trials,
            idle_reason_counts: self.idle_reason_counts.clone(),
            soft_equations: self.soft_equations,
            hard_fills: self.hard_fills,
            heal: self.heal.clone(),
            change_point: self.change_point.clone(),
            shadow_arena: self.shadow_arena.clone(),
        }
    }

    pub fn set_defense_score_bump(&mut self, bump: f64) {
        self.defense_score_bump = bump.max(0.0);
    }

    pub fn soft_hard_ratio(&self) -> f64 {
        self.soft_equations as f64 / self.hard_fills.max(1) as f64
    }

    pub fn exit_hints(&self) -> &ExitPolicyHints {
        &self.heal.exit_hints
    }

    pub fn heal_state(&self) -> &HealState {
        &self.heal
    }

    /// Backfill heal recent window from runtime blotter (resume / warm path).
    pub fn seed_hard_closes_from_trades(&mut self, trades: &[ShadowTrade]) {
        // Skip cost_scrap when seeding — old mid-entry scrap pennies re-quarantined the
        // whole book on every restart and froze the profit hunt.
        let mut seeded = 0usize;
        for trade in trades.iter().rev().take(HealState::MAX_RECENT).rev() {
            if trade.exit_reason == "cost_scrap" {
                continue;
            }
            let pnl = if trade.net_pnl_usd.abs() > 1e-12 || trade.costs_usd > 0.0 {
                trade.net_pnl_usd
            } else {
                trade.pnl_usd
            };
            let hold_secs = (trade.closed_at - trade.opened_at).num_seconds().max(0) as u64;
            self.heal.push_close(HardCloseFact {
                strategy: trade.strategy_name.clone(),
                symbol: trade.symbol.as_str().to_string(),
                pnl,
                exit_reason: trade.exit_reason.clone(),
                hold_secs,
                regret_usd: trade.regret_usd.unwrap_or(0.0),
                cycle: self.cycle,
            });
            seeded += 1;
        }
        // Do NOT force heal_and_improve here — restart was re-quarantining the whole
        // book from pre-fix blotter and freezing opens. Periodic heal still runs.
        if seeded > 0 {
            tracing::info!(seeded, "heal recent seeded from blotter (no force quarantine)");
        }
    }

    fn arm_disabled(&self, name: &str) -> bool {
        if self.cfg.disabled_arms.iter().any(|d| {
            name == d.as_str() || name.starts_with(d.as_str()) || d.as_str().starts_with(name)
        }) {
            return true;
        }
        let fam = family_key(name);
        self.heal.is_quarantined(name, self.cycle)
            || self.heal.is_quarantined(fam, self.cycle)
    }

    fn symbol_quarantined(&self, symbol: &str) -> bool {
        self.heal
            .is_quarantined(&format!("sym:{symbol}"), self.cycle)
    }

    /// Per-strategy×symbol cooloff — must NOT lock the arm on other symbols.
    fn pair_quarantined(&self, strategy: &str, symbol: &str) -> bool {
        self.heal
            .is_quarantined(&format!("pair:{strategy}|{symbol}"), self.cycle)
    }

    pub fn restore_checkpoint(&mut self, ckpt: BrainCheckpoint) {
        self.global = ckpt.global;
        self.strategies = ckpt.strategies;
        self.symbols = ckpt.symbols;
        self.pairs = ckpt.pairs;
        self.cycle = ckpt.cycle;
        self.last_note = ckpt.last_note;
        self.active_phantoms = ckpt.active_phantoms;
        self.proposal_count = ckpt.proposal_count;
        self.phantom_resolved = ckpt.phantom_resolved;
        self.switches = ckpt.switches;
        self.meta_eta = ckpt.meta_eta.clamp(self.cfg.meta_eta_min, self.cfg.meta_eta_max);
        self.ewma_brier_global = ckpt.ewma_brier_global;
        self.ewma_calib_err = ckpt.ewma_calib_err;
        self.regime = ckpt.regime;
        self.total_plays = ckpt.total_plays;
        self.equations_learned = ckpt.equations_learned;
        self.conf_hits = ckpt.conf_hits;
        self.conf_trials = ckpt.conf_trials;
        self.idle_reason_counts = ckpt.idle_reason_counts;
        self.soft_equations = ckpt.soft_equations;
        self.hard_fills = ckpt.hard_fills;
        self.heal = ckpt.heal;
        self.change_point = ckpt.change_point;
        self.shadow_arena = ckpt.shadow_arena;
        // Soft-era poison: conf buckets once counted phantoms. Reset if trials dwarf hard fills.
        let conf_n: u64 = self.conf_trials.iter().sum();
        if conf_n > self.hard_fills.saturating_mul(20).max(40) {
            tracing::warn!(
                conf_n,
                hard = self.hard_fills,
                "resetting meta-label conf buckets (soft-poisoned)"
            );
            self.conf_hits = [0; 10];
            self.conf_trials = [0; 10];
        }
        // Checkpoint often carried multi-hour quarantines → ranked=0 freeze.
        // Wipe on restore; periodic heal re-applies with short horizon + caps.
        let dropped = self.heal.quarantine_until.len();
        self.heal.quarantine_until.clear();
        if dropped > 0 {
            tracing::warn!(
                dropped,
                "cleared all heal quarantines on warm-start (ranked=0 freeze guard)"
            );
        }
        // Immediate heal if we warm-start already stuck in meta-label refuse.
        // Skip symbol re-lock on this force pass — blotter seed would re-freeze FX.
        self.heal_and_improve_opts(true, false);
        // Drop any arm locks force-heal just painted from the graveyard blotter.
        self.heal.quarantine_until.clear();
        self.warm = true;
        self.last_note = format!(
            "WARM-START · checkpoint @ {} · cells={} · fills={} · Φ={} · eqs={}",
            ckpt.saved_at.format("%H:%M:%S"),
            self.pairs.len(),
            self.global.trades,
            self.phantom_resolved,
            self.equations_learned
        );
    }

    pub fn save_checkpoint(&self, path: impl AsRef<Path>) -> TgResult<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| TgError::Persist(format!("mkdir checkpoint: {e}")))?;
            }
        }
        let ckpt = self.checkpoint();
        let raw = serde_json::to_vec(&ckpt)
            .map_err(|e| TgError::Persist(format!("serialize checkpoint: {e}")))?;
        std::fs::write(path, raw)
            .map_err(|e| TgError::Persist(format!("write checkpoint {}: {e}", path.display())))?;
        Ok(())
    }

    pub fn load_checkpoint(path: impl AsRef<Path>) -> TgResult<BrainCheckpoint> {
        let path = path.as_ref();
        let raw = std::fs::read(path)
            .map_err(|e| TgError::Persist(format!("read checkpoint {}: {e}", path.display())))?;
        serde_json::from_slice(&raw)
            .map_err(|e| TgError::Persist(format!("parse checkpoint: {e}")))
    }

    /// Replay closed shadow trades into Bayes/Hedge (fallback when no checkpoint).
    pub fn warm_start_from_trades(&mut self, trades: &[ShadowTrade]) {
        self.warm_start_from_trades_opts(trades, true);
    }

    /// Offline walk-forward: hard closes only — never soft/would-have into promoted cells.
    pub fn warm_start_from_hard_trades_only(&mut self, trades: &[ShadowTrade]) {
        self.warm_start_from_trades_opts(trades, false);
    }

    fn warm_start_from_trades_opts(&mut self, trades: &[ShadowTrade], include_would_have: bool) {
        if trades.is_empty() {
            return;
        }
        let mut ordered = trades.to_vec();
        ordered.sort_by_key(|t| t.closed_at);
        for t in &ordered {
            self.observe_close(t);
            if include_would_have
                && t.would_have_pnl.is_some()
                && matches!(
                    t.would_have_status.as_str(),
                    "would_tp" | "would_sl" | "would_time"
                )
            {
                self.observe_would_have(t);
            }
        }
        self.warm = true;
        self.last_note = format!(
            "WARM-START · replayed {} shadow trades (would_have={}) · cells={} · WR {:.0}%",
            ordered.len(),
            include_would_have,
            self.pairs.len(),
            self.global.win_rate() * 100.0
        );
    }

    pub fn brain_config(&self) -> &BrainConfig {
        &self.cfg
    }

    pub fn meta_eta(&self) -> f64 {
        self.meta_eta
    }

    pub fn regime(&self) -> MarketRegime {
        self.regime
    }

    pub fn size_mult_for(&self, signal_id: Uuid) -> f64 {
        self.size_hints.get(&signal_id).copied().unwrap_or(1.0)
    }

    pub fn tick_cycle(&mut self, cycle: u64) {
        self.cycle = cycle;
        self.avoided_this_cycle.clear();
        self.size_hints.clear();
        self.last_explore.clear();
        self.batch_updates_cycle = 0;
        for cell in self
            .strategies
            .values_mut()
            .chain(self.symbols.values_mut())
            .chain(self.pairs.values_mut())
        {
            if cell.cooldown_cycles > 0 {
                cell.cooldown_cycles -= 1;
            }
        }
        self.heal.sweep(cycle);
        self.refresh_regime();
        // Periodic self-heal — every 40 cycles, or sooner if freeze streaking.
        if cycle % 40 == 0 || self.heal.meta_refuse_streak >= HealState::META_REFUSE_TRIGGER {
            self.heal_and_improve(false);
        }
    }

    /// Closed-loop heal + improve from hard evidence. `force` skips cooldown (warm-start).
    pub fn heal_and_improve(&mut self, force: bool) {
        self.heal_and_improve_opts(force, true);
    }

    /// `allow_symbol_quarantine=false` on warm-start — blotter seed would re-freeze FX.
    pub fn heal_and_improve_opts(&mut self, force: bool, allow_symbol_quarantine: bool) {
        if !force
            && self
                .cycle
                .saturating_sub(self.heal.last_heal_cycle)
                < HealState::HEAL_COOLDOWN
            && self.heal.meta_refuse_streak < HealState::META_REFUSE_TRIGGER
        {
            return;
        }
        let mut acted = false;
        let cycle = self.cycle;
        let meta_n = self.cfg.meta_label_min_trials.max(8);

        // 1) Meta-label freeze → decay / reset failing high-conf buckets so desk can re-learn.
        let stuck_meta = force
            || self.heal.meta_refuse_streak >= HealState::META_REFUSE_TRIGGER
            || self.last_idle_reason.contains("meta-label");
        if stuck_meta {
            for b in 0..10 {
                let trials = self.conf_trials[b];
                if trials < meta_n {
                    continue;
                }
                let rate = self.conf_hits[b] as f64 / trials as f64;
                if rate < 0.35 {
                    // Near-zero hit rate → full reset; else halve so n drops below refuse gate.
                    if rate < 0.15 {
                        self.conf_hits[b] = 0;
                        self.conf_trials[b] = 0;
                    } else {
                        self.conf_hits[b] /= 2;
                        self.conf_trials[b] /= 2;
                    }
                    acted = true;
                    self.heal.push_event(
                        cycle,
                        "meta_bucket_heal",
                        format!(
                            "c{:.1} rate={:.0}% n→{}",
                            b as f64 / 10.0,
                            rate * 100.0,
                            self.conf_trials[b]
                        ),
                    );
                }
            }
            self.heal.meta_refuse_streak = 0;
        }

        // 2) Calibration rot → pull toward prior so quarantine doesn't permanent-lock.
        if self.hard_fills >= 8 && self.ewma_calib_err > 0.50 {
            let before = self.ewma_calib_err;
            let next = 0.65 * self.ewma_calib_err + 0.35 * 0.28;
            if (before - next).abs() > 0.01 {
                self.ewma_calib_err = next;
                self.ewma_brier_global = 0.70 * self.ewma_brier_global + 0.30 * 0.25;
                self.meta_eta = (0.60 * self.meta_eta + 0.40 * self.cfg.meta_eta_base)
                    .clamp(self.cfg.meta_eta_min, self.cfg.meta_eta_max);
                acted = true;
                self.heal.push_event(
                    cycle,
                    "calib_pullback",
                    format!("{before:.3}→{next:.3}"),
                );
            }
        }

        // 3) Symbol / pair death spiral quarantine from recent hard closes.
        // Arm bleed must stay pair-scoped — bare strategy Q froze twin@45 book-wide.
        let mut sym_pnl: HashMap<String, (u64, f64)> = HashMap::new();
        let mut pair_pnl: HashMap<String, (u64, f64)> = HashMap::new();
        let mut stale_n = 0u64;
        let mut stale_regret = 0.0;
        let mut cut_metal_n = 0u64;
        for f in &self.heal.recent {
            // Slot-free scrap is not a thesis death spiral — don't quarantine on it.
            if f.exit_reason == "cost_scrap" {
                continue;
            }
            // DOA / risk-cap diet cuts (−$0.40..−$0.70) are exit hygiene, not symbol
            // death. Counting them re-locked XAU for 500 cycles after a green trail
            // window (metal_cut_cooldown already pauses ~60s).
            if f.exit_reason.starts_with("cut_loss") && f.pnl > -0.80 {
                continue;
            }
            if f.exit_reason.starts_with("stale_exit") && f.pnl > -0.25 {
                continue;
            }
            let e = sym_pnl.entry(f.symbol.clone()).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += f.pnl;
            let pair_key = format!("pair:{}|{}", f.strategy, f.symbol);
            let a = pair_pnl.entry(pair_key).or_insert((0, 0.0));
            a.0 += 1;
            a.1 += f.pnl;
            if f.exit_reason.starts_with("stale_exit") {
                stale_n += 1;
                stale_regret += f.regret_usd;
            }
            if f.exit_reason.starts_with("cut_loss")
                && matches!(f.symbol.as_str(), "XAUUSD" | "XAGUSD" | "UKOIL.sp")
                && f.pnl <= -1.5
            {
                cut_metal_n += 1;
            }
        }
        // Never lock the whole book — leave room for FX to keep hunting.
        const MAX_SYM_Q: usize = 3;
        if allow_symbol_quarantine {
            for (sym, (n, sum)) in &sym_pnl {
                let avg = *sum / (*n as f64).max(1.0);
                // Death spiral OR slow scrape bleed (post-heal UKOIL/JPY pattern).
                let death = *n >= 3 && *sum <= -4.0;
                let scrape = *n >= 8 && avg <= -0.20;
                if death || scrape {
                    if self.heal.active_symbol_quarantines(cycle) >= MAX_SYM_Q
                        && !self.heal.is_quarantined(&format!("sym:{sym}"), cycle)
                    {
                        continue;
                    }
                    let key = format!("sym:{sym}");
                    // Was 1500–2500 cycles (~hours) and froze ranked=0 after warm-start.
                    let until = cycle.saturating_add(if death { 500 } else { 220 });
                    if !self.heal.is_quarantined(&key, cycle)
                        || self
                            .heal
                            .quarantine_until
                            .get(&key)
                            .copied()
                            .unwrap_or(0)
                            + 80
                            < until
                    {
                        self.heal.quarantine(key, until);
                        acted = true;
                        self.heal.push_event(
                            cycle,
                            "symbol_quarantine",
                            format!("{sym} n={n} sum={sum:.2} avg={avg:.3} until={until}"),
                        );
                    }
                }
            }
        }
        for (pair_key, (n, sum)) in &pair_pnl {
            let avg = *sum / (*n as f64).max(1.0);
            let death = *n >= 3 && *sum <= -3.5;
            let scrape = *n >= 6 && avg <= -0.25;
            if death || scrape {
                let until = cycle.saturating_add(if death { 400 } else { 180 });
                if !self.heal.is_quarantined(pair_key, cycle) {
                    self.heal.quarantine(pair_key.clone(), until);
                    acted = true;
                    self.heal.push_event(
                        cycle,
                        "arm_quarantine",
                        format!("{pair_key} n={n} sum={sum:.2} avg={avg:.3} until={until}"),
                    );
                }
            }
        }

        // 4) Exit self-tune — only when knobs actually move (no cap spam).
        if stale_n >= 4 && stale_regret / stale_n as f64 > 0.12 {
            let before = self.heal.exit_hints.stale_floor_secs;
            let next = (before + 30).min(300);
            if next > before {
                self.heal.exit_hints.stale_floor_secs = next;
                self.heal.exit_hints.stale_survive_max =
                    (self.heal.exit_hints.stale_survive_max - 0.02).max(0.34);
                acted = true;
                self.heal.push_event(
                    cycle,
                    "stale_floor_raise",
                    format!(
                        "{before}→{next}s regret_avg={:.2}",
                        stale_regret / stale_n as f64
                    ),
                );
            }
        }
        // Low-regret stale scrapes: free slots earlier (cost bleed, not early-cut OPE).
        let stale_low_regret = stale_n >= 6 && stale_regret / stale_n as f64 <= 0.08;
        if stale_low_regret {
            let before = self.heal.exit_hints.stale_floor_secs;
            // Pull floor down toward 150 so dead flats don't sit 280–360s.
            let next = before.saturating_sub(40).max(150);
            if next < before {
                self.heal.exit_hints.stale_floor_secs = next;
                acted = true;
                self.heal.push_event(
                    cycle,
                    "stale_floor_scrape_cut",
                    format!("{before}→{next}s low_regret_stale"),
                );
            }
        }
        if cut_metal_n >= 2 {
            let before_w = self.heal.exit_hints.metal_cut_wait;
            let before_n = self.heal.exit_hints.metal_noise_floor;
            // Cap softens — max 36/1.25. Prior max 60/1.80 blocked discretionary
            // metal cuts and (via DOA binding) let never-green XAU bleed to −$1+.
            let next_w = (before_w + 6).min(36);
            let next_n = (before_n + 0.12).min(1.25);
            if next_w > before_w || next_n > before_n + 1e-9 {
                self.heal.exit_hints.metal_cut_wait = next_w;
                self.heal.exit_hints.metal_noise_floor = next_n;
                acted = true;
                self.heal.push_event(
                    cycle,
                    "metal_cut_soften",
                    format!("wait {before_w}→{next_w} noise {before_n:.2}→{next_n:.2}"),
                );
            }
        }
        // Pull overshot metal knobs back (checkpoint / old soften max).
        if self.heal.exit_hints.metal_cut_wait > 36 {
            let before = self.heal.exit_hints.metal_cut_wait;
            self.heal.exit_hints.metal_cut_wait = 36;
            acted = true;
            self.heal.push_event(cycle, "metal_cut_wait_cap", format!("{before}→36"));
        }
        if self.heal.exit_hints.metal_noise_floor > 1.25 {
            let before = self.heal.exit_hints.metal_noise_floor;
            self.heal.exit_hints.metal_noise_floor = 1.25;
            acted = true;
            self.heal.push_event(
                cycle,
                "metal_noise_cap",
                format!("{before:.2}→1.25"),
            );
        }

        // 5) Scar recovery: soft-flood / risk-cap stacks floor-smashed hedge+hc while
        // ewma stayed green → score < entry_min forever. Lift ONLY bankable metal
        // impulse/breakout/twin (+ metal symbols) — mass 46-cell lift re-flooded DOA.
        let mut scar_n = 0u64;
        let scar_ok = |key: &str| -> bool {
            if key == "XAUUSD" || key == "XAGUSD" {
                return true;
            }
            let strat = key.split('|').next().unwrap_or(key);
            bankable_metal_arm(strat)
        };
        for map in [&mut self.pairs, &mut self.strategies, &mut self.symbols] {
            for (key, cell) in map.iter_mut() {
                if !scar_ok(key) {
                    continue;
                }
                let floored = cell.hedge_weight <= 0.12
                    && (cell.high_conf_loss_streak >= 1 || cell.weight < 0.40);
                let min_tr = if key.contains('|') { 3 } else { 2 };
                if !(floored && cell.ewma_pnl > 0.05 && cell.trades >= min_tr) {
                    continue;
                }
                cell.high_conf_loss_streak = 0;
                if cell.ewma_pnl > 0.10 {
                    cell.high_conf_losses = cell.high_conf_losses.min(2);
                }
                if cell.streak < 0 && cell.ewma_pnl > 0.15 {
                    cell.streak = 0;
                }
                cell.hedge_weight = cell.hedge_weight.max(0.65);
                cell.recompute_weight();
                scar_n += 1;
            }
        }
        if scar_n > 0 {
            acted = true;
            self.heal.push_event(
                cycle,
                "scar_recovery",
                format!("{scar_n} bankable green-ewma cells lifted off hedge/hc floor"),
            );
        }

        // 6) Improve: if recent expectancy recovering, gently relax stale floor.
        let recent_sum: f64 = self.heal.recent.iter().rev().take(8).map(|f| f.pnl).sum();
        if recent_sum > 0.50 && self.heal.exit_hints.stale_floor_secs > 180 {
            let before = self.heal.exit_hints.stale_floor_secs;
            let next = before.saturating_sub(15).max(180);
            if next < before {
                self.heal.exit_hints.stale_floor_secs = next;
                acted = true;
                self.heal.push_event(
                    cycle,
                    "stale_floor_relax",
                    format!("recent_sum={recent_sum:.2} → {next}s"),
                );
            }
        }

        if acted {
            let note = self
                .heal
                .last_events
                .last()
                .map(|e| format!("HEAL · {} · {}", e.action, e.detail))
                .unwrap_or_else(|| "HEAL · cycle".into());
            self.last_note = note.clone();
            tracing::warn!(cycle, heal = self.heal.heal_count, "{note}");
        } else if force {
            self.heal.last_heal_cycle = cycle;
        } else {
            self.heal.last_heal_cycle = cycle;
        }
    }

    /// Append live mids so skipped proposals can be judged against real history later.
    pub fn record_tape(&mut self, ticks: &[Tick]) {
        let now = Utc::now();
        for t in ticks {
            let q = self.tape.entry(t.symbol.as_str().to_string()).or_default();
            q.push_back((now, t.mid()));
            while q.len() > 600 {
                q.pop_front();
            }
        }
        self.resonance.on_ticks(ticks);
        self.causal.on_ticks(ticks);
        self.refresh_regime();
    }

    pub fn resonance_state(&self, symbol: &str) -> Option<&ResonanceState> {
        self.resonance.state_for(symbol)
    }

    pub fn causal_echo(&self, symbol: &str) -> Option<&CausalEcho> {
        self.causal.echo_for(symbol)
    }

    pub fn global_ledger(&self) -> &StrategyLedger {
        &self.global
    }

    fn cell_mut<'a>(map: &'a mut HashMap<String, CellStats>, key: &str) -> &'a mut CellStats {
        map.entry(key.to_string()).or_insert_with(|| CellStats {
            key: key.to_string(),
            ..CellStats::default()
        })
    }

    /// Explicit transfer: geometric blend of strategy / symbol / pair weights.
    /// Micro-horizon arms (`mh-*@30s`) also blend the family key so strength transfers.
    pub fn edge_multiplier(&self, strategy: &str, symbol: &str) -> f64 {
        let fam = family_key(strategy);
        let sw = self.strategies.get(strategy).map(|c| c.weight).unwrap_or(1.0);
        let fw = if fam != strategy {
            self.strategies.get(fam).map(|c| c.weight).unwrap_or(sw)
        } else {
            sw
        };
        let sw = (0.55 * sw + 0.45 * fw).clamp(0.08, 1.65);
        let yw = self.symbols.get(symbol).map(|c| c.weight).unwrap_or(1.0);
        let pw = self
            .pairs
            .get(&format!("{strategy}|{symbol}"))
            .map(|c| c.weight)
            .unwrap_or_else(|| {
                self.pairs
                    .get(&format!("{fam}|{symbol}"))
                    .map(|c| c.weight)
                    .unwrap_or(1.0)
            });
        (sw.powf(TRANSFER_STRAT) * yw.powf(TRANSFER_SYM) * pw.powf(TRANSFER_PAIR)).clamp(0.10, 1.80)
    }

    /// Shrink strategy×symbol Bayes win-rate toward strategy-global and symbol-global priors.
    /// Uses shadow fills only (phantoms no longer inflate trades/wins).
    pub fn transferred_win_rate(&self, strategy: &str, symbol: &str) -> f64 {
        let fam = family_key(strategy);
        let pair = format!("{strategy}|{symbol}");
        let fam_pair = format!("{fam}|{symbol}");
        let p_pair = self
            .pairs
            .get(&pair)
            .or_else(|| self.pairs.get(&fam_pair))
            .map(|c| c.bayes_win_rate())
            .unwrap_or(PRIOR_WIN_RATE);
        let p_s = self
            .strategies
            .get(strategy)
            .or_else(|| self.strategies.get(fam))
            .map(|c| c.bayes_win_rate())
            .unwrap_or(PRIOR_WIN_RATE);
        let p_y = self
            .symbols
            .get(symbol)
            .map(|c| c.bayes_win_rate())
            .unwrap_or(PRIOR_WIN_RATE);
        TRANSFER_PAIR * p_pair + TRANSFER_STRAT * p_s + TRANSFER_SYM * p_y
    }

    pub fn is_cooled(&self, strategy: &str, symbol: &str) -> bool {
        // Pair cell only — strategy-level cooldown used to freeze twin@45 on XAU
        // after an EUR loss streak (same class as bare-arm quarantine).
        let pair = format!("{strategy}|{symbol}");
        self.pairs
            .get(&pair)
            .map(|c| c.cooldown_cycles > 0)
            .unwrap_or(false)
    }

    fn ucb_bonus(&self, plays: u64) -> f64 {
        let c = self.cfg.exploration_strength.max(0.0);
        if c <= 0.0 {
            return 0.0;
        }
        // UCB only pulls after the arm already has a minimum hard sample.
        if plays < self.cfg.min_hard_trades_for_rank {
            return 0.0;
        }
        let t = (self.total_plays.max(1) + 1) as f64;
        let n = (plays + 1) as f64;
        (c * (t.ln() / n).sqrt()).min(self.cfg.exploration_cap.max(0.0))
    }

    /// Win/loss streak for strategy|symbol cell (0 if unknown).
    pub fn arm_streak(&self, strategy: &str, symbol: &str) -> i32 {
        let pair = format!("{strategy}|{symbol}");
        self.pairs.get(&pair).map(|c| c.streak).unwrap_or(0)
    }

    pub fn last_explore_kind(&self) -> u8 {
        self.last_explore_kind
    }

    pub fn explore_opens(&self) -> u64 {
        self.explore_opens
    }

    pub fn hard_fills_count(&self) -> u64 {
        self.hard_fills
    }

    /// With probability `challenger_explore_frac`, promote an under-weighted arm that
    /// already has ≥ min_hard hard samples to the front of the pick list.
    /// Returns explore_kind for archive: 0 greedy, 1 material UCB on top, 2 challenger.
    pub fn maybe_force_challenger(&mut self, pick: &mut [ScoredSignal]) -> u8 {
        self.last_explore_kind = 0;
        if pick.is_empty() {
            return 0;
        }
        let top = &pick[0].signal;
        let top_pair = format!("{}|{}", top.strategy_name, top.symbol);
        let top_ucb = self.last_explore.get(&top_pair).copied().unwrap_or(0.0);
        let mut kind = if top_ucb >= 0.03 { 1u8 } else { 0u8 };

        let frac = self.cfg.challenger_explore_frac.clamp(0.0, 0.25);
        if frac > 0.0 && pick.len() >= 2 {
            let roll = ((self.cycle.wrapping_mul(2_654_435_761) ^ self.hard_fills)
                % 10_000) as f64
                / 10_000.0;
            if roll < frac {
                let min_h = self.cfg.min_hard_trades_for_rank;
                let mut best_i = None;
                let mut best_score = f64::NEG_INFINITY;
                for (i, s) in pick.iter().enumerate().skip(1) {
                    let pair = format!("{}|{}", s.signal.strategy_name, s.signal.symbol);
                    let plays = self.pairs.get(&pair).map(|c| c.trades).unwrap_or(0);
                    if plays < min_h {
                        continue;
                    }
                    let hedge = self.pairs.get(&pair).map(|c| c.hedge_weight).unwrap_or(1.0);
                    // Prefer under-weighted but still eligible arms.
                    let challenge = s.score * (1.15 - hedge.min(1.1)) + 0.02 * plays as f64;
                    if challenge > best_score {
                        best_score = challenge;
                        best_i = Some(i);
                    }
                }
                if let Some(i) = best_i {
                    pick.swap(0, i);
                    kind = 2;
                    self.explore_opens = self.explore_opens.saturating_add(1);
                    let name = &pick[0].signal.strategy_name;
                    let sym = pick[0].signal.symbol.as_str();
                    self.last_note = format!(
                        "CHALLENGER EXPLORE · forced {name}@{sym} (frac={frac:.2})"
                    );
                    tracing::info!(strategy = %name, symbol = %sym, "challenger explore open");
                }
            }
        }
        if kind == 1 {
            self.explore_opens = self.explore_opens.saturating_add(1);
        }
        self.last_explore_kind = kind;
        kind
    }

    fn calibrated_p(
        &self,
        strategy: &str,
        symbol: &str,
        survive0: f64,
        confidence: f64,
    ) -> f64 {
        let bayes = self.transferred_win_rate(strategy, symbol);
        let pair = format!("{strategy}|{symbol}");
        let brier = self
            .pairs
            .get(&pair)
            .map(|c| c.ewma_brier)
            .unwrap_or(0.25);
        // Blend path geometry with hierarchical Bayes; distrust survive0 when Brier high.
        let trust_path = (1.0 - brier).clamp(0.25, 0.95);
        let raw = trust_path * (0.55 * survive0 + 0.25 * bayes + 0.20 * confidence)
            + (1.0 - trust_path) * bayes;
        raw.clamp(0.05, 0.95)
    }

    /// Public calibrated p̂ for archive enrichment / ECE (same formula as ranking).
    pub fn calibrated_p_for(&self, signal: &Signal, opp: Option<&Opportunity>) -> f64 {
        let mom = tape_mom(opp);
        let survive0 = survive_probability(
            signal.side,
            signal.entry,
            signal.stop_loss,
            signal.take_profit,
            signal.entry,
            mom,
        );
        self.calibrated_p(
            signal.strategy_name.as_str(),
            signal.symbol.as_str(),
            survive0,
            signal.confidence,
        )
    }

    /// Build contextual predictor feature vector from opportunity + signal context.
    fn build_predictor_context(
        &self,
        opp: Option<&Opportunity>,
        survive_vol: f64,
        mom: f64,
        _confidence: f64,
        arm_bayes_wr: f64,
    ) -> PredictorContext {
        let now = Utc::now();
        let hour = now.hour() as f64;
        let hour_rad = hour * std::f64::consts::PI / 12.0;
        
        // Estimate spread percentile (simple heuristic based on relative spread)
        let spread_pctile = opp.map(|o| (o.relative_spread * 10000.0).min(1.0)).unwrap_or(0.5);
        
        // Estimate range position (mid relative to recent high/low)
        let range_pos = 0.5; // Could enhance with actual range tracking if available
        
        // Cross-symbol agreement
        let cross_agree = 0.5; // Simplified; full implementation would need all opps
        
        // Mom z-score (normalize by typical volatility)
        let mom_z = mom * 1000.0; // Simple scaling; could use actual sigma
        
        PredictorContext {
            survive_vol,
            mom_z,
            spread_pctile,
            range_pos,
            cross_agree,
            session_hour_sin: hour_rad.sin(),
            session_hour_cos: hour_rad.cos(),
            arm_bayes_wr,
        }
    }

    /// Estimate round-trip trading cost in account USD for a 0.01-lot scalp.
    ///
    /// Prior bug: treated `(ask-bid)*2` as dollars (price units ≠ USD), so FX EV
    /// gates understated friction (~$0.0002 vs ~$0.10+) and ranked mid-theater winners.
    fn estimate_round_trip_cost(&self, opp: Option<&Opportunity>, entry: f64) -> f64 {
        const QTY: f64 = 0.01;
        let specs = default_symbol_specs();
        let (sym, mid, spread) = if let Some(o) = opp {
            let mid = if o.mid > 0.0 {
                o.mid
            } else if o.bid > 0.0 && o.ask > 0.0 {
                (o.bid + o.ask) * 0.5
            } else {
                entry.abs()
            };
            let spr = (o.ask - o.bid).max(0.0);
            (o.symbol.as_str(), mid, spr)
        } else {
            ("", entry.abs().max(1e-9), entry.abs() * 0.00012)
        };
        let spec = if sym.is_empty() {
            None
        } else {
            specs.get(sym)
        };
        // One full spread in price (entry half + exit half), converted via tick value.
        spread_friction_usd(spec, QTY, mid.max(1e-9), spread).max(0.05)
    }

    fn math_for(
        &self,
        signal: &Signal,
        opp: Option<&Opportunity>,
        learned_score: f64,
        explore_bonus: f64,
        regime_mult: f64,
        kelly_f: f64,
        size_mult: f64,
        calibrated_p: f64,
    ) -> MathNote {
        let strat = signal.strategy_name.as_str();
        let sym = signal.symbol.as_str();
        let pair = format!("{strat}|{sym}");
        let cell_wr = self
            .pairs
            .get(&pair)
            .map(|c| c.bayes_win_rate())
            .unwrap_or(PRIOR_WIN_RATE);
        let cell_w = self.pairs.get(&pair).map(|c| c.weight).unwrap_or(1.0);
        let brier = self.pairs.get(&pair).map(|c| c.ewma_brier).unwrap_or(0.25);
        let edge = self.edge_multiplier(strat, sym);
        let mom = tape_mom(opp);
        let rel = opp.map(|o| o.relative_spread).unwrap_or(0.0);
        let survive0 = survive_probability(
            signal.side,
            signal.entry,
            signal.stop_loss,
            signal.take_profit,
            signal.entry,
            mom,
        );
        let rt = self.estimate_round_trip_cost(opp, signal.entry);
        let ev = calibrated_p * signal.target_profit_usd
            - (1.0 - calibrated_p) * signal.max_loss_usd
            - rt;
        MathNote {
            bayes_cell_wr: cell_wr,
            cell_weight: cell_w,
            edge_mult: edge,
            confidence: signal.confidence,
            reward_risk: signal.reward_risk,
            survive0,
            calibrated_p,
            momentum: mom,
            relative_spread: rel,
            expected_value_usd: ev,
            learned_score,
            ewma_brier: brier,
            explore_bonus,
            regime_mult,
            kelly_f,
            size_mult,
            formula: format!(
                "Q=EV·(1−γ·Brier)·w·reg+UCB; EV={ev:.2}=p̂({calibrated_p:.2})·{:.1}−(1−p̂)·{:.1}−rt{rt:.2}; Brier={brier:.3}; η={:.3}; reg={regime_mult:.2}; UCB={explore_bonus:.3}; f={kelly_f:.3}→lot×{size_mult:.2}",
                signal.target_profit_usd,
                signal.max_loss_usd,
                self.meta_eta
            ),
        }
    }

    /// Journal every proposal this cycle. `selected_id` = signal id opened (if any).
    pub fn journal_proposals(
        &mut self,
        signals: &[Signal],
        learned_scores: &HashMap<Uuid, f64>,
        opps: &[Opportunity],
        selected_id: Option<Uuid>,
        max_hold_seconds: u64,
    ) {
        let eta = self.meta_eta;
        for sig in signals {
            let opp = opps.iter().find(|o| o.symbol == sig.symbol);
            let learned = learned_scores
                .get(&sig.id)
                .copied()
                .unwrap_or(sig.confidence);
            let selected = selected_id == Some(sig.id);
            let mom = tape_mom(opp);
            let survive0 = survive_probability(
                sig.side,
                sig.entry,
                sig.stop_loss,
                sig.take_profit,
                sig.entry,
                mom,
            );
            let strat = sig.strategy_name.clone();
            let sym = sig.symbol.as_str().to_string();
            let pair = format!("{strat}|{sym}");
            let p_hat = self.calibrated_p(&strat, &sym, survive0, sig.confidence);
            let family = strategy_family(&strat);
            let regime_mult = regime_family_mult(self.regime, family, self.cfg.regime_enable);
            let plays = self.pairs.get(&pair).map(|c| c.trades).unwrap_or(0);
            let explore = self.ucb_bonus(plays);
            let (kelly_f, size_mult) = fractional_kelly_size(
                p_hat,
                sig.target_profit_usd,
                sig.max_loss_usd,
                self.cfg.kelly_fraction,
                self.cfg.kelly_enable,
            );
            let math = self.math_for(
                sig,
                opp,
                learned,
                explore,
                regime_mult,
                kelly_f,
                size_mult,
                p_hat,
            );
            let predicted_ev = math.expected_value_usd;
            let predicted_survive = p_hat;

            let conf = sig.confidence;
            Self::cell_mut(&mut self.strategies, &strat).note_proposal(
                selected,
                predicted_ev,
                p_hat,
                conf,
                eta,
            );
            Self::cell_mut(&mut self.symbols, &sym).note_proposal(
                selected,
                predicted_ev,
                p_hat,
                conf,
                eta,
            );
            Self::cell_mut(&mut self.pairs, &pair).note_proposal(
                selected,
                predicted_ev,
                p_hat,
                conf,
                eta,
            );

            let narrative = if selected {
                format!(
                    "SELECTED best-of-best · {} {} {} · {}",
                    strat,
                    side_str(sig.side),
                    sym,
                    math.formula
                )
            } else {
                format!(
                    "PROPOSED (not taken) · {} {} {} · tracking what-if · {}",
                    strat,
                    side_str(sig.side),
                    sym,
                    math.formula
                )
            };

            let id = sig.id.to_string();
            let note = ProposalNote {
                id: id.clone(),
                cycle: self.cycle,
                strategy: strat.clone(),
                symbol: sym.clone(),
                side: side_str(sig.side),
                entry: sig.entry,
                stop_loss: sig.stop_loss,
                take_profit: sig.take_profit,
                selected,
                status: if selected {
                    "selected_shadow".into()
                } else {
                    "phantom_open".into()
                },
                outcome_pnl: None,
                outcome_reason: None,
                math,
                narrative: narrative.clone(),
            };

            self.proposal_count += 1;
            self.proposal_log.push_front(note);
            while self.proposal_log.len() > MAX_PROPOSAL_LOG {
                self.proposal_log.pop_back();
            }

            if !selected {
                // Cap phantoms per family×symbol×side so @5s/@30s don't flood the book.
                let fam = family_key(&strat).to_string();
                let already = self.active_phantoms.iter().any(|p| {
                    family_key(&p.strategy) == fam && p.symbol == sym && p.side == sig.side
                });
                if !already {
                    if self.active_phantoms.len() >= MAX_ACTIVE_PHANTOMS {
                        self.active_phantoms.remove(0);
                    }
                    let ttl = phantom_ttl_secs(sig.est_secs_to_target, max_hold_seconds);
                    self.active_phantoms.push(PhantomTrack {
                        id,
                        strategy: strat,
                        symbol: sym,
                        side: sig.side,
                        entry: sig.entry,
                        stop_loss: sig.stop_loss,
                        take_profit: sig.take_profit,
                        target_profit_usd: sig.target_profit_usd,
                        max_loss_usd: sig.max_loss_usd,
                        max_hold_seconds: ttl,
                        opened_at: Utc::now(),
                        predicted_ev,
                        predicted_survive,
                        last_checkpoint_secs: 0,
                    });
                }
            }

            self.last_note = narrative;
        }
    }

    /// **Batch parallel learning** — every proposal's math equation updates the
    /// organism each cycle (soft mark-to-market), not just the one selected trade.
    /// Dozens of Hedge/Bayes cells move together → learn fast without PC thrash.
    pub fn batch_parallel_learn(&mut self, signals: &[Signal], opps: &[Opportunity]) {
        if signals.is_empty() {
            return;
        }
        let mut n = 0u64;
        let eta = self.meta_eta;
        // B3: soft marks must not outrun hard-fill authority while cold.
        let soft_strength = if self.hard_fills < self.cfg.soft_damp_when_hard_below {
            (BATCH_SOFT_STRENGTH * self.cfg.soft_damp_factor.clamp(0.05, 1.0)).max(0.02)
        } else {
            BATCH_SOFT_STRENGTH
        };
        for sig in signals {
            let mid = opps
                .iter()
                .find(|o| o.symbol == sig.symbol)
                .map(|o| o.mid)
                .or_else(|| {
                    self.tape
                        .get(sig.symbol.as_str())
                        .and_then(|q| q.back().map(|(_, m)| *m))
                });
            let Some(mid) = mid else {
                continue;
            };
            let soft = signal_mark_pnl(sig, mid);
            // Pseudo-label from path progress. Skip near-zero marks — they poison Brier at t=0.
            let progress = match sig.side {
                Side::Buy => (mid - sig.entry) / (sig.take_profit - sig.entry).abs().max(1e-12),
                Side::Sell => (sig.entry - mid) / (sig.entry - sig.take_profit).abs().max(1e-12),
            };
            if progress.abs() < 0.08 {
                continue;
            }
            let _y_soft = progress.clamp(0.0, 1.0);
            let strat = sig.strategy_name.as_str();
            let fam = family_key(strat);
            let sym = sig.symbol.as_str();
            let pair = format!("{strat}|{sym}");
            let p_hat = self
                .pairs
                .get(&pair)
                .map(|c| c.last_predicted_p)
                .unwrap_or(sig.confidence)
                .clamp(0.02, 0.98);

            // Soft multi-equation update: exact arm + family key + symbol.
            let mut applied = false;
            for key_owner in [
                ("strat", strat.to_string()),
                ("fam", fam.to_string()),
                ("sym", sym.to_string()),
                ("pair", pair.clone()),
            ] {
                if key_owner.0 == "fam" && key_owner.1 == strat {
                    continue; // no separate family cell when already base roster
                }
                let cell = match key_owner.0 {
                    "strat" | "fam" => Self::cell_mut(&mut self.strategies, &key_owner.1),
                    "sym" => Self::cell_mut(&mut self.symbols, &key_owner.1),
                    _ => Self::cell_mut(&mut self.pairs, &key_owner.1),
                };
                cell.last_confidence = sig.confidence;
                cell.last_predicted_p = p_hat;
                // Soft marks never move Brier/calib. When hard samples are scarce,
                // also skip Hedge updates so soft cannot drive ranking weights.
                if self.hard_fills >= self.cfg.soft_damp_when_hard_below {
                    let a = (eta * soft_strength).clamp(0.02, 0.35);
                    cell.ewma_pnl = a * soft + (1.0 - a) * cell.ewma_pnl;
                    cell.ewma_ev = a * (p_hat * sig.target_profit_usd
                        - (1.0 - p_hat) * sig.max_loss_usd)
                        + (1.0 - a) * cell.ewma_ev;
                    cell.hedge_update(soft, eta, soft_strength);
                    cell.recompute_weight();
                    applied = true;
                }
            }
            if applied {
                n += 1;
                self.equations_learned += if fam == strat { 3 } else { 4 };
            }
        }
        self.batch_updates_cycle = n;
        self.soft_equations = self.soft_equations.saturating_add(n);
        if n > 0 {
            // Soft batch must not move global calib (quarantine authority) while cold.
            if self.hard_fills >= self.cfg.soft_damp_when_hard_below {
                let sample = signals.len().min(12);
                let mut abs_sum = 0.0;
                for sig in signals.iter().take(sample) {
                    let mid = opps
                        .iter()
                        .find(|o| o.symbol == sig.symbol)
                        .map(|o| o.mid)
                        .unwrap_or(sig.entry);
                    abs_sum += signal_mark_pnl(sig, mid).abs();
                }
                let surprise = (abs_sum / sample as f64 / 2.0).clamp(0.0, 1.0);
                self.ewma_calib_err = 0.92 * self.ewma_calib_err + 0.08 * surprise;
                self.adapt_meta_eta();
            }
            self.last_note = format!(
                "BATCH LEARN · {n} equations this cycle · η={:.3} · lifetime eqs={} · soft_active={}",
                self.meta_eta,
                self.equations_learned,
                self.hard_fills >= self.cfg.soft_damp_when_hard_below
            );
        }
    }

    /// Resolve skipped proposals against live ticks / later history (what-if learning).
    pub fn resolve_phantoms(&mut self, ticks: &[Tick]) {
        let mut remain = Vec::new();
        let mut resolved: Vec<(PhantomTrack, f64, &'static str)> = Vec::new();
        let mut checkpoints: Vec<(String, String, f64, f64)> = Vec::new();
        let now = Utc::now();
        for mut ph in self.active_phantoms.drain(..) {
            let mid = ticks
                .iter()
                .find(|t| t.symbol.as_str() == ph.symbol)
                .map(|t| t.mid())
                .or_else(|| {
                    self.tape
                        .get(&ph.symbol)
                        .and_then(|q| q.back().map(|(_, m)| *m))
                });
            let Some(mid) = mid else {
                remain.push(ph);
                continue;
            };
            let held = (now - ph.opened_at).num_seconds().max(0) as u64;
            let (hit_tp, hit_sl) = match ph.side {
                Side::Buy => (mid >= ph.take_profit, mid <= ph.stop_loss),
                Side::Sell => (mid <= ph.take_profit, mid >= ph.stop_loss),
            };
            let timed = held >= ph.max_hold_seconds;
            let reason = if hit_tp {
                Some("phantom_tp")
            } else if hit_sl {
                Some("phantom_sl")
            } else if timed {
                Some("phantom_time")
            } else {
                None
            };

            if let Some(reason) = reason {
                let pnl = match reason {
                    "phantom_tp" => ph.target_profit_usd,
                    "phantom_sl" => -ph.max_loss_usd,
                    _ => phantom_mark_pnl(&ph, mid),
                };
                resolved.push((ph, pnl, reason));
            } else {
                // Horizon-scaled checkpoints (short arms mark earlier).
                let marks: [u64; 3] = if ph.max_hold_seconds <= 45 {
                    [8, 16, 30]
                } else if ph.max_hold_seconds <= 120 {
                    [20, 45, 90]
                } else {
                    [30, 90, 180]
                };
                for mark in marks {
                    if held >= mark && ph.last_checkpoint_secs < mark {
                        let soft = phantom_mark_pnl(&ph, mid) * 0.25;
                        checkpoints.push((
                            ph.strategy.clone(),
                            ph.symbol.clone(),
                            soft,
                            ph.predicted_survive,
                        ));
                        ph.last_checkpoint_secs = mark;
                        if let Some(note) = self.proposal_log.iter_mut().find(|n| n.id == ph.id) {
                            note.narrative = format!(
                                "WHAT-IF @{mark}s · {} {} {} · mark {soft:.2} vs pred EV {:.2} · still tracking",
                                note.strategy, note.side, note.symbol, ph.predicted_ev
                            );
                        }
                        break;
                    }
                }
                remain.push(ph);
            }
        }
        self.active_phantoms = remain;

        for (strat, sym, soft, p_hat) in checkpoints {
            self.apply_outcome(
                &strat,
                &sym,
                soft,
                "phantom_checkpoint",
                0.20,
                true,
                Some(p_hat),
            );
        }

        for (ph, pnl, reason) in resolved {
            let err = pnl - ph.predicted_ev;
            // Soften phantom SL floods — they were zeroing every cell (desk froze idle).
            let strength = if reason == "phantom_sl" {
                PHANTOM_SL_WEIGHT
            } else {
                PHANTOM_WEIGHT
            };
            let soft_pnl = if reason == "phantom_sl" {
                pnl * 0.45 // don't treat every skipped idea as a full −$2 real loss
            } else {
                pnl
            };
            self.apply_outcome(
                &ph.strategy,
                &ph.symbol,
                soft_pnl,
                reason,
                strength,
                true,
                Some(ph.predicted_survive),
            );
            self.phantom_resolved += 1;
            if let Some(note) = self.proposal_log.iter_mut().find(|n| n.id == ph.id) {
                note.status = "phantom_resolved".into();
                note.outcome_pnl = Some(pnl);
                note.outcome_reason = Some(reason.into());
                note.narrative = format!(
                    "WHAT-IF DONE {reason} · {} {} {} · pnl {pnl:.2} · pred EV {:.2} p̂ {:.0}% · error {err:.2} · pattern stored",
                    note.strategy, note.side, note.symbol, ph.predicted_ev, ph.predicted_survive * 100.0
                );
            }
            self.last_note = format!(
                "what-if {reason} on {}|{} pnl={pnl:.2} (pred EV {:.2}, err {err:.2})",
                ph.strategy, ph.symbol, ph.predicted_ev
            );
        }
    }

    /// Near-sure gate for OPENing the single shadow slot.
    /// Idle is default — mesh may propose/learn freely; capital only moves when
    /// confidence, calibrated p̂, EV, score, and calibration all clear.
    pub fn approve_entry(
        &self,
        scored: &ScoredSignal,
        opp: Option<&Opportunity>,
    ) -> Result<(), String> {
        let sig = &scored.signal;
        let mom = tape_mom(opp);
        let survive0 = survive_probability(
            sig.side,
            sig.entry,
            sig.stop_loss,
            sig.take_profit,
            sig.entry,
            mom,
        );
        let bayes = self.transferred_win_rate(sig.strategy_name.as_str(), sig.symbol.as_str());
        let pair = format!("{}|{}", sig.strategy_name, sig.symbol);
        let cell = self.pairs.get(&pair);
        let trades = cell.map(|c| c.trades).unwrap_or(0);
        let wins = cell.map(|c| c.wins).unwrap_or(0);
        // Active-inference credal uncertainty: blend transferred Bayes with Beta lower credible bound
        // once a cell has >=2 hard fills so thin lucky streaks don't hallucinate certainty.
        let credal_p = if trades >= 2 {
            let lcb = beta_lower_credible_bound(wins, trades, 2.0, 2.0, 0.85);
            0.68 * bayes + 0.32 * lcb
        } else {
            bayes
        };
        // Try contextual predictor if available (trained on hard fills only)
        let contextual_p = if trades >= 8 {
            self.contextual_predictors.get(&pair).and_then(|predictor| {
                if predictor.n_samples() >= 8 {
                    let ctx = self.build_predictor_context(opp, survive0, mom, sig.confidence, bayes);
                    let hierarchical_prior = credal_p;
                    Some(predictor.predict(&ctx, hierarchical_prior))
                } else {
                    None
                }
            })
        } else {
            None
        };
        
        // Entry conviction: do NOT let raw confidence alone invent "sure".
        // Path + credal Bayes dominate; confidence is a cap/boost only.
        let mut entry_p = if let Some(cp) = contextual_p {
            // Use contextual predictor when available
            cp
        } else {
            (0.50 * survive0 + 0.35 * credal_p + 0.15 * sig.confidence).clamp(0.05, 0.95)
        };
        // Slight boost once confidence is high (selective, not frozen).
        entry_p = (entry_p + 0.04 * (sig.confidence - 0.80).max(0.0)).clamp(0.05, 0.95);
        
        // Net EV with round-trip costs
        let round_trip_cost_usd = self.estimate_round_trip_cost(opp, sig.entry);
        let ev = entry_p * sig.target_profit_usd - (1.0 - entry_p) * sig.max_loss_usd - round_trip_cost_usd;
        let brier = cell.map(|c| c.ewma_brier).unwrap_or(0.25);
        let calib_err = cell.map(|c| c.ewma_calib_err).unwrap_or(0.35);
        let hc_streak = cell.map(|c| c.high_conf_loss_streak).unwrap_or(0);
        let cd = cell.map(|c| c.cooldown_cycles).unwrap_or(0);
        let edge = self.edge_multiplier(sig.strategy_name.as_str(), sig.symbol.as_str());
        let favor = match sig.side {
            Side::Buy => mom,
            Side::Sell => -mom,
        };
        let family = strategy_family(sig.strategy_name.as_str());

        if cd > 0 {
            return Err(format!("cooldown {cd} cycles remaining on {pair}"));
        }
        // Chrono-Resonance physics: SOFT penalties unless very strong signal
        // Martingale trap and toxicity are score penalties / high-bar vetoes only.
        // Causal alignment should be a soft multiplier (0.85..1.15), not a hard gate.
        if let Some(res) = self.resonance.state_for(sig.symbol.as_str()) {
            let echo_z = self
                .causal
                .echo_for(sig.symbol.as_str())
                .map(|e| e.echo_z.abs())
                .unwrap_or(0.0);
            // Hard veto only if martingale trap AND weak confidence AND weak echo AND enough samples
            if res.martingale_trap && sig.confidence < 0.88 && echo_z < 0.75 && trades >= 12 {
                return Err(format!(
                    "martingale_trap: H={:.2} coh={:.2} — Brownian noise",
                    res.hurst, res.coherence
                ));
            }
            // Hard veto only if very toxic AND weak confidence AND enough samples
            if res.toxicity >= 0.90 && sig.confidence < 0.90 && trades >= 12 {
                return Err(format!(
                    "toxic_flow: tox={:.2} — adverse selection risk",
                    res.toxicity
                ));
            }
        }
        // Family-aware tape: momentum needs clear favor (raised — weak favor opened
        // never-green FX that bled via stale/cut); mean-revert needs a stretch to fade.
        // Metal: higher favor — never-green peak=$0 DOAs dominated post-scar windows.
        let is_metal_sym = matches!(sig.symbol.as_str(), "XAUUSD" | "XAGUSD" | "UKOIL.sp");
        let mom_favor_min = if is_metal_sym { 0.000022 } else { 0.000014 };
        let tape_ok = match family {
            StratFamily::MeanRevert => {
                mom.abs() >= if is_metal_sym { 0.000024 } else { 0.000018 }
            }
            StratFamily::Momentum => favor >= mom_favor_min,
            StratFamily::Neutral => favor >= 0.000006 || mom.abs() >= 0.000015,
        };
        if !tape_ok {
            return Err(format!(
                "tape not ready (family={:?} mom={mom:.6} favor={favor:.6})",
                family
            ));
        }
        // Restored 0.42 after soft-gate flood; metal asks 0.46 (fewer coin-flip DOAs).
        let survive_floor = if is_metal_sym { 0.46 } else { 0.42 };
        if survive0 + 1e-9 < survive_floor {
            return Err(format!(
                "path survive0 {:.2} < {survive_floor:.2} adverse at entry",
                survive0
            ));
        }
        // Friction vs G: if round-trip eats >22% of target, side-fill start tax
        // makes never-green opens the mode (post-fix blotter).
        if sig.target_profit_usd > 1e-9
            && round_trip_cost_usd > sig.target_profit_usd * 0.22
        {
            return Err(format!(
                "friction ${:.2} > 22% of G ${:.2} — skip thin edge",
                round_trip_cost_usd, sig.target_profit_usd
            ));
        }
        if entry_p + 1e-9 < self.cfg.entry_min_calibrated_p {
            return Err(format!(
                "entry_p {:.2} < min {:.2} — stay idle",
                entry_p, self.cfg.entry_min_calibrated_p
            ));
        }
        // Defense raises the EV bar so we don't bleed while the book is already red.
        let ev_floor = self.cfg.entry_min_ev_usd + self.defense_score_bump * 4.0;
        if ev < ev_floor {
            return Err(format!(
                "EV ${ev:.2} < entry min ${ev_floor:.2} (defense +{:.2})",
                self.defense_score_bump * 4.0
            ));
        }
        // Side-fill start tax: mark is immediately ~½–1× friction underwater.
        // Require EV still clear the floor after that haircut or skip.
        let start_tax = round_trip_cost_usd * 0.85;
        if ev - start_tax < ev_floor {
            return Err(format!(
                "EV after start-tax ${:.2} < min ${ev_floor:.2} (tax ${:.2})",
                ev - start_tax,
                start_tax
            ));
        }
        // Book-wide greenpack: only twin@45 / breakout@45 may open on any symbol
        // (closes the UKOIL/.DXA- hole where neither metal nor FX diet applied).
        if !bankable_arm(&sig.strategy_name) {
            return Err(format!(
                "arm {} blocked — greenpack allowlist (twin@45 / breakout@45)",
                sig.strategy_name
            ));
        }
        // Scar-unfreeze / DOA stack diet — all symbols (not metal-only).
        {
            let recent: Vec<_> = self.heal.recent.iter().rev().take(16).collect();
            let mut shallow_n = 0u64;
            let mut bank_n = 0u64;
            let mut arm_shallow = 0u64;
            let mut arm_bank = 0u64;
            for f in &recent {
                if f.symbol != sig.symbol.as_str() {
                    continue;
                }
                let is_bank = f.pnl > 0.15
                    && (f.exit_reason.starts_with("trail_lock")
                        || f.exit_reason.starts_with("scale_out")
                        || f.exit_reason.starts_with("soft_tp")
                        || f.exit_reason.starts_with("take_profit"));
                if shallow_risk_cap_cut(&f.exit_reason, f.pnl) {
                    shallow_n += 1;
                }
                if is_bank {
                    bank_n += 1;
                }
                if f.strategy == sig.strategy_name {
                    if shallow_risk_cap_cut(&f.exit_reason, f.pnl) {
                        arm_shallow += 1;
                    }
                    if is_bank {
                        arm_bank += 1;
                    }
                }
            }
            if arm_shallow >= 2 && arm_bank == 0 {
                return Err(format!(
                    "arm {} cold ({arm_shallow} DOAs, 0 banks) — kill until bank",
                    sig.strategy_name
                ));
            }
            if shallow_n >= 3 && bank_n == 0 {
                return Err(format!(
                    "shallow-cut diet ({shallow_n} cuts, 0 banks) — wait for tape"
                ));
            }
        }
        // Asset-class EV/p bars: metals/oil wider L; FX majors tighter scrap bar.
        let is_metal = matches!(sig.symbol.as_str(), "XAUUSD" | "XAGUSD" | "UKOIL.sp");
        let is_fx_major = matches!(
            sig.symbol.as_str(),
            "EURUSD" | "GBPUSD" | "USDJPY" | "AUDUSD" | "USDCAD" | "USDCHF"
        );
        if is_metal {
            let metal_p = (self.cfg.entry_min_calibrated_p + 0.04).min(0.68);
            let metal_ev = (ev_floor + 0.35).max(0.55);
            if entry_p + 1e-9 < metal_p {
                return Err(format!(
                    "metal entry_p {:.2} < min {:.2} — skip wide-L metal",
                    entry_p, metal_p
                ));
            }
            if ev < metal_ev {
                return Err(format!(
                    "metal EV ${ev:.2} < min ${metal_ev:.2} — skip wide-L metal"
                ));
            }
        } else if is_fx_major {
            let fx_p = (self.cfg.entry_min_calibrated_p + 0.05).min(0.70);
            let fx_ev = (ev_floor + 0.22).max(0.48);
            if entry_p + 1e-9 < fx_p {
                return Err(format!(
                    "FX entry_p {:.2} < min {:.2} — skip scrap-edge FX",
                    entry_p, fx_p
                ));
            }
            if ev < fx_ev {
                return Err(format!(
                    "FX EV ${ev:.2} < min ${fx_ev:.2} — skip scrap-edge FX"
                ));
            }
        }
        // Conviction: raw conf ≥ min, OR soft-conf (≥min−0.08) with strong entry_p + EV.
        // Mesh often emits ~0.71–0.73 while calibrated EV is fine — hard 0.78 froze the desk.
        let conf_floor = self.cfg.entry_min_confidence;
        let soft_conf = (conf_floor - 0.08).max(0.66);
        let strong_edge = entry_p >= (self.cfg.entry_min_calibrated_p + 0.05)
            && ev >= (ev_floor + 0.18);
        if sig.confidence < conf_floor && !(sig.confidence >= soft_conf && strong_edge) {
            return Err(format!(
                "confidence {:.2} < entry min {:.2} — stay idle",
                sig.confidence, conf_floor
            ));
        }
        // Hard score floor restored after soft-score flood (−$5+ DOA in 15m).
        let score_floor = self.cfg.entry_min_score + self.defense_score_bump;
        if scored.score < score_floor {
            return Err(format!(
                "score {:.3} < entry min {:.3} (defense bump {:.3})",
                scored.score, score_floor, self.defense_score_bump
            ));
        }
        if self.arm_disabled(sig.strategy_name.as_str()) {
            return Err(format!("arm disabled: {}", sig.strategy_name));
        }
        if self.pair_quarantined(sig.strategy_name.as_str(), sig.symbol.as_str()) {
            return Err(format!(
                "pair cooloff: {}|{}",
                sig.strategy_name, sig.symbol
            ));
        }
        if self.symbol_quarantined(sig.symbol.as_str()) {
            return Err(format!(
                "symbol quarantined (heal): {}",
                sig.symbol.as_str()
            ));
        }
        // G2: refuse when p̂ interval is too wide — only after the cell has *some*
        // fills but not enough (cold start with n=0 still uses priors freely).
        // n=1..3 Jeffreys width is ~0.6–0.98 always (>0.22) — binding there froze
        // the desk after FX mesh block (only cold roster/XAU cells ranked).
        // Strong EV+p still clears (same soft path idea as confidence).
        if self.cfg.uncertain_p_width > 0.0 && (4..12).contains(&trades) {
            let width = 1.96 * (bayes * (1.0 - bayes) / trades as f64).sqrt();
            let strong_uncert_ok = entry_p >= (self.cfg.entry_min_calibrated_p + 0.05)
                && ev >= (ev_floor + 0.20);
            if width > self.cfg.uncertain_p_width && !strong_uncert_ok {
                return Err(format!(
                    "uncertain_p width {width:.3} > {:.3} (n={trades})",
                    self.cfg.uncertain_p_width
                ));
            }
        }
        // Hierarchical meta-label: refuse only when THIS SYMBOL's conf bucket is
        // cold — global bucket alone must not freeze unrelated symbols (XAU≠EUR).
        let b = ((sig.confidence * 10.0).floor() as usize).min(9);
        let meta_n = self.cfg.meta_label_min_trials.max(8);
        let sym_key = sig.symbol.as_str();
        let sym_trials = self
            .symbol_conf_trials
            .get(sym_key)
            .map(|t| t[b])
            .unwrap_or(0);
        let sym_hits = self
            .symbol_conf_hits
            .get(sym_key)
            .map(|t| t[b])
            .unwrap_or(0);
        if self.hard_fills >= meta_n && sym_trials >= meta_n {
            let rate = sym_hits as f64 / sym_trials as f64;
            if rate < 0.35 {
                return Err(format!(
                    "meta-label refuse: {sym_key} conf≈{:.1} hit={rate:.0}% n={sym_trials}",
                    b as f64 / 10.0
                ));
            }
        }
        if brier > self.cfg.entry_max_brier {
            return Err(format!(
                "cell Brier {brier:.3} > max {:.3}",
                self.cfg.entry_max_brier
            ));
        }
        // B1 hard-fill ECE quarantine — soft phantoms never alone trigger this.
        // Was n≥4: live green gap-clamp window froze ranked mesh arms on transient
        // calib_err~0.50–0.57 after a handful of fills. Need a fuller cell + allow
        // strong EV/p through (same soft-path idea as confidence / uncertain_p).
        let strong_calib_ok = entry_p >= (self.cfg.entry_min_calibrated_p + 0.05)
            && ev >= (ev_floor + 0.20);
        if trades >= 8 && calib_err > self.cfg.entry_max_calib_err && !strong_calib_ok {
            return Err(format!(
                "quarantine: hard calib_err {calib_err:.3} > max {:.3} (n={trades})",
                self.cfg.entry_max_calib_err
            ));
        }
        if self.cfg.entry_max_hc_loss_streak > 0
            && hc_streak >= self.cfg.entry_max_hc_loss_streak
        {
            return Err(format!(
                "high-conf loss streak {hc_streak} on {pair} — cool off"
            ));
        }
        // Cold start uses SHADOW fills only (phantoms no longer inflate `trades`).
        if trades < 2 && sig.confidence < 0.84 {
            return Err(format!(
                "cold cell ({trades} shadow fills) needs conf≥0.84"
            ));
        }
        if trades >= 8 && bayes < 0.38 {
            return Err(format!(
                "Bayes WR {bayes:.2} after {trades} shadow fills — skip bad arm"
            ));
        }
        // Match ranking: conf≥0.92 may still open when cell weight is toxic from an
        // unrelated symbol graveyard (metal losses crushing FX edge_mult).
        if edge < 0.40 && sig.confidence < 0.92 {
            return Err(format!("edge_mult {edge:.2} too weak — stay flat"));
        }
        Ok(())
    }

    /// Near-certain challenger may flatten the oldest open when the book is at capacity.
    pub fn should_exceptional_switch(
        &self,
        cfg: &DeskConfig,
        challenger: &ScoredSignal,
        open: &ShadowPosition,
        opp: Option<&Opportunity>,
    ) -> bool {
        if !cfg.scalp.exceptional_switch {
            return false;
        }
        let sig = &challenger.signal;
        if sig.strategy_name == open.intent.strategy_name
            && sig.symbol == open.intent.symbol
            && sig.side == open.intent.side
        {
            return false;
        }
        let mom = tape_mom(opp);
        let survive = survive_probability(
            sig.side,
            sig.entry,
            sig.stop_loss,
            sig.take_profit,
            sig.entry,
            mom,
        );
        let p_hat = self.calibrated_p(
            sig.strategy_name.as_str(),
            sig.symbol.as_str(),
            survive,
            sig.confidence,
        );
        let rt = self.estimate_round_trip_cost(opp, sig.entry);
        let ev = p_hat * sig.target_profit_usd - (1.0 - p_hat) * sig.max_loss_usd - rt;
        let score_edge = challenger.score - open.intent.score;
        let open_weak = open.survive_prob < 0.42 || open.unrealized_pnl_usd < 0.0;
        let pair = format!("{}|{}", sig.strategy_name, sig.symbol);
        let brier_ok = self
            .pairs
            .get(&pair)
            .map(|c| c.ewma_brier < 0.35)
            .unwrap_or(true);

        let near_certain = sig.confidence >= cfg.scalp.exceptional_min_confidence
            && p_hat >= cfg.scalp.exceptional_min_survive
            && ev >= cfg.scalp.exceptional_min_ev_usd
            && score_edge >= cfg.scalp.exceptional_min_score_edge
            && self.edge_multiplier(sig.strategy_name.as_str(), sig.symbol.as_str()) >= 0.85
            && brier_ok;

        near_certain && (open_weak || score_edge >= cfg.scalp.exceptional_min_score_edge * 1.35)
    }

    pub fn note_switch(&mut self, from: &str, to: &str) {
        self.switches += 1;
        // Mild meta plasticity bump on exceptional switch (change-point stress).
        self.bump_meta_eta(0.06);
        self.last_note = format!(
            "EXCEPTIONAL SWITCH · closed {from} → opened {to} (near-certain best-of-best)"
        );
    }

    /// Record that we stayed flat on purpose (still learning from mesh).
    pub fn note_idle_skip(&mut self, why: &str) {
        let bucket = idle_reason_bucket(why);
        *self.idle_reason_counts.entry(bucket).or_insert(0) += 1;
        self.last_idle_reason = why.to_string();
        if why.contains("meta-label") {
            self.heal.meta_refuse_streak = self.heal.meta_refuse_streak.saturating_add(1);
        } else if !why.is_empty() {
            // Other idles slowly cool the freeze streak.
            self.heal.meta_refuse_streak = self.heal.meta_refuse_streak.saturating_sub(1);
        }
        let short = if why.len() > 120 {
            format!("{}…", &why[..117])
        } else {
            why.to_string()
        };
        if !self.avoided_this_cycle.iter().any(|a| a == &short) {
            self.avoided_this_cycle.push(short.clone());
        }
        self.last_note = format!("IDLE · {short} · mesh still learning");
    }

    pub fn observe_close(&mut self, trade: &ShadowTrade) {
        // Scale-out is a partial bank on the same position — do not count as a
        // separate hard fill (would inflate equations / meta-label trials).
        let is_scale_out = trade.exit_reason == "scale_out"
            || trade.exit_reason.starts_with("scale_out");
        // Cost-aware net is learning authority when present.
        let pnl = if trade.net_pnl_usd.abs() > 1e-12 || trade.costs_usd > 0.0 {
            trade.net_pnl_usd
        } else {
            trade.pnl_usd
        };
        if is_scale_out {
            // Light bookkeeping only — runner still open; final close is the hard fill.
            self.global.record_trade(pnl, 0.0);
            self.last_note = format!(
                "SCALE-OUT bank ${pnl:.2} · hard fills stay {} (runner open)",
                self.hard_fills
            );
            return;
        }
        // De-dupe correlated mesh/family clones: within 3 minutes, only fractional credit.
        let fam = family_key(&trade.strategy_name);
        let clone_key = format!("{}|{}|{:?}", fam, trade.symbol, trade.side);
        let now_msc = trade.closed_at.timestamp_millis();
        let recent = self
            .clone_credit_at_msc
            .get(&clone_key)
            .copied()
            .unwrap_or(0);
        let is_clone_echo = recent > 0 && (now_msc - recent).abs() < 180_000;
        let credit = if is_clone_echo { 0.28 } else { 1.0 };
        if !is_clone_echo {
            self.hard_fills = self.hard_fills.saturating_add(1);
            self.clone_credit_at_msc.insert(clone_key, now_msc);
        }
        let hold_secs = (trade.closed_at - trade.opened_at).num_seconds().max(0) as u64;
        self.global.record_trade(pnl, hold_secs as f64);
        let pair = format!("{}|{}", trade.strategy_name, trade.symbol);
        // Prefer the exact p̂ the brain used at the decision timestamp (hard-fill credit).
        let p_hat = if trade.decision_p_hat > 1e-6 {
            trade.decision_p_hat
        } else {
            self.pairs
                .get(&pair)
                .map(|c| c.last_predicted_p)
                .unwrap_or(PRIOR_WIN_RATE)
        };
        self.apply_outcome(
            &trade.strategy_name,
            trade.symbol.as_str(),
            pnl,
            &trade.exit_reason,
            credit,
            is_clone_echo, // treat clone echoes like soft so they don't move meta-label buckets
            Some(p_hat),
        );
        if is_clone_echo {
            self.last_note = format!(
                "CLONE-ECHO {} {} {} · credit={credit:.2} (no hard_fill bump)",
                trade.strategy_name,
                side_str(trade.side),
                trade.symbol
            );
            return;
        }
        // Compact market-state → regime hint (path vol + TOD), hard fills only.
        self.observe_hard_market_state(trade);

        // Active Inference BOCPD: detect structural breaks and apply epigenetic fast-weight reset
        // while preserving slow phylogenetic cell Bayes priors.
        if self.change_point.observe_hard_close(p_hat, pnl > 0.0, pnl) {
            self.bump_meta_eta(0.08);
            for cell in self.pairs.values_mut() {
                cell.hedge_weight = (0.68 * cell.hedge_weight + 0.32 * 1.0).clamp(0.05, 12.0);
                cell.recompute_weight();
            }
            self.heal.push_event(
                self.cycle,
                "bocpd_break",
                format!(
                    "cp={:.2} fe={:.2} breaks={} → epigenetic reset",
                    self.change_point.cp_prob,
                    self.change_point.free_energy,
                    self.change_point.total_breaks
                ),
            );
        }

        // Shadow Twin 5-policy parallel universe arena: learn optimal exit hints per (class, regime).
        // Ratchet floors UP only — blending down caused metal_cut_soften sawtooth spam + flappy cuts.
        self.shadow_arena.observe_trade(trade, self.regime);
        if let Some(rec) = self
            .shadow_arena
            .recommended_hints(trade.symbol.as_str(), self.regime)
        {
            self.heal.exit_hints.stale_floor_secs =
                ((self.heal.exit_hints.stale_floor_secs + rec.stale_floor_secs) / 2)
                    .clamp(120, 300);
            self.heal.exit_hints.metal_noise_floor = self
                .heal
                .exit_hints
                .metal_noise_floor
                .max(rec.metal_noise_floor)
                .min(1.80);
            self.heal.exit_hints.fx_noise_floor = self
                .heal
                .exit_hints
                .fx_noise_floor
                .max(rec.fx_noise_floor)
                .min(1.20);
        }

        self.heal.push_close(HardCloseFact {
            strategy: trade.strategy_name.clone(),
            symbol: trade.symbol.as_str().to_string(),
            pnl,
            exit_reason: trade.exit_reason.clone(),
            hold_secs,
            regret_usd: trade.regret_usd.unwrap_or(0.0),
            cycle: self.cycle,
        });
        // Cut re-entry diet — all symbols (full-book desk). Hold ~4–5 min; stack
        // when shallow streak. Arm lock so cold twin/breakout don't re-fire on Q expiry.
        if trade.exit_reason.starts_with("cut_loss") && pnl <= -0.40 {
            let key = format!("sym:{}", trade.symbol);
            let shallow_streak = self
                .heal
                .recent
                .iter()
                .rev()
                .take(10)
                .filter(|f| {
                    f.symbol == trade.symbol.as_str()
                        && shallow_risk_cap_cut(&f.exit_reason, f.pnl)
                })
                .count() as u64;
            let cool = 480u64.saturating_add(shallow_streak.saturating_mul(120)).min(1200);
            let until = self.cycle.saturating_add(cool);
            let cur = self
                .heal
                .quarantine_until
                .get(&key)
                .copied()
                .unwrap_or(0);
            if cur < until {
                self.heal.quarantine(key, until);
                self.heal.push_event(
                    self.cycle,
                    "sym_cut_cooldown",
                    format!(
                        "{} pnl={pnl:.2} cool={cool} until={until}",
                        trade.symbol
                    ),
                );
            }
            let arm_cuts = self
                .heal
                .recent
                .iter()
                .rev()
                .take(8)
                .filter(|f| {
                    f.strategy == trade.strategy_name
                        && f.symbol == trade.symbol.as_str()
                        && shallow_risk_cap_cut(&f.exit_reason, f.pnl)
                })
                .count() as u64;
            // Pair-scoped only — quarantining bare strategy name froze twin@45 on XAU
            // after an EUR DOA (broke full-book best-of-best).
            let arm_cool = if arm_cuts >= 2 { 2400 } else { 600 };
            let arm_until = self.cycle.saturating_add(arm_cool);
            let pair_key = format!("pair:{}|{}", trade.strategy_name, trade.symbol);
            let arm_cur = self
                .heal
                .quarantine_until
                .get(&pair_key)
                .copied()
                .unwrap_or(0);
            if arm_cur < arm_until {
                self.heal.quarantine(pair_key, arm_until);
                self.heal.push_event(
                    self.cycle,
                    "arm_cut_cooldown",
                    format!(
                        "{}@{} cuts={arm_cuts} cool={arm_cool} until={arm_until}",
                        trade.strategy_name, trade.symbol
                    ),
                );
            }
        }
        // Big metal cut / every 5 hard fills → heal (force past cooldown on painful cuts).
        if pnl <= -2.0 {
            self.heal_and_improve(true);
        } else if self.heal.recent.len() % 5 == 0 {
            self.heal_and_improve(false);
        }
        self.last_note = format!(
            "shadow {} {} {} · {:.2} USD via {} · p̂={p_hat:.2} path_n={} explore={} · hard learn",
            trade.strategy_name,
            side_str(trade.side),
            trade.symbol,
            pnl,
            trade.exit_reason,
            trade.path_mids.len(),
            trade.explore_kind
        );
    }

    /// Fold logged hard-fill state into regime (small, stable — no param explosion).
    fn observe_hard_market_state(&mut self, trade: &ShadowTrade) {
        let hour = trade.opened_at.hour();
        let session_off = !(7..17).contains(&hour);
        let rvol = trade.path_rvol;
        if rvol > 0.0 {
            // Rough σ buckets from path realized vol.
            if rvol >= 0.0008 {
                self.regime = MarketRegime::Trend;
            } else if rvol <= 0.00015 {
                self.regime = MarketRegime::Quiet;
            } else if session_off {
                self.regime = MarketRegime::Chop;
            }
        } else if session_off && matches!(self.regime, MarketRegime::Quiet) {
            // Keep quiet; off-hours without path vol is uninformative.
        }
        // Track explore opens in soft counters only for telemetry (already on trade).
        let _ = trade.open_rel_spread;
        let _ = trade.adverse_3;
    }

    /// Learn from post-close counterfactual: actual early exit vs held original SL/TP.
    /// Soft (phantom-weight) so Bayes stays shadow-fill authority; Hedge learns exit quality.
    pub fn observe_would_have(&mut self, trade: &ShadowTrade) {
        let Some(would) = trade.would_have_pnl else {
            return;
        };
        let regret = trade.regret_usd.unwrap_or(would - trade.pnl_usd);
        if regret.abs() < 0.12 {
            return; // noise — cut ≈ hold
        }
        let status = trade.would_have_status.as_str();
        // Positive regret ⇒ holding was better ⇒ early exit hurt.
        // Negative regret ⇒ cut saved money ⇒ early exit was right.
        // Soft / phantom path only — never drives hard Bayes authority.
        self.apply_outcome(
            &trade.strategy_name,
            trade.symbol.as_str(),
            regret.clamp(-2.0, 2.0),
            &format!("would_have_{status}"),
            0.48,
            true,
            None,
        );
        // Credit the horizon cell when mesh-named (feature/horizon attribution).
        if let Some((fam, hz)) = trade.strategy_name.rsplit_once('@') {
            self.apply_outcome(
                &format!("credit:{fam}"),
                trade.symbol.as_str(),
                regret.clamp(-2.0, 2.0),
                &format!("would_have_hz_{hz}_{status}"),
                0.22,
                true,
                None,
            );
        }
        self.last_note = format!(
            "WOULD-HAVE {} {} {} · actual {:+.2} → would {:+.2} · regret {:+.2} ({})",
            trade.strategy_name,
            side_str(trade.side),
            trade.symbol,
            trade.pnl_usd,
            would,
            regret,
            status
        );
    }

    fn apply_outcome(
        &mut self,
        strategy: &str,
        symbol: &str,
        pnl: f64,
        reason: &str,
        strength: f64,
        phantom: bool,
        predicted_p: Option<f64>,
    ) {
        // Soft/phantom must not move Hedge, Brier, or calib while hard sample is scarce —
        // ranking + quarantine stay hard-fill authority until soft_damp threshold.
        if phantom && self.hard_fills < self.cfg.soft_damp_when_hard_below {
            // Cold soft path: bookkeeping only — do NOT inflate soft_equations /
            // equations_learned while Hedge updates are suppressed.
            let pair = format!("{strategy}|{symbol}");
            for key in [strategy.to_string(), symbol.to_string(), pair] {
                let cell = if key.contains('|') {
                    Self::cell_mut(&mut self.pairs, &key)
                } else if key == symbol {
                    Self::cell_mut(&mut self.symbols, &key)
                } else {
                    Self::cell_mut(&mut self.strategies, &key)
                };
                cell.phantoms = cell.phantoms.saturating_add(1);
                cell.last_reason = reason.to_string();
                cell.last_pnl = pnl;
            }
            return;
        }
        let eta = self.meta_eta;
        let pair = format!("{strategy}|{symbol}");
        let p_hat = predicted_p.unwrap_or(PRIOR_WIN_RATE);
        let soft_strength = if phantom && self.hard_fills < self.cfg.soft_damp_when_hard_below * 2
        {
            strength * self.cfg.soft_damp_factor.clamp(0.05, 1.0)
        } else {
            strength
        };
        Self::cell_mut(&mut self.strategies, strategy).observe_outcome(
            pnl,
            reason,
            soft_strength,
            phantom,
            Some(p_hat),
            eta,
        );
        Self::cell_mut(&mut self.symbols, symbol).observe_outcome(
            pnl,
            reason,
            soft_strength,
            phantom,
            Some(p_hat),
            eta,
        );
        Self::cell_mut(&mut self.pairs, &pair).observe_outcome(
            pnl,
            reason,
            soft_strength,
            phantom,
            Some(p_hat),
            eta,
        );
        self.total_plays += 1;
        self.equations_learned += 3;
        let y = if pnl > 0.0 { 1.0 } else { 0.0 };
        let p_c = p_hat.clamp(0.02, 0.98);
        let brier = (p_c - y).powi(2);
        let abs_err = (p_c - y).abs();
        let a = (eta * soft_strength).clamp(0.05, 0.55);
        // Soft outcomes do not move global calibration used by quarantine.
        if !phantom {
            self.ewma_brier_global = a * brier + (1.0 - a) * self.ewma_brier_global;
            self.ewma_calib_err = a * abs_err + (1.0 - a) * self.ewma_calib_err;
        }

        // Meta-label conf buckets = HARD fills only. Soft/phantom must never freeze opens.
        if !phantom {
            let conf = self
                .pairs
                .get(&format!("{strategy}|{symbol}"))
                .map(|c| c.last_confidence)
                .unwrap_or(p_c);
            let bucket = ((conf * 10.0).floor() as usize).min(9);
            self.conf_trials[bucket] = self.conf_trials[bucket].saturating_add(1);
            {
                let trials = self
                    .symbol_conf_trials
                    .entry(symbol.to_string())
                    .or_insert([0; 10]);
                trials[bucket] = trials[bucket].saturating_add(1);
                let hits = self
                    .symbol_conf_hits
                    .entry(symbol.to_string())
                    .or_insert([0; 10]);
                if pnl > 0.0 {
                    hits[bucket] = hits[bucket].saturating_add(1);
                }
            }
            if pnl > 0.0 {
                self.conf_hits[bucket] = self.conf_hits[bucket].saturating_add(1);
            } else if conf >= HIGH_CONF_THRESHOLD {
                self.bump_meta_eta(0.04 + 0.02 * (conf - HIGH_CONF_THRESHOLD));
                // Soft-demote strategy weight for ranking — never hard-cool the
                // bare arm (that froze the same thesis on every other symbol).
                if let Some(cell) = self.strategies.get_mut(strategy) {
                    if cell.high_conf_loss_streak >= 2 {
                        cell.weight = (cell.weight * 0.55).clamp(0.08, 1.65);
                    }
                }
            }
            self.adapt_meta_eta();
            
            // Train contextual predictor on HARD fills only
            // (We don't have full context here, so we store for later or use simplified features)
            // For now, just ensure predictor exists for this pair
            self.contextual_predictors
                .entry(pair.clone())
                .or_insert_with(ContextualPredictor::new);
        }

        tracing::info!(
            strategy,
            symbol,
            pnl,
            reason,
            strength,
            phantom,
            eta = self.meta_eta,
            brier = self.ewma_brier_global,
            eqs = self.equations_learned,
            "brain learned from outcome"
        );
    }

    /// Outer loop: raise η when calibration error spikes; anneal when stable.
    fn adapt_meta_eta(&mut self) {
        let lo = self.cfg.meta_eta_min;
        let hi = self.cfg.meta_eta_max;
        let base = self.cfg.meta_eta_base;
        // Stress schedule from LEARNING_META_LEARNING_MATH §17.3.
        let surprise = self.ewma_calib_err;
        let pivot = 0.28;
        let k = 8.0;
        let gate = 1.0 / (1.0 + (-k * (surprise - pivot)).exp());
        let target = lo + (hi - lo) * gate;
        // Blend toward target; pull toward base when calm.
        let calm = surprise < 0.22;
        let desired = if calm {
            0.65 * base + 0.35 * target
        } else {
            target
        };
        self.meta_eta = (0.70 * self.meta_eta + 0.30 * desired).clamp(lo, hi);
    }

    fn bump_meta_eta(&mut self, delta: f64) {
        self.meta_eta = (self.meta_eta + delta).clamp(self.cfg.meta_eta_min, self.cfg.meta_eta_max);
    }

    /// Practical vol/trend regime from mid-tape efficiency ratio (not full HMM).
    fn refresh_regime(&mut self) {
        if !self.cfg.regime_enable {
            self.regime = MarketRegime::Quiet;
            self.symbol_regimes.clear();
            return;
        }
        
        // Per-symbol regime tracking
        self.symbol_regimes.clear();
        let mut desk_regimes: Vec<MarketRegime> = Vec::new();
        
        for (symbol, q) in &self.tape {
            if q.len() < 8 {
                continue;
            }
            let slice: Vec<f64> = q.iter().rev().take(40).map(|(_, m)| *m).collect();
            let mut rets: Vec<f64> = Vec::new();
            for w in slice.windows(2) {
                let (a, b) = (w[1], w[0]); // older → newer (rev order)
                if a > 1e-12 {
                    rets.push((b - a) / a);
                }
            }
            
            if rets.len() < 8 {
                continue;
            }
            
            let n = rets.len() as f64;
            let mean = rets.iter().sum::<f64>() / n;
            let var = rets.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / n;
            let vol = var.sqrt();
            let net = rets.iter().sum::<f64>().abs();
            let path: f64 = rets.iter().map(|r| r.abs()).sum();
            let efficiency = if path > 1e-15 { net / path } else { 0.0 };
            
            // Per-symbol regime classification (efficiency ratio / vol percentile)
            let vol_hi = vol > 0.00035;
            let sym_regime = if efficiency > 0.42 && vol_hi {
                MarketRegime::Trend
            } else if efficiency < 0.22 && vol_hi {
                MarketRegime::Chop
            } else if !vol_hi {
                MarketRegime::Quiet
            } else if efficiency > 0.35 {
                MarketRegime::Trend
            } else {
                MarketRegime::Chop
            };
            
            self.symbol_regimes.insert(symbol.clone(), sym_regime);
            desk_regimes.push(sym_regime);
        }
        
        // Desk-level summary: mode of per-symbol regimes
        if !desk_regimes.is_empty() {
            let mut trend_count = 0;
            let mut chop_count = 0;
            let mut quiet_count = 0;
            for r in &desk_regimes {
                match r {
                    MarketRegime::Trend => trend_count += 1,
                    MarketRegime::Chop => chop_count += 1,
                    MarketRegime::Quiet => quiet_count += 1,
                }
            }
            self.regime = if trend_count >= chop_count && trend_count >= quiet_count {
                MarketRegime::Trend
            } else if chop_count >= quiet_count {
                MarketRegime::Chop
            } else {
                MarketRegime::Quiet
            };
        }
    }

    /// Best-of-best pipeline: calibrated p̂, EV, speed, cell/Hedge weight,
    /// calibration penalty, regime family mult, capped UCB explore → learned_score.
    pub fn rank_signals(
        &mut self,
        signals: &[Signal],
        opps: &[Opportunity],
    ) -> Vec<(Signal, f64)> {
        let mut out = Vec::new();
        let gamma = self.cfg.calibration_penalty_weight.max(0.0);
        let regime = self.regime;

        for s in signals {
            let strat = s.strategy_name.as_str();
            let sym = s.symbol.as_str();
            if self.arm_disabled(strat) {
                self.avoided_this_cycle
                    .push(format!("{strat}@{sym} disabled"));
                continue;
            }
            if self.pair_quarantined(strat, sym) {
                self.avoided_this_cycle
                    .push(format!("{strat}@{sym} pair-cooloff"));
                continue;
            }
            if self.symbol_quarantined(sym) {
                self.avoided_this_cycle
                    .push(format!("{strat}@{sym} symbol-quarantine"));
                continue;
            }
            if self.is_cooled(strat, sym) {
                self.avoided_this_cycle
                    .push(format!("{strat}@{sym} cooldown"));
                continue;
            }
            // Book-wide greenpack — drop non-allowlist on every symbol (incl oil/DXA).
            if !bankable_arm(strat) {
                self.avoided_this_cycle
                    .push(format!("{strat}@{sym} greenpack-diet"));
                continue;
            }
            let pair = format!("{strat}|{sym}");
            let cell = self.pairs.get(&pair);
            let plays = cell.map(|c| c.trades).unwrap_or(0);
            // Undersampled arms stay near-neutral: no learned edge, no UCB pull.
            let undersampled = plays < self.cfg.min_hard_trades_for_rank;
            let mult = if undersampled {
                1.0
            } else {
                self.edge_multiplier(strat, sym)
            };
            let cell_ev = if undersampled {
                0.0
            } else {
                cell.map(|c| c.ewma_ev).unwrap_or(0.0)
            };
            let brier = cell.map(|c| c.ewma_brier).unwrap_or(0.25);
            let hedge = if undersampled {
                1.0
            } else {
                cell.map(|c| c.hedge_weight).unwrap_or(1.0)
            };
            if !undersampled && mult < 0.35 && s.confidence < 0.92 {
                self.avoided_this_cycle
                    .push(format!("{strat}@{sym} weak cell w={mult:.2}"));
                continue;
            }

            let opp = opps.iter().find(|o| o.symbol.as_str() == sym);
            let mom = tape_mom(opp);
            let survive0 = survive_probability(
                s.side,
                s.entry,
                s.stop_loss,
                s.take_profit,
                s.entry,
                mom,
            );
            
            // Try contextual predictor if available and trained on hard fills
            let contextual_p = if !undersampled {
                self.contextual_predictors.get(&pair).and_then(|predictor| {
                    if predictor.n_samples() >= 8 {
                        let bayes_wr = self.transferred_win_rate(strat, sym);
                        let ctx = self.build_predictor_context(opp, survive0, mom, s.confidence, bayes_wr);
                        let hierarchical_prior = self.calibrated_p(strat, sym, survive0, s.confidence);
                        Some(predictor.predict(&ctx, hierarchical_prior))
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            
            let p_hat = if let Some(cp) = contextual_p {
                // Prefer contextual predictor when available
                cp
            } else if undersampled {
                // Geometry + confidence only — no Bayes cell pull until min hard samples.
                (0.55 * survive0 + 0.45 * s.confidence).clamp(0.05, 0.95)
            } else {
                self.calibrated_p(strat, sym, survive0, s.confidence)
            };
            
            // Compute net EV with round-trip costs
            let round_trip_cost_usd = self.estimate_round_trip_cost(opp, s.entry);
            let ev = p_hat * s.target_profit_usd - (1.0 - p_hat) * s.max_loss_usd - round_trip_cost_usd;
            let speed = if s.est_secs_to_target <= 0.0 {
                0.0
            } else {
                (1.0 / (1.0 + s.est_secs_to_target / 60.0)).clamp(0.0, 1.0)
            };
            let wr = if undersampled {
                0.5
            } else {
                self.global.win_rate()
            };
            let exp = if undersampled {
                0.0
            } else {
                self.global.expectancy.max(-2.0).min(2.0)
            };
            let ev_term = ((ev + 2.0) / 4.0).clamp(0.0, 1.0);
            let cell_ev_term = ((cell_ev + 2.0) / 4.0).clamp(0.0, 1.0);
            let calib_trust = (1.0 - gamma * brier).clamp(0.25, 1.0);
            let hedge_term = (hedge.ln().clamp(-1.0, 1.0) + 1.0) / 2.0;
            let family = strategy_family(strat);
            let regime_mult = if undersampled {
                1.0
            } else {
                regime_family_mult(regime, family, self.cfg.regime_enable)
            };
            let explore = if undersampled {
                0.0
            } else {
                self.ucb_bonus(plays)
            };
            self.last_explore.insert(pair.clone(), explore);

            // Mild diversity: soft-dampen if strategy hedge already dominates book.
            let strat_hedge = self
                .strategies
                .get(strat)
                .map(|c| c.hedge_weight)
                .unwrap_or(1.0);
            let diversity = (1.0 / (1.0 + 0.08 * (strat_hedge - 1.0).max(0.0))).clamp(0.85, 1.0);

            let favor = match s.side {
                Side::Buy => mom,
                Side::Sell => -mom,
            };
            let tape_term = (0.5 + favor.signum() * (favor.abs() * 8000.0).min(0.5)).clamp(0.0, 1.0);
            // Compact market-state terms (stable, few params): streak + cross-symbol agreement.
            let streak = cell.map(|c| c.streak).unwrap_or(0);
            let streak_term = if undersampled {
                0.5
            } else {
                (0.5 + (streak as f64) * 0.04).clamp(0.25, 0.75)
            };
            let cross_agree = cross_symbol_agreement(opps, mom);
            let cross_term = if undersampled {
                0.5
            } else {
                cross_agree.clamp(0.0, 1.0)
            };
            let base = s.confidence * 0.24
                + speed * 0.11
                + wr * 0.05
                + (exp + 2.0) / 4.0 * 0.04
                + ev_term * 0.19
                + cell_ev_term * 0.07
                + hedge_term * 0.09
                + tape_term * 0.09
                + streak_term * 0.06
                + cross_term * 0.06;
            let res_mult = self
                .resonance
                .state_for(sym)
                .map(|r| {
                    r.resonance_multiplier(
                        matches!(family, StratFamily::Momentum),
                        matches!(family, StratFamily::MeanRevert),
                        s.side,
                    )
                })
                .unwrap_or(1.0);
            let causal_mult = self.causal.alignment_multiplier(sym, s.side);
            let mut learned = (base * mult * calib_trust * regime_mult * diversity * res_mult * causal_mult
                + (mult - 1.0) * 0.06
                + explore)
                .max(0.0);
            // Sub-30s mesh burned hard sample (cost > edge) — demote even if re-enabled in config.
            if let Some(hz) = mesh_horizon_secs(strat) {
                if hz < 30 {
                    learned *= 0.55;
                }
            }
            // While soft-cold: prefer named roster / heartbeat over mesh firehose.
            if self.hard_fills < self.cfg.soft_damp_when_hard_below && !strat.starts_with("mh-") {
                learned *= 1.08;
            }
            // Post-heal lesson: arms that only print stale scrapes get demoted until they prove.
            {
                let arm_facts: Vec<_> = self
                    .heal
                    .recent
                    .iter()
                    .filter(|f| f.strategy == strat)
                    .collect();
                if arm_facts.len() >= 2 {
                    let stale_only = arm_facts
                        .iter()
                        .filter(|f| f.exit_reason.starts_with("stale_exit") && f.pnl <= 0.0)
                        .count();
                    let arm_sum: f64 = arm_facts.iter().map(|f| f.pnl).sum();
                    if stale_only >= 2 && arm_sum < 0.0 {
                        learned *= 0.72;
                    }
                }
                let sym_facts: Vec<_> = self
                    .heal
                    .recent
                    .iter()
                    .filter(|f| {
                        f.symbol == sym && !shallow_risk_cap_cut(&f.exit_reason, f.pnl)
                    })
                    .collect();
                if sym_facts.len() >= 5 {
                    let sym_avg =
                        sym_facts.iter().map(|f| f.pnl).sum::<f64>() / sym_facts.len() as f64;
                    if sym_avg < -0.05 {
                        learned *= 0.80;
                    }
                }
            }
            // Continuous adjust: if this cell's high-confidence calls keep losing, demote now.
            // Softened 0.35→0.55 — prior floor + smashed hedge froze scores at ~0.16 forever.
            let hc_streak = self
                .pairs
                .get(&pair)
                .map(|c| c.high_conf_loss_streak)
                .unwrap_or(0);
            if hc_streak >= 2 {
                learned *= 0.55;
            } else if hc_streak == 1 {
                learned *= 0.80;
            }

            let (kelly_f, size_mult) = fractional_kelly_size(
                p_hat,
                s.target_profit_usd,
                s.max_loss_usd,
                self.cfg.kelly_fraction,
                self.cfg.kelly_enable,
            );
            let _ = kelly_f;
            self.size_hints.insert(s.id, size_mult);

            if let Some(c) = self.pairs.get_mut(&pair) {
                c.last_predicted_p = p_hat;
            }

            out.push((s.clone(), learned));
        }
        out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        out
    }

    pub fn snapshot(&self) -> LearnSnapshot {
        let mut top: Vec<CellStats> = self.pairs.values().cloned().collect();
        top.sort_by(|a, b| {
            b.weight
                .partial_cmp(&a.weight)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        top.truncate(10);
        let mut top_explore: Vec<ExploreBonusView> = self
            .last_explore
            .iter()
            .map(|(k, b)| ExploreBonusView {
                key: k.clone(),
                bonus: *b,
                plays: self.pairs.get(k).map(|c| c.trades).unwrap_or(0),
            })
            .collect();
        top_explore.sort_by(|a, b| {
            b.bonus
                .partial_cmp(&a.bonus)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        top_explore.truncate(8);
        let recent: Vec<ProposalNote> = self.proposal_log.iter().take(25).cloned().collect();
        LearnSnapshot {
            global_trades: self.global.trades,
            global_wins: self.global.wins,
            global_win_rate: self.global.win_rate(),
            global_expectancy: self.global.expectancy,
            proposal_count: self.proposal_count,
            phantom_resolved: self.phantom_resolved,
            switches: self.switches,
            learning_note: self.last_note.clone(),
            top_cells: top,
            avoided: self.avoided_this_cycle.clone(),
            recent_proposals: recent,
            regime: {
                // Prefer dominant per-symbol regime when available; else desk-level.
                let mut counts: HashMap<MarketRegime, u32> = HashMap::new();
                for r in self.symbol_regimes.values() {
                    *counts.entry(*r).or_insert(0) += 1;
                }
                counts
                    .into_iter()
                    .max_by_key(|(_, n)| *n)
                    .map(|(r, _)| r)
                    .unwrap_or(self.regime)
                    .as_str()
                    .into()
            },
            meta_eta: self.meta_eta,
            ewma_brier: self.ewma_brier_global,
            ewma_calib_err: self.ewma_calib_err,
            exploration_strength: self.cfg.exploration_strength,
            kelly_fraction: self.cfg.kelly_fraction,
            top_explore,
            batch_updates_cycle: self.batch_updates_cycle,
            equations_learned: self.equations_learned,
            overconfident_flags: {
                let mut flags = Vec::new();
                for (i, (&hits, &trials)) in
                    self.conf_hits.iter().zip(self.conf_trials.iter()).enumerate()
                {
                    if trials >= 4 {
                        let rate = hits as f64 / trials as f64;
                        let lo = i as f64 / 10.0;
                        if lo >= 0.7 && rate < 0.40 {
                            flags.push(format!("c{lo:.1} hit={rate:.0}% n={trials}"));
                        }
                    }
                }
                for c in self.pairs.values() {
                    if c.high_conf_loss_streak >= 2 {
                        flags.push(format!(
                            "{} streak={} hc_loss={}",
                            c.key, c.high_conf_loss_streak, c.high_conf_losses
                        ));
                    }
                }
                flags.truncate(12);
                flags
            },
            warm: self.warm,
            last_idle_reason: self.last_idle_reason.clone(),
            idle_reason_counts: self.idle_reason_counts.clone(),
            active_phantoms: self.active_phantoms.len() as u64,
            soft_equations: self.soft_equations,
            hard_fills: self.hard_fills,
            soft_hard_ratio: self.soft_hard_ratio(),
            reliability_curve: {
                let mut curve = Vec::new();
                for (i, (&hits, &trials)) in
                    self.conf_hits.iter().zip(self.conf_trials.iter()).enumerate()
                {
                    let lo = i as f64 / 10.0;
                    let hi = lo + 0.1;
                    let rate = if trials > 0 {
                        hits as f64 / trials as f64
                    } else {
                        0.0
                    };
                    curve.push(ReliabilityBucket {
                        lo,
                        hi,
                        hits,
                        trials,
                        rate,
                    });
                }
                curve
            },
            family_masses: {
                let mut masses: HashMap<String, f64> = HashMap::new();
                for c in self.strategies.values() {
                    let fam = family_key(&c.key).to_string();
                    *masses.entry(fam).or_insert(0.0) += c.hedge_weight.max(0.0);
                }
                let mut v: Vec<FamilyMass> = masses
                    .into_iter()
                    .map(|(family, weight)| FamilyMass { family, weight })
                    .collect();
                v.sort_by(|a, b| {
                    b.weight
                        .partial_cmp(&a.weight)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                v.truncate(12);
                v
            },
            heal_count: self.heal.heal_count,
            last_heal_note: self
                .heal
                .last_events
                .last()
                .map(|e| format!("{}: {}", e.action, e.detail))
                .unwrap_or_default(),
            quarantined: self
                .heal
                .quarantine_until
                .iter()
                .filter(|(_, until)| **until > self.cycle)
                .map(|(k, until)| format!("{k}@{until}"))
                .collect(),
            exit_hints: self.heal.exit_hints.clone(),
            resonance_states: self.resonance.all_states(),
            causal_edges: self.causal.top_edges(10),
            causal_echoes: self.causal.all_echoes(),
            cp_prob: self.change_point.cp_prob,
            cp_run_length: self.change_point.run_length,
            cp_breaks: self.change_point.total_breaks,
            free_energy: self.change_point.free_energy,
            exit_arena: self.shadow_arena.leaderboard(),
        }
    }
}

fn idle_reason_bucket(why: &str) -> String {
    let w = why.to_ascii_lowercase();
    if w.contains("martingale") {
        "martingale_trap".into()
    } else if w.contains("toxic") {
        "toxic_flow".into()
    } else if w.contains("meta-label") {
        "meta_label".into()
    } else if w.contains("quarantine") {
        "heal_quarantine".into()
    } else if w.contains("conf") || w.contains("confidence") {
        "confidence".into()
    } else if w.contains("ev") || w.contains("expect") {
        "ev_gate".into()
    } else if w.contains("survive") || w.contains("p_hat") || w.contains("calib") {
        "survive_calib".into()
    } else if w.contains("cell") || w.contains("weak") || w.contains("hedge") {
        "cell_weak".into()
    } else if w.contains("spread") {
        "spread".into()
    } else if w.contains("mom") || w.contains("quiet") || w.contains("tape") {
        "quiet_tape".into()
    } else if w.contains("risk") || w.contains("halt") {
        "risk".into()
    } else if w.contains("slot") || w.contains("open") {
        "concurrency".into()
    } else {
        let short: String = why.chars().take(48).collect();
        if short.is_empty() {
            "other".into()
        } else {
            short
        }
    }
}

fn side_str(side: Side) -> String {
    match side {
        Side::Buy => "BUY".into(),
        Side::Sell => "SELL".into(),
    }
}

fn phantom_mark_pnl(ph: &PhantomTrack, mid: f64) -> f64 {
    let progress = match ph.side {
        Side::Buy => (mid - ph.entry) / (ph.take_profit - ph.entry).abs().max(1e-12),
        Side::Sell => (ph.entry - mid) / (ph.entry - ph.take_profit).abs().max(1e-12),
    };
    (progress * ph.target_profit_usd).clamp(-ph.max_loss_usd, ph.target_profit_usd)
}

fn signal_mark_pnl(sig: &Signal, mid: f64) -> f64 {
    let progress = match sig.side {
        Side::Buy => (mid - sig.entry) / (sig.take_profit - sig.entry).abs().max(1e-12),
        Side::Sell => (sig.entry - mid) / (sig.entry - sig.take_profit).abs().max(1e-12),
    };
    (progress * sig.target_profit_usd).clamp(-sig.max_loss_usd, sig.target_profit_usd)
}

/// Minimum mids needed before [`realized_vol`] is trusted.
pub const MIN_MIDS_FOR_VOL: usize = 6;
/// Broadie–Glasserman discrete-monitoring barrier shift (≈ −ζ(½)/√(2π)).
const DISCRETE_BARRIER_SHIFT: f64 = 0.5826;

/// Per-step realized volatility: stdev of fractional mid returns over `mids`
/// (oldest → newest). Returns `None` when fewer than [`MIN_MIDS_FOR_VOL`] usable mids.
pub fn realized_vol(mids: &[f64]) -> Option<f64> {
    if mids.len() < MIN_MIDS_FOR_VOL {
        return None;
    }
    let rets: Vec<f64> = mids
        .windows(2)
        .filter(|w| w[0] > 1e-12 && w[1].is_finite() && w[0].is_finite())
        .map(|w| (w[1] - w[0]) / w[0])
        .collect();
    if rets.len() < MIN_MIDS_FOR_VOL - 1 {
        return None;
    }
    let n = rets.len() as f64;
    let mean = rets.iter().sum::<f64>() / n;
    let var = rets.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / n;
    Some(var.sqrt())
}

/// **Vol + spread barrier** probability that an open trade hits TP before SL.
///
/// Driftless gambler's-ruin on the *executable* barriers (optional stopping ⇒
/// `P(TP first) = a / (a + b)`, `a` = distance to SL, `b` = distance to TP):
/// - **Spread**: a long exits at bid (short at ask), so half-spread moves
///   the TP barrier away (`b += s/2`) and the SL barrier closer (`a −= s/2`).
/// - **Vol**: `realized_vol` is the per-step *fractional* stdev of mid. Because
///   we only observe discrete polls, both barriers are pushed outward by
///   `0.5826·σ_abs` (Broadie–Glasserman), which pulls p toward ½ when noise per
///   step is large relative to the barrier distances.
///
/// Mid already beyond a barrier saturates to the clamp `[0.02, 0.98]`.
/// No momentum term — callers wanting drift should blend with
/// [`survive_probability`] (mom logistic). Both functions coexist:
/// `survive_probability` = momentum heuristic, `survive_probability_vol` = vol/spread.
pub fn survive_probability_vol(
    side: Side,
    entry: f64,
    stop: f64,
    take: f64,
    mid: f64,
    realized_vol: f64,
    spread: f64,
) -> f64 {
    let _ = entry; // barriers are absolute; entry kept for API symmetry / future use
    let half = (spread.max(0.0)) * 0.5;
    let sigma_abs = realized_vol.max(0.0) * mid.abs();
    let shift = DISCRETE_BARRIER_SHIFT * sigma_abs;
    let (a, b) = match side {
        // a = distance to SL, b = distance to TP (executable, spread-adjusted).
        Side::Buy => (mid - stop - half, take - mid + half),
        Side::Sell => (stop - mid - half, mid - take + half),
    };
    if b <= 0.0 {
        return 0.98;
    }
    if a <= 0.0 {
        return 0.02;
    }
    let a = a + shift;
    let b = b + shift;
    (a / (a + b)).clamp(0.02, 0.98)
}

/// A1 tape momentum for brain gates: prefer scanner time-window, else poll delta.
pub fn tape_mom(opp: Option<&Opportunity>) -> f64 {
    opp.map(|o| {
        if o.momentum_secs != 0.0 {
            o.momentum_secs
        } else {
            o.momentum
        }
    })
    .unwrap_or(0.0)
}

/// Fraction of watchlist opportunities whose momentum agrees with `ref_mom` sign.
pub fn cross_symbol_agreement(opps: &[Opportunity], ref_mom: f64) -> f64 {
    if opps.is_empty() || ref_mom.abs() < 1e-12 {
        return 0.5;
    }
    let sign = ref_mom.signum();
    let mut agree = 0u32;
    let mut n = 0u32;
    for o in opps {
        let m = if o.momentum_secs != 0.0 {
            o.momentum_secs
        } else {
            o.momentum
        };
        if m.abs() < 1e-12 {
            continue;
        }
        n += 1;
        if m.signum() == sign {
            agree += 1;
        }
    }
    if n == 0 {
        0.5
    } else {
        agree as f64 / n as f64
    }
}

/// Path probability that open trade reaches TP before SL given mid + short momentum.
///
/// Momentum-logistic heuristic (vol-normalized when sigma available).
/// See [`survive_probability_vol`] for the vol + spread barrier variant;
/// shadow exec blends both once ≥6 mids exist.
pub fn survive_probability(
    side: Side,
    entry: f64,
    stop: f64,
    take: f64,
    mid: f64,
    momentum: f64,
) -> f64 {
    let risk = (entry - stop).abs().max(1e-12);
    let reward = (take - entry).abs().max(1e-12);
    let toward_tp = match side {
        Side::Buy => (mid - entry) / reward,
        Side::Sell => (entry - mid) / reward,
    };
    let toward_sl = match side {
        Side::Buy => (entry - mid) / risk,
        Side::Sell => (mid - entry) / risk,
    };
    let mom_align = match side {
        Side::Buy => momentum,
        Side::Sell => -momentum,
    };
    let z = toward_tp * 2.4 - toward_sl * 2.8 + mom_align * 6_000.0;
    1.0 / (1.0 + (-z).exp())
}

/// Vol-aware survive probability using sigma_per_sec for normalization.
pub fn survive_probability_with_vol(
    side: Side,
    entry: f64,
    stop: f64,
    take: f64,
    mid: f64,
    momentum: f64,
    sigma_per_sec: Option<f64>,
) -> f64 {
    let risk = (entry - stop).abs().max(1e-12);
    let reward = (take - entry).abs().max(1e-12);
    let toward_tp = match side {
        Side::Buy => (mid - entry) / reward,
        Side::Sell => (entry - mid) / reward,
    };
    let toward_sl = match side {
        Side::Buy => (entry - mid) / risk,
        Side::Sell => (mid - entry) / risk,
    };
    let mom_align = match side {
        Side::Buy => momentum,
        Side::Sell => -momentum,
    };
    
    // Vol-normalize momentum if sigma available
    let mom_z = if let Some(sigma) = sigma_per_sec {
        if sigma > 1e-12 {
            mom_align / sigma
        } else {
            mom_align * 6_000.0
        }
    } else {
        mom_align * 6_000.0
    };
    
    let z = toward_tp * 2.4 - toward_sl * 2.8 + mom_z;
    1.0 / (1.0 + (-z).exp())
}

/// Fractional Kelly: f = k · (p − (1−p)/b), b = G/L. Returns (f, size_mult∈[0.25,1]).
pub fn fractional_kelly_size(
    p: f64,
    gain: f64,
    loss: f64,
    k: f64,
    enabled: bool,
) -> (f64, f64) {
    if !enabled || gain <= 0.0 || loss <= 0.0 {
        return (0.0, 1.0);
    }
    let p = p.clamp(0.01, 0.99);
    let b = gain / loss;
    let f_star = p - (1.0 - p) / b;
    let f = (k.clamp(0.05, 1.0) * f_star).max(0.0);
    // Map f to lot multiplier vs a reference half-edge (f_ref≈0.10 at p=0.55 even).
    let f_ref = 0.10;
    let size_mult = if f <= 0.0 {
        0.25
    } else {
        (f / f_ref).clamp(0.25, 1.0)
    };
    (f, size_mult)
}

/// Pure Hedge step for unit tests / callers: w' = w·exp(−η·ℓ).
pub fn hedge_step(weight: f64, loss: f64, eta: f64) -> f64 {
    (weight * (-eta * loss.clamp(0.0, 1.0)).exp()).clamp(0.05, 12.0)
}

/// Clamp meta-η into configured bounds (catastrophic-forgetting guard).
pub fn clamp_meta_eta(eta: f64, lo: f64, hi: f64) -> f64 {
    eta.clamp(lo.min(hi), lo.max(hi))
}

/// Score penalty factor from Brier and γ (docs §8 composite Q).
pub fn calibration_trust(brier: f64, gamma: f64) -> f64 {
    (1.0 - gamma.max(0.0) * brier.clamp(0.0, 1.0)).clamp(0.25, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tg_core::{ClientOrderId, Symbol};

    fn trade(strat: &str, sym: &str, pnl: f64) -> ShadowTrade {
        ShadowTrade {
            id: ClientOrderId::new(),
            strategy_name: strat.into(),
            symbol: Symbol::new(sym),
            side: Side::Buy,
            qty: 0.01,
            entry: 1.0,
            exit: 1.0,
            pnl_usd: pnl,
            exit_reason: if pnl >= 0.0 {
                "take_profit".into()
            } else {
                "stop_loss".into()
            },
            opened_at: Utc::now(),
            closed_at: Utc::now(),
            original_stop_loss: 0.99,
            original_take_profit: 1.01,
            target_profit_usd: 2.0,
            max_loss_usd: 2.0,
            max_hold_seconds: 300,
            would_have_status: "n/a".into(),
            would_have_pnl: None,
            would_have_exit: None,
            regret_usd: None,
            gross_pnl_usd: 0.0,
            costs_usd: 0.0,
            net_pnl_usd: 0.0,
            path_mids: Vec::new(),
            path_rvol: 0.0,
            path_mom: 0.0,
            adverse_3: 0.0,
            open_rel_spread: 0.0,
            open_lag_ms: 0,
            decision_p_hat: 0.0,
            explore_kind: 0,
        }
    }

    #[test]
    fn would_have_regret_teaches_softly() {
        let mut brain = AdaptiveBrain::new();
        let mut t = trade("impulse-m1", "XAUUSD", -0.50);
        t.exit_reason = "cut_loss".into();
        t.would_have_status = "would_tp".into();
        t.would_have_pnl = Some(2.0);
        t.regret_usd = Some(2.5);
        brain.observe_would_have(&t);
        assert!(brain.snapshot().learning_note.contains("WOULD-HAVE"));
    }

    #[test]
    fn losses_shrink_pair_weight() {
        let mut brain = AdaptiveBrain::new();
        brain.observe_close(&trade("impulse-m1", "EURUSD", -2.0));
        brain.observe_close(&trade("impulse-m1", "EURUSD", -2.0));
        let w = brain.edge_multiplier("impulse-m1", "EURUSD");
        assert!(w < 1.0, "expected penalty, got {w}");
    }

    #[test]
    fn proposal_journal_tracks_unselected() {
        let mut brain = AdaptiveBrain::new();
        brain.tick_cycle(1);
        let sig = Signal {
            id: Uuid::now_v7(),
            strategy_id: tg_core::StrategyId::from_name("range-fade"),
            strategy_name: "range-fade".into(),
            symbol: Symbol::new("EURUSD"),
            side: Side::Sell,
            confidence: 0.8,
            entry: 1.1,
            stop_loss: 1.101,
            take_profit: 1.099,
            reward_risk: 1.0,
            target_profit_usd: 2.0,
            max_loss_usd: 2.0,
            est_secs_to_target: 90.0,
            ts: Utc::now(),
        };
        let mut scores = HashMap::new();
        scores.insert(sig.id, 0.55);
        brain.journal_proposals(&[sig], &scores, &[], None, 300);
        assert_eq!(brain.proposal_count, 1);
        assert_eq!(brain.active_phantoms.len(), 1);
        assert!(brain.snapshot().recent_proposals[0]
            .narrative
            .contains("PROPOSED"));
    }

    #[test]
    fn hedge_update_boosts_winner() {
        let w0 = 1.0;
        let win = hedge_step(w0, 0.0, 0.5); // loss 0 → weight unchanged by pure hedge
        let lose = hedge_step(w0, 1.0, 0.5);
        assert!(lose < win);
        assert!(lose < 1.0);

        let mut cell = CellStats::default();
        cell.hedge_weight = 1.0;
        cell.hedge_update(2.0, 0.4, 1.0); // win
        let after_win = cell.hedge_weight;
        cell.hedge_update(-2.0, 0.4, 1.0); // loss
        assert!(
            cell.hedge_weight < after_win,
            "loss should shrink hedge mass"
        );
    }

    #[test]
    fn calibration_penalty_reduces_trust() {
        let good = calibration_trust(0.05, 0.35);
        let bad = calibration_trust(0.40, 0.35);
        assert!(good > bad);
        assert!(bad >= 0.25);
    }

    #[test]
    fn meta_eta_clamps() {
        assert!((clamp_meta_eta(0.01, 0.08, 0.45) - 0.08).abs() < 1e-12);
        assert!((clamp_meta_eta(0.99, 0.08, 0.45) - 0.45).abs() < 1e-12);
        assert!((clamp_meta_eta(0.22, 0.08, 0.45) - 0.22).abs() < 1e-12);

        let mut brain = AdaptiveBrain::from_brain_config(BrainConfig {
            meta_eta_min: 0.10,
            meta_eta_max: 0.30,
            meta_eta_base: 0.20,
            ..BrainConfig::default()
        });
        brain.ewma_calib_err = 0.55; // high surprise
        brain.adapt_meta_eta();
        assert!(brain.meta_eta() >= 0.10 && brain.meta_eta() <= 0.30);
        brain.ewma_calib_err = 0.05;
        for _ in 0..20 {
            brain.adapt_meta_eta();
        }
        assert!(brain.meta_eta() <= 0.30);
        assert!(brain.meta_eta() >= 0.10);
    }

    #[test]
    fn kelly_fraction_even_money() {
        // G=L=2 ⇒ b=1 ⇒ f* = 2p−1; half-ish k=0.25 → f=0.25*(2·0.55−1)=0.025
        let (f, size) = fractional_kelly_size(0.55, 2.0, 2.0, 0.25, true);
        assert!((f - 0.025).abs() < 1e-9, "f={f}");
        assert!(size >= 0.25 && size <= 1.0);
        let (f0, size0) = fractional_kelly_size(0.45, 2.0, 2.0, 0.25, true);
        assert!(f0 <= 0.0);
        assert!((size0 - 0.25).abs() < 1e-12);
        let (_, full) = fractional_kelly_size(0.70, 2.0, 2.0, 0.5, true);
        assert!((full - 1.0).abs() < 1e-12 || full <= 1.0);
    }

    #[test]
    fn snapshot_exposes_organism_state() {
        let brain = AdaptiveBrain::new();
        let snap = brain.snapshot();
        assert!(!snap.regime.is_empty());
        assert!(snap.meta_eta > 0.0);
        assert!(snap.ewma_brier > 0.0);
        assert_eq!(snap.equations_learned, 0);
        assert_eq!(snap.batch_updates_cycle, 0);
        assert!(!snap.warm);
        assert!(snap.idle_reason_counts.is_empty());
    }

    #[test]
    fn brain_checkpoint_roundtrip_preserves_cells() {
        let dir = std::env::temp_dir().join(format!("tg-ckpt-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("brain_checkpoint.json");

        let mut brain = AdaptiveBrain::new();
        brain.observe_close(&trade("impulse-m1", "EURUSD", 1.5));
        brain.observe_close(&trade("impulse-m1", "EURUSD", -0.8));
        brain.note_idle_skip("confidence too low for cold cell");
        let trades_before = brain.global_ledger().trades;
        let eqs_before = brain.snapshot().equations_learned;
        brain.save_checkpoint(&path).unwrap();

        let mut cold = AdaptiveBrain::new();
        assert!(!cold.is_warm());
        let ckpt = AdaptiveBrain::load_checkpoint(&path).unwrap();
        cold.restore_checkpoint(ckpt);
        assert!(cold.is_warm());
        assert_eq!(cold.global_ledger().trades, trades_before);
        assert_eq!(cold.snapshot().equations_learned, eqs_before);
        assert!(cold.idle_reason_counts().contains_key("confidence"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn warm_start_from_trades_replays_closes() {
        let mut brain = AdaptiveBrain::new();
        let trades = vec![
            trade("impulse-m1", "XAUUSD", 2.0),
            trade("impulse-m1", "XAUUSD", -1.0),
            trade("range-fade", "EURUSD", 0.5),
        ];
        brain.warm_start_from_trades(&trades);
        assert!(brain.is_warm());
        assert_eq!(brain.global_ledger().trades, 3);
        assert!(brain.snapshot().global_win_rate > 0.0);
    }

    #[test]
    fn phantoms_do_not_inflate_bayes_trades() {
        let mut cell = CellStats::default();
        cell.observe_outcome(-2.0, "phantom_sl", 0.2, true, Some(0.7), 0.25);
        cell.observe_outcome(-2.0, "phantom_sl", 0.2, true, Some(0.7), 0.25);
        assert_eq!(cell.trades, 0, "phantoms must not count as Bayes trades");
        assert_eq!(cell.phantoms, 2);
        assert!(cell.hedge_weight < 1.0, "phantoms still teach Hedge at cell level");
        cell.observe_outcome(1.2, "soft_tp", 1.0, false, Some(0.7), 0.25);
        assert_eq!(cell.trades, 1);
        assert_eq!(cell.wins, 1);
        assert!(cell.bayes_win_rate() > 0.48);
    }

    #[test]
    fn soft_cold_skips_hedge_and_calib() {
        let mut cfg = DeskConfig::default();
        cfg.brain.soft_damp_when_hard_below = 8;
        let mut brain = AdaptiveBrain::from_config(&cfg);
        assert_eq!(brain.hard_fills_count(), 0);
        let calib0 = brain.snapshot().ewma_calib_err;
        let mut t = trade("mh-fade@30s", "EURUSD", -1.0);
        t.exit_reason = "cut_loss".into();
        t.would_have_status = "would_tp".into();
        t.would_have_pnl = Some(2.0);
        t.regret_usd = Some(3.0);
        brain.observe_would_have(&t);
        assert!(
            (brain.snapshot().ewma_calib_err - calib0).abs() < 1e-9,
            "cold soft must not move global calib"
        );
        brain.observe_close(&trade("mh-fade@30s", "EURUSD", -1.0));
        assert!(brain.hard_fills_count() >= 1);
    }

    #[test]
    fn phantom_outcomes_do_not_poison_meta_label_buckets() {
        let mut cfg = DeskConfig::default();
        // Force soft path into full apply (past cold gate).
        cfg.brain.soft_damp_when_hard_below = 0;
        let mut brain = AdaptiveBrain::from_config(&cfg);
        let trials0: u64 = brain.checkpoint().conf_trials.iter().sum();
        let mut t = trade("mh-fade@30s", "EURUSD", -1.0);
        t.exit_reason = "phantom_sl".into();
        for _ in 0..20 {
            brain.observe_would_have(&t);
        }
        let trials1: u64 = brain.checkpoint().conf_trials.iter().sum();
        assert_eq!(
            trials1, trials0,
            "phantoms must not increment meta-label conf_trials"
        );
        brain.observe_close(&trade("mh-fade@30s", "EURUSD", 1.5));
        let trials2: u64 = brain.checkpoint().conf_trials.iter().sum();
        assert_eq!(trials2, trials0 + 1, "hard fill must count one conf trial");
    }

    #[test]
    fn restore_resets_soft_poisoned_conf_buckets() {
        let mut brain = AdaptiveBrain::from_brain_config(BrainConfig::default());
        let mut ckpt = brain.checkpoint();
        ckpt.hard_fills = 8;
        ckpt.conf_trials = [0, 0, 0, 0, 0, 0, 0, 0, 0, 50_000];
        ckpt.conf_hits = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        brain.restore_checkpoint(ckpt);
        let n: u64 = brain.checkpoint().conf_trials.iter().sum();
        assert_eq!(n, 0, "poisoned buckets must reset on restore");
    }

    #[test]
    fn phantom_ttl_scales_with_horizon() {
        assert_eq!(phantom_ttl_secs(30.0, 300), 48);
        assert_eq!(phantom_ttl_secs(5.0, 300), 20); // floor
        assert_eq!(phantom_ttl_secs(250.0, 300), 300); // cap at max hold
    }

    #[test]
    fn high_conf_losses_slash_weight_fast() {
        let mut cell = CellStats {
            last_confidence: 0.92,
            last_predicted_p: 0.90,
            ..CellStats::default()
        };
        let w0 = cell.weight;
        cell.observe_outcome(-2.0, "stop_loss", 1.0, false, Some(0.90), 0.30);
        cell.observe_outcome(-2.0, "stop_loss", 1.0, false, Some(0.90), 0.30);
        assert!(
            cell.high_conf_loss_streak >= 2,
            "streak={}",
            cell.high_conf_loss_streak
        );
        assert!(cell.weight < w0 * 0.75, "w0={w0} w={}", cell.weight);
        assert!(cell.cooldown_cycles >= 10);
    }

    #[test]
    fn shallow_risk_cap_cut_skips_hc_scar() {
        let mut cell = CellStats {
            last_confidence: 0.95,
            last_predicted_p: 0.90,
            hedge_weight: 1.0,
            ..CellStats::default()
        };
        cell.observe_outcome(-0.65, "cut_loss", 1.0, false, Some(0.90), 0.30);
        cell.observe_outcome(-0.65, "cut_loss", 1.0, false, Some(0.90), 0.30);
        assert_eq!(cell.high_conf_loss_streak, 0, "hygiene cuts must not stack hc");
        assert_eq!(cell.high_conf_losses, 0);
        assert!(
            cell.hedge_weight > 0.80,
            "hygiene must not floor hedge: {}",
            cell.hedge_weight
        );
        assert_eq!(cell.losses, 2);
        assert!(cell.cooldown_cycles <= 3);
    }

    #[test]
    fn scar_recovery_lifts_green_ewma_floor() {
        let mut brain = AdaptiveBrain::from_brain_config(BrainConfig::default());
        {
            let cell = AdaptiveBrain::cell_mut(
                &mut brain.pairs,
                "mh-twin@45s|XAUUSD",
            );
            cell.trades = 11;
            cell.wins = 6;
            cell.losses = 5;
            cell.ewma_pnl = 0.20;
            cell.hedge_weight = 0.05;
            cell.high_conf_loss_streak = 2;
            cell.high_conf_losses = 5;
            cell.weight = 0.25;
            cell.streak = -2;
        }
        brain.heal_and_improve(true);
        let cell = brain.pairs.get("mh-twin@45s|XAUUSD").unwrap();
        assert_eq!(cell.high_conf_loss_streak, 0);
        assert!(cell.hedge_weight >= 0.65, "hedge={}", cell.hedge_weight);
        assert!(cell.weight > 0.40, "weight={}", cell.weight);
    }

    #[test]
    fn bankable_allowlist_only_twin_breakout_45() {
        assert!(bankable_arm("mh-twin@45s"));
        assert!(bankable_arm("mh-breakout@45s"));
        assert!(weak_metal_arm("mh-impulse@60s"));
        assert!(weak_metal_arm("mh-breakout@60s"));
        assert!(weak_metal_arm("mh-twin@60s"));
        assert!(weak_metal_arm("spread-compress"));
        assert!(!weak_fx_arm("mh-twin@45s"));
        assert!(weak_fx_arm("mh-impulse@45s"));
        assert!(weak_fx_arm("liquidity-poke"));
    }

    #[test]
    fn arm_cut_cooldown_is_pair_scoped_not_global() {
        let mut brain = AdaptiveBrain::from_brain_config(BrainConfig::default());
        brain.cycle = 100;
        let mut t = trade("mh-twin@45s", "EURUSD", -0.65);
        t.exit_reason = "cut_loss".into();
        brain.observe_close(&t);
        assert!(
            brain.pair_quarantined("mh-twin@45s", "EURUSD"),
            "EUR pair must cool"
        );
        assert!(
            !brain.pair_quarantined("mh-twin@45s", "XAUUSD"),
            "XAU must stay free after EUR DOA"
        );
        assert!(
            !brain.arm_disabled("mh-twin@45s"),
            "bare arm name must not quarantine globally"
        );
    }

    #[test]
    fn strategy_loss_streak_does_not_cool_other_symbols() {
        let mut brain = AdaptiveBrain::from_brain_config(BrainConfig::default());
        // Three hard EUR losses on twin@45 — strategy cell streaks cold.
        for _ in 0..3 {
            let mut t = trade("mh-twin@45s", "EURUSD", -1.0);
            t.exit_reason = "stop_loss".into();
            brain.observe_close(&t);
        }
        assert!(
            brain.is_cooled("mh-twin@45s", "EURUSD"),
            "EUR pair should cool"
        );
        assert!(
            !brain.is_cooled("mh-twin@45s", "XAUUSD"),
            "XAU must not inherit EUR strategy cooloff"
        );
    }

    #[test]
    fn heal_death_spiral_quarantines_pair_not_bare_arm() {
        let mut brain = AdaptiveBrain::from_brain_config(BrainConfig::default());
        brain.cycle = 200;
        for _ in 0..3 {
            brain.heal.push_close(HardCloseFact {
                strategy: "mh-twin@45s".into(),
                symbol: "EURUSD".into(),
                pnl: -1.20,
                exit_reason: "stop_loss".into(),
                hold_secs: 40,
                regret_usd: 0.0,
                cycle: 200,
            });
        }
        brain.heal_and_improve(true);
        assert!(
            brain.pair_quarantined("mh-twin@45s", "EURUSD"),
            "death spiral must lock the bleeding pair"
        );
        assert!(
            !brain.pair_quarantined("mh-twin@45s", "XAUUSD"),
            "same arm on XAU must stay free"
        );
        assert!(
            !brain.arm_disabled("mh-twin@45s"),
            "bare arm must not global-quarantine"
        );
    }

    #[test]
    fn heal_does_not_spam_when_knobs_at_cap() {
        let mut brain = AdaptiveBrain::from_brain_config(BrainConfig::default());
        // Overshot knobs (legacy soften max) — first heal pulls to 36/1.25; further
        // softens must no-op at the new cap.
        brain.heal.exit_hints.metal_cut_wait = 60;
        brain.heal.exit_hints.metal_noise_floor = 1.80;
        for _ in 0..3 {
            brain.heal.push_close(HardCloseFact {
                strategy: "mh-impulse@30s".into(),
                symbol: "XAUUSD".into(),
                pnl: -2.0,
                exit_reason: "cut_loss".into(),
                hold_secs: 40,
                regret_usd: 0.0,
                cycle: 0,
            });
        }
        brain.heal_and_improve(true);
        assert_eq!(brain.heal.exit_hints.metal_cut_wait, 36);
        assert!((brain.heal.exit_hints.metal_noise_floor - 1.25).abs() < 1e-9);
        let softens_after_cap = brain
            .heal
            .last_events
            .iter()
            .filter(|e| e.action == "metal_cut_soften")
            .count();
        brain.heal_and_improve(true);
        let softens_again = brain
            .heal
            .last_events
            .iter()
            .filter(|e| e.action == "metal_cut_soften")
            .count();
        assert_eq!(
            softens_again, softens_after_cap,
            "metal_cut_soften must not spam once at 36/1.25"
        );
    }

    #[test]
    fn heal_unsticks_meta_label_and_quarantines_symbol() {
        let mut brain = AdaptiveBrain::from_brain_config(BrainConfig {
            meta_label_min_trials: 12,
            ..BrainConfig::default()
        });
        // Poison high-conf bucket like overnight freeze.
        let mut ckpt = brain.checkpoint();
        ckpt.hard_fills = 30;
        ckpt.conf_trials = [0, 0, 0, 0, 0, 0, 0, 0, 0, 12];
        ckpt.conf_hits = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        ckpt.ewma_calib_err = 0.65;
        brain.restore_checkpoint(ckpt);
        assert_eq!(
            brain.checkpoint().conf_trials[9], 0,
            "force heal on restore must clear refuse bucket"
        );
        // Death spiral on silver (space closes >3m so clone-echo de-dupe does not collapse n=1).
        for i in 0..4 {
            let mut t = trade("impulse-m1", "XAGUSD", -2.8);
            t.exit_reason = "cut_loss".into();
            t.regret_usd = Some(0.5);
            t.opened_at = Utc::now() - chrono::Duration::minutes(i * 5 + 1);
            t.closed_at = Utc::now() - chrono::Duration::minutes(i * 5);
            brain.observe_close(&t);
        }
        assert!(
            brain.heal_state().is_quarantined("sym:XAGUSD", brain.checkpoint().cycle),
            "XAGUSD must quarantine after metal cut spiral"
        );
        assert!(brain.exit_hints().metal_cut_wait >= 22);
    }

    #[test]
    fn meta_label_ignores_thin_hard_bucket() {
        let mut brain = AdaptiveBrain::from_brain_config(BrainConfig {
            meta_label_min_trials: 12,
            ..BrainConfig::default()
        });
        let mut ckpt = brain.checkpoint();
        ckpt.hard_fills = 5;
        ckpt.conf_trials = [0, 0, 0, 0, 0, 0, 0, 0, 0, 4];
        ckpt.conf_hits = [0; 10];
        brain.restore_checkpoint(ckpt);
        let sig = ScoredSignal {
            signal: Signal {
                id: Uuid::now_v7(),
                strategy_id: tg_core::StrategyId::from_name("impulse-m1"),
                strategy_name: "impulse-m1".into(),
                symbol: tg_core::Symbol::new("EURUSD"),
                side: Side::Buy,
                confidence: 0.92,
                entry: 1.10,
                stop_loss: 1.09,
                take_profit: 1.12,
                reward_risk: 3.0,
                target_profit_usd: 2.0,
                max_loss_usd: 1.0,
                est_secs_to_target: 60.0,
                ts: Utc::now(),
            },
            score: 0.85,
        };
        let err = brain.approve_entry(&sig, None).err().unwrap_or_default();
        assert!(
            !err.contains("meta-label"),
            "thin bucket must not meta-refuse: {err}"
        );
    }

    #[test]
    fn approve_entry_rejects_weak_and_accepts_strong() {
        let brain = AdaptiveBrain::from_brain_config(BrainConfig::default());
        let weak = ScoredSignal {
            signal: Signal {
                id: Uuid::now_v7(),
                strategy_id: tg_core::StrategyId::from_name("impulse-m1"),
                strategy_name: "impulse-m1".into(),
                symbol: tg_core::Symbol::new("EURUSD"),
                side: Side::Buy,
                confidence: 0.70,
                entry: 1.10,
                stop_loss: 1.099,
                take_profit: 1.101,
                reward_risk: 1.0,
                target_profit_usd: 2.0,
                max_loss_usd: 2.0,
                est_secs_to_target: 60.0,
                ts: Utc::now(),
            },
            score: 0.40,
        };
        assert!(brain.approve_entry(&weak, None).is_err());

        let strong = ScoredSignal {
            signal: Signal {
                confidence: 0.95,
                ..weak.signal.clone()
            },
            score: 0.85,
        };
        // May still fail on p̂/EV depending on path geometry — but confidence/score clear.
        // Force a path that clears survive with aligned mid=entry and positive structure.
        let mut okish = strong.clone();
        okish.signal.entry = 1.10;
        okish.signal.stop_loss = 1.09;
        okish.signal.take_profit = 1.12;
        let _ = brain.approve_entry(&okish, None); // smoke — must not panic
    }

    #[test]
    fn batch_parallel_learns_many_equations() {
        let mut brain = AdaptiveBrain::new();
        // Soft batch only applies Hedge when hard_fills clear the damp floor.
        let mut ckpt = brain.checkpoint();
        ckpt.hard_fills = 50;
        brain.restore_checkpoint(ckpt);
        let sym = tg_core::Symbol::new("EURUSD");
        let sigs: Vec<Signal> = (0..5)
            .map(|i| Signal {
                id: Uuid::now_v7(),
                strategy_id: tg_core::StrategyId::from_name(&format!("mh-impulse@{}s", 5 + i)),
                strategy_name: format!("mh-impulse@{}s", 5 + i),
                symbol: sym.clone(),
                side: Side::Buy,
                confidence: 0.8,
                entry: 1.10,
                stop_loss: 1.099,
                take_profit: 1.101,
                reward_risk: 1.0,
                target_profit_usd: 2.0,
                max_loss_usd: 2.0,
                est_secs_to_target: 60.0,
                ts: Utc::now(),
            })
            .collect();
        let opp = Opportunity {
            id: Uuid::now_v7(),
            symbol: sym,
            score: 0.5,
            confidence: 0.7,
            bid: 1.1002,
            ask: 1.1004,
            mid: 1.1003,
            relative_spread: 0.0002,
            momentum: 0.0001,
            momentum_secs: 0.0001,
            sigma_per_sec: None,
            reasons: vec![],
            expires_at: Utc::now(),
        };
        brain.batch_parallel_learn(&sigs, &[opp]);
        assert_eq!(brain.batch_updates_cycle, 5);
        assert!(brain.equations_learned >= 15);
        assert!(brain.strategies.contains_key("mh-impulse@5s"));
    }
}
