use crate::domain::Symbol;
use crate::error::{TgError, TgResult};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Trading mode. **Shadow** is the default: watch ticks + strategies, never send MT5 orders.
/// Live is locked until explicit user approval + config flip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TradingMode {
    /// Watch MT5 ticks (via sidecar or stub); score strategies; log would-have trades only.
    #[default]
    Shadow,
    Demo,
    Paper,
    Live,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeConfig {
    pub trading_mode: TradingMode,
    pub require_live_confirmation: bool,
    /// E4: when `trading_mode=demo`, allow DemoExecution to record submit intents
    /// (still never places MT5 orders unless a future bridge confirms). Default off.
    #[serde(default)]
    pub allow_demo_submit: bool,
}

impl Default for ModeConfig {
    fn default() -> Self {
        Self {
            trading_mode: TradingMode::Shadow,
            require_live_confirmation: true,
            allow_demo_submit: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniverseConfig {
    /// Robert MT5 Market Watch (order fixed). Plain broker names.
    pub symbols: Vec<String>,
}

impl Default for UniverseConfig {
    fn default() -> Self {
        Self {
            symbols: default_watchlist()
                .into_iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

/// Default local watchlist (no crypto).
pub fn default_watchlist() -> &'static [&'static str] {
    &[
        ".DXA-", "XAUUSD", "EURUSD", "GBPUSD", "XAGUSD", "USDJPY", "UKOIL.sp",
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScalpConfig {
    /// Legacy fallback G when `adaptive_edge.enabled = false`.
    pub target_profit_usd: f64,
    /// Legacy fallback L when adaptive edge is off (also a soft reference floor).
    pub max_loss_usd: f64,
    /// R≥1 — risk ≤ reward.
    pub min_reward_risk: f64,
    /// Hard cap — small budget (Robert refinement). Never size larger.
    pub max_lot_size: f64,
    /// Continuous multi-strategy scan → take only the global winner.
    pub pick_best_of_best: bool,
    pub max_open_positions: usize,
    pub max_per_symbol: usize,
    /// Max concurrent opens sharing the same family+side+symbol (blocks mh-impulse@60/@90 clones).
    #[serde(default = "default_max_same_family_side")]
    pub max_same_family_side_per_symbol: usize,
    /// Max concurrent opens sharing symbol+side across *all* strategies (blocks cross-family clones).
    #[serde(default = "default_max_same_symbol_side")]
    pub max_same_symbol_side_per_symbol: usize,
    /// Refuse a new open that would hedge an existing opposite-side position on the same symbol.
    #[serde(default = "default_block_opposite_side")]
    pub block_opposite_side_same_symbol: bool,
    /// Max concurrent *mesh* (`mh-*`) opens per symbol regardless of family.
    #[serde(default = "default_max_mesh_opens")]
    pub max_mesh_opens_per_symbol: usize,
    /// Hold style default 1–5 minutes (tunable).
    pub min_hold_seconds: u64,
    pub max_hold_seconds: u64,
    pub min_reward_to_spread: f64,
    /// Confidence gate — skip below; idle preferred to weak edge.
    pub min_confidence: f64,
    /// One open at a time, but allow exceptional switch to a near-certain better setup.
    pub exceptional_switch: bool,
    pub exceptional_min_confidence: f64,
    pub exceptional_min_survive: f64,
    pub exceptional_min_score_edge: f64,
    pub exceptional_min_ev_usd: f64,
}

impl Default for ScalpConfig {
    fn default() -> Self {
        Self {
            target_profit_usd: 2.0,
            max_loss_usd: 2.0,
            min_reward_risk: 1.0,
            max_lot_size: 0.01,
            pick_best_of_best: true,
            max_open_positions: 1,
            max_per_symbol: 1,
            max_same_family_side_per_symbol: default_max_same_family_side(),
            max_same_symbol_side_per_symbol: default_max_same_symbol_side(),
            block_opposite_side_same_symbol: default_block_opposite_side(),
            max_mesh_opens_per_symbol: default_max_mesh_opens(),
            min_hold_seconds: 60,
            max_hold_seconds: 300,
            min_reward_to_spread: 2.5,
            min_confidence: 0.65,
            exceptional_switch: true,
            exceptional_min_confidence: 0.92,
            exceptional_min_survive: 0.78,
            exceptional_min_score_edge: 0.18,
            exceptional_min_ev_usd: 0.70,
        }
    }
}

/// Learning-organism knobs (Hedge η, exploration, regime, Kelly, calibration).
/// Safe defaults — shadow desk only; never remove hard lot / open caps.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrainConfig {
    /// UCB exploration coefficient (c in μ̂ + c√(ln t / n)). Mild by default.
    pub exploration_strength: f64,
    /// Hard cap on exploration bonus added to learned_score.
    pub exploration_cap: f64,
    /// Meta-η floor (slow adapt when calibrated / stable).
    pub meta_eta_min: f64,
    /// Meta-η ceiling (fast adapt under surprise — still clamped to avoid wipe).
    pub meta_eta_max: f64,
    /// Baseline Hedge / EWMA rate before stress schedule.
    pub meta_eta_base: f64,
    /// Enable quiet/trend/chop regime reweight of strategy families.
    pub regime_enable: bool,
    /// Fractional Kelly multiplier k ∈ (0,1]; f = k·f*.
    pub kelly_fraction: f64,
    /// If true, shadow intents may size below max_lot via Kelly hint (still ≤ max_lot).
    pub kelly_enable: bool,
    /// Weight γ on Brier/calibration error inside best-of-best Q score.
    pub calibration_penalty_weight: f64,
    /// Fan out scalp families across many SHORT horizons (seconds). Rust-cheap.
    pub micro_horizons_enable: bool,
    /// Short horizons only (seconds). Values > 600 are ignored (no multi-hour).
    pub micro_horizons_secs: Vec<u32>,
    /// Cap mesh proposals emitted per opportunity (keeps learning mesh, cuts clone spam).
    #[serde(default = "default_micro_horizons_max_emit")]
    pub micro_horizons_max_emit: usize,
    /// Only OPEN when near-sure — idle is default. Proposal mesh still learns below this.
    pub entry_min_confidence: f64,
    /// Minimum calibrated p̂ (survive blended with Bayes) to open.
    pub entry_min_calibrated_p: f64,
    /// Minimum EV in USD to open (with G=L=2, p̂≈0.72 ⇒ EV≈0.88).
    pub entry_min_ev_usd: f64,
    /// Minimum learned best-of-best score to open.
    pub entry_min_score: f64,
    /// Refuse open if pair cell Brier worse than this (mistrust overconfident garbage).
    pub entry_max_brier: f64,
    /// Hard-fill quarantine: refuse when ewma |p̂−y| exceeds this after ≥4 hard trades (B1 ECE).
    #[serde(default = "default_entry_max_calib_err")]
    pub entry_max_calib_err: f64,
    /// Refuse open if high-confidence loss streak on that cell ≥ this (0 = ignore).
    pub entry_max_hc_loss_streak: i32,
    /// Damp soft-batch learning while hard shadow fills are below this count (B3).
    #[serde(default = "default_soft_damp_when_hard_below")]
    pub soft_damp_when_hard_below: u64,
    /// Multiplier on soft strength when hard fills are scarce (B3).
    #[serde(default = "default_soft_damp_factor")]
    pub soft_damp_factor: f64,
    /// Strategy names (exact or prefix) disabled from ranking/open (G4).
    #[serde(default)]
    pub disabled_arms: Vec<String>,
    /// Refuse entry when rough p̂ CI width exceeds this (0 = off) (G2).
    #[serde(default = "default_uncertain_p_width")]
    pub uncertain_p_width: f64,
    /// Pair hard closes required before cell weight / UCB can pull ranking off neutral.
    #[serde(default = "default_min_hard_trades_for_rank")]
    pub min_hard_trades_for_rank: u64,
    /// Fraction of eligible opens forced onto under-weighted challenger arms (0 = off).
    /// Only arms with ≥ min_hard_trades_for_rank hard samples may be forced.
    #[serde(default = "default_challenger_explore_frac")]
    pub challenger_explore_frac: f64,
    /// Hard fills in a confidence bucket before meta-label may refuse opens.
    /// Thin n (e.g. 4 losses) must not freeze the desk.
    #[serde(default = "default_meta_label_min_trials")]
    pub meta_label_min_trials: u64,
}

fn default_soft_damp_when_hard_below() -> u64 {
    5
}
fn default_soft_damp_factor() -> f64 {
    0.35
}
fn default_uncertain_p_width() -> f64 {
    0.22
}
fn default_entry_max_calib_err() -> f64 {
    0.40
}
fn default_min_hard_trades_for_rank() -> u64 {
    6
}
fn default_challenger_explore_frac() -> f64 {
    0.08
}
fn default_meta_label_min_trials() -> u64 {
    12
}
fn default_max_same_family_side() -> usize {
    1
}
fn default_max_same_symbol_side() -> usize {
    1
}
fn default_block_opposite_side() -> bool {
    true
}
fn default_max_mesh_opens() -> usize {
    2
}
fn default_micro_horizons_max_emit() -> usize {
    4
}

impl Default for BrainConfig {
    fn default() -> Self {
        Self {
            exploration_strength: 0.10,
            exploration_cap: 0.14,
            meta_eta_min: 0.08,
            meta_eta_max: 0.45,
            meta_eta_base: 0.24,
            regime_enable: true,
            kelly_fraction: 0.25,
            kelly_enable: true,
            calibration_penalty_weight: 0.28,
            micro_horizons_enable: true,
            // Scalp mesh — skip sub-45s noise scrapers (cost > edge in thin hard sample).
            micro_horizons_secs: vec![45, 60, 90, 120, 180],
            micro_horizons_max_emit: default_micro_horizons_max_emit(),
            // Selective but tradable — phantoms teach Hedge; Bayes = shadow fills.
            entry_min_confidence: 0.78,
            entry_min_calibrated_p: 0.52,
            entry_min_ev_usd: 0.18,
            entry_min_score: 0.36,
            entry_max_brier: 0.42,
            entry_max_calib_err: default_entry_max_calib_err(),
            entry_max_hc_loss_streak: 3,
            soft_damp_when_hard_below: default_soft_damp_when_hard_below(),
            soft_damp_factor: default_soft_damp_factor(),
            disabled_arms: Vec::new(),
            uncertain_p_width: default_uncertain_p_width(),
            min_hard_trades_for_rank: default_min_hard_trades_for_rank(),
            challenger_explore_frac: default_challenger_explore_frac(),
            meta_label_min_trials: default_meta_label_min_trials(),
        }
    }
}

/// Shadow fill realism (E1).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FillModelConfig {
    pub enabled: bool,
    pub tp_miss_ticks: f64,
    pub widen_reject_mult: f64,
    pub open_reject_prob: f64,
}

impl Default for FillModelConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            tp_miss_ticks: 1.0,
            widen_reject_mult: 2.5,
            open_reject_prob: 0.0,
        }
    }
}

/// Stale-feed gate (E2).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LatencyConfig {
    /// Idle `stale_feed` when max(ts_local − ts_exch) exceeds this (ms). 0 = off.
    pub max_lag_ms: i64,
}

impl Default for LatencyConfig {
    fn default() -> Self {
        Self { max_lag_ms: 2500 }
    }
}

/// Correlation / book exposure caps (D1).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExposureConfig {
    pub enabled: bool,
    pub max_metals: usize,
    pub max_fx_correlated: usize,
    pub block_dxy_vs_fx: bool,
}

impl Default for ExposureConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_metals: 1,
            max_fx_correlated: 1,
            block_dxy_vs_fx: true,
        }
    }
}

/// Drawdown state machine (D3).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DefenseConfig {
    pub enabled: bool,
    pub loss_streak_defense: u32,
    pub dd_pct_defense: f64,
    pub dd_pct_halt: f64,
    pub defense_score_bump: f64,
}

impl Default for DefenseConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            loss_streak_defense: 3,
            dd_pct_defense: 0.015,
            dd_pct_halt: 0.03,
            defense_score_bump: 0.08,
        }
    }
}

/// Optional ops webhook (H3) — POST JSON `{event, detail}` when set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertConfig {
    /// Empty = disabled. Example: `http://127.0.0.1:9000/hook`
    pub webhook_url: String,
    /// Alert when opps>0 and signals=0 for this many consecutive cycles.
    pub quiet_signal_cycles: u64,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            webhook_url: String::new(),
            quiet_signal_cycles: 120,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RiskConfig {
    /// Reject if `max_loss_usd > equity * pct / 100`.
    pub max_risk_per_trade_pct: f64,
    pub max_daily_loss_pct: f64,
    pub kill_switch_flatten: bool,
    /// Shadow-book starting equity (USD). Overridden by `TG_EQUITY` env, then
    /// `bridge.account_equity_usd` when set.
    pub starting_equity_usd: f64,
}

impl Default for RiskConfig {
    fn default() -> Self {
        Self {
            max_risk_per_trade_pct: 0.35,
            max_daily_loss_pct: 1.5,
            kill_switch_flatten: true,
            starting_equity_usd: 10_000.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistConfig {
    /// Lean SQLite for rare rows (trades / equity / kills). Not the signal firehose.
    pub sqlite_path: String,
    /// Compact ZSTD archive dir — keeps **all** signals/trades, ~20–50× smaller than old JSON SQLite.
    /// Convert parts → Parquet offline with `tools/parts_to_parquet.py`.
    #[serde(default = "default_archive_dir")]
    pub archive_dir: String,
}

fn default_archive_dir() -> String {
    "target/runtime/archive".to_string()
}

impl Default for PersistConfig {
    fn default() -> Self {
        Self {
            // Prefer LocalAppData / target/runtime over Desktop-synced data/.
            sqlite_path: "target/runtime/desk.sqlite3".to_string(),
            archive_dir: default_archive_dir(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiConfig {
    pub bind: String,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8787".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeConfig {
    /// Path/URL for the Python MT5 sidecar (localhost only).
    pub sidecar_url: String,
    pub enabled: bool,
    /// Optional real account equity (USD) until the sidecar reports it. `None` = use
    /// `risk.starting_equity_usd`.
    #[serde(default)]
    pub account_equity_usd: Option<f64>,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            sidecar_url: "http://127.0.0.1:8765".to_string(),
            enabled: false,
            account_equity_usd: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DeskConfig {
    pub mode: ModeConfig,
    pub universe: UniverseConfig,
    pub scalp: ScalpConfig,
    #[serde(default)]
    pub brain: BrainConfig,
    pub risk: RiskConfig,
    pub persist: PersistConfig,
    pub api: ApiConfig,
    pub bridge: BridgeConfig,
    /// Round-trip cost model for net shadow expectancy.
    #[serde(default)]
    pub costs: crate::costs::CostsConfig,
    /// Optional starting equity override (else 10_000 / TG_EQUITY / sidecar).
    #[serde(default)]
    pub starting_equity_usd: Option<f64>,
    #[serde(default)]
    pub fill_model: FillModelConfig,
    #[serde(default)]
    pub latency: LatencyConfig,
    #[serde(default)]
    pub exposure: ExposureConfig,
    #[serde(default)]
    pub defense: DefenseConfig,
    #[serde(default)]
    pub alerts: AlertConfig,
    /// Replaces fixed $2 G/L with vol/cost/equity/edge budgets.
    #[serde(default)]
    pub adaptive_edge: crate::adaptive_edge::AdaptiveEdgeConfig,
}

impl DeskConfig {
    pub fn load_or_default(path: impl AsRef<Path>) -> TgResult<Self> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)
            .map_err(|e| TgError::Config(format!("read {}: {e}", path.display())))?;
        toml::from_str(&raw).map_err(|e| TgError::Config(format!("parse {}: {e}", path.display())))
    }

    /// Base equity for the shadow book: `TG_EQUITY` env > top-level `starting_equity_usd` >
    /// `bridge.account_equity_usd` > `risk.starting_equity_usd` (default 10 000). Non-positive / unparsable env values are ignored.
    pub fn resolve_starting_equity(&self) -> f64 {
        if let Ok(raw) = std::env::var("TG_EQUITY") {
            if let Ok(v) = raw.trim().parse::<f64>() {
                if v.is_finite() && v > 0.0 {
                    return v;
                }
            }
        }
        for v in [self.starting_equity_usd, self.bridge.account_equity_usd]
            .into_iter()
            .flatten()
        {
            if v.is_finite() && v > 0.0 {
                return v;
            }
        }
        self.risk.starting_equity_usd
    }

    pub fn watchlist_symbols(&self) -> Vec<Symbol> {
        self.universe
            .symbols
            .iter()
            .map(|s| Symbol::new(s.clone()))
            .collect()
    }

    /// Live is never silently enabled.
    pub fn assert_not_live_or_gated(&self) -> TgResult<()> {
        if self.mode.trading_mode == TradingMode::Live {
            if self.mode.require_live_confirmation {
                return Err(TgError::LiveDisabled);
            }
            return Err(TgError::LiveDisabled);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_lock_economics() {
        let c = DeskConfig::default();
        assert_eq!(c.mode.trading_mode, TradingMode::Shadow);
        assert!(c.adaptive_edge.enabled);
        assert!(c.adaptive_edge.max_reward_usd > 2.0);
        assert!((c.scalp.target_profit_usd - 2.0).abs() < f64::EPSILON); // legacy fallback only
        assert!(c.scalp.min_reward_risk >= 1.0);
        assert!((c.scalp.max_lot_size - 0.01).abs() < f64::EPSILON);
        assert!(c.scalp.pick_best_of_best);
        assert_eq!(c.scalp.max_open_positions, 1);
        assert_eq!(c.scalp.min_hold_seconds, 60);
        assert_eq!(c.scalp.max_hold_seconds, 300);
        assert_eq!(c.universe.symbols.len(), 7);
        assert_eq!(c.universe.symbols[0], ".DXA-");
        assert_eq!(c.universe.symbols[6], "UKOIL.sp");
        assert!(!c.universe.symbols.iter().any(|s| s.contains("BTC")));
    }
}
