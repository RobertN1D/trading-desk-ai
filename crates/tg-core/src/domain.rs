use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Symbol(pub String);

impl Symbol {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Symbol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StrategyId(pub Uuid);

impl StrategyId {
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_name(name: &str) -> Self {
        // Stable-ish id from name for stubs (v5-like via bytes of name hash into v7 slot).
        let mut bytes = [0u8; 16];
        let hash = simple_hash(name.as_bytes());
        bytes[..8].copy_from_slice(&hash.to_be_bytes());
        bytes[6] = (bytes[6] & 0x0f) | 0x70; // version nibble ~7
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Self(Uuid::from_bytes(bytes))
    }
}

impl Default for StrategyId {
    fn default() -> Self {
        Self::new()
    }
}

fn simple_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Buy,
    Sell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timeframe {
    M1,
    M5,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tick {
    pub symbol: Symbol,
    pub ts_exch: DateTime<Utc>,
    pub ts_local: DateTime<Utc>,
    pub bid: f64,
    pub ask: f64,
}

impl Tick {
    pub fn mid(&self) -> f64 {
        (self.bid + self.ask) * 0.5
    }

    pub fn spread(&self) -> f64 {
        (self.ask - self.bid).max(0.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bar {
    pub symbol: Symbol,
    pub timeframe: Timeframe,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub ts: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Opportunity {
    pub id: Uuid,
    pub symbol: Symbol,
    pub score: f64,
    pub confidence: f64,
    pub bid: f64,
    pub ask: f64,
    pub mid: f64,
    /// Ask-bid as a fraction of mid (multi-asset comparable).
    pub relative_spread: f64,
    /// Fractional mid change vs prior poll (positive = uptick).
    pub momentum: f64,
    /// Fractional mid change over a short exchange-time window (scanner `MOM_WINDOW_SECS`).
    /// Preferred by strategies over the fragile poll-to-poll `momentum`. 0.0 = unavailable.
    #[serde(default)]
    pub momentum_secs: f64,
    /// Realized mid-return vol per √second from the scanner mid ring (A1 σ-adaptive floors).
    /// `None` until the ring has enough non-zero returns — never invent a quiet σ.
    #[serde(default)]
    pub sigma_per_sec: Option<f64>,
    pub reasons: Vec<String>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Signal {
    pub id: Uuid,
    pub strategy_id: StrategyId,
    pub strategy_name: String,
    pub symbol: Symbol,
    pub side: Side,
    pub confidence: f64,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    /// Expected reward / risk in dollars (must be ≥ 1 for approval).
    pub reward_risk: f64,
    pub target_profit_usd: f64,
    pub max_loss_usd: f64,
    /// Estimated seconds to reach ~$2 target (lower = faster profit hunter).
    pub est_secs_to_target: f64,
    pub ts: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderIntent {
    pub signal_id: Uuid,
    pub strategy_id: StrategyId,
    pub symbol: Symbol,
    pub side: Side,
    pub qty: f64,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub min_hold_seconds: u64,
    pub max_hold_seconds: u64,
    pub confidence: f64,
    pub reward_risk: f64,
    pub target_profit_usd: f64,
    pub max_loss_usd: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClientOrderId(pub Uuid);

impl ClientOrderId {
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for ClientOrderId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderState {
    Pending,
    Submitted,
    Working,
    Filled,
    Cancelled,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderUpdate {
    pub client_id: ClientOrderId,
    pub state: OrderState,
    pub broker_id: Option<String>,
    pub fill_px: Option<f64>,
    pub fill_qty: Option<f64>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fill {
    pub client_id: ClientOrderId,
    pub symbol: Symbol,
    pub side: Side,
    pub px: f64,
    pub qty: f64,
    pub commission: f64,
    pub ts: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Position {
    pub symbol: Symbol,
    pub qty: f64,
    pub avg_px: f64,
    pub side: Side,
    pub strategy_id: StrategyId,
    pub opened_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Portfolio {
    pub equity: f64,
    pub balance: f64,
    pub open_positions: Vec<Position>,
    pub realized_pnl_today: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoredSignal {
    pub signal: Signal,
    pub score: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StrategyLedger {
    pub trades: u64,
    pub wins: u64,
    pub expectancy: f64,
    pub avg_hold_secs: f64,
    pub skip_rate: f64,
}

impl StrategyLedger {
    pub fn win_rate(&self) -> f64 {
        if self.trades == 0 {
            0.0
        } else {
            self.wins as f64 / self.trades as f64
        }
    }

    /// Fold a closed shadow trade into rolling expectancy / win-rate.
    pub fn record_trade(&mut self, pnl_usd: f64, hold_secs: f64) {
        self.trades += 1;
        if pnl_usd > 0.0 {
            self.wins += 1;
        }
        let n = self.trades as f64;
        self.expectancy += (pnl_usd - self.expectancy) / n;
        self.avg_hold_secs += (hold_secs - self.avg_hold_secs) / n;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapitalState {
    pub equity: f64,
    pub free_slots: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RiskDecision {
    Approve,
    Reject,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiskVerdict {
    pub decision: RiskDecision,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum KillReason {
    Manual,
    DailyLoss,
    BridgeError,
    Config,
    Other(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UniverseSnapshot {
    pub ticks: Vec<Tick>,
    pub bars: Vec<Bar>,
}

#[derive(Debug, Clone, Default)]
pub struct StratCtx {
    pub portfolio: Portfolio,
    pub now: Option<DateTime<Utc>>,
}

/// Hypothetical entry logged in shadow mode — never sent to MT5.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShadowIntent {
    pub id: ClientOrderId,
    pub strategy_name: String,
    pub symbol: Symbol,
    pub side: Side,
    pub qty: f64,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub target_profit_usd: f64,
    pub max_loss_usd: f64,
    pub min_hold_seconds: u64,
    pub max_hold_seconds: u64,
    pub confidence: f64,
    pub score: f64,
    pub opened_at: DateTime<Utc>,
}

/// Closed would-have trade with shadow P/L + post-close counterfactual.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShadowTrade {
    pub id: ClientOrderId,
    pub strategy_name: String,
    pub symbol: Symbol,
    pub side: Side,
    pub qty: f64,
    pub entry: f64,
    pub exit: f64,
    pub pnl_usd: f64,
    pub exit_reason: String,
    pub opened_at: DateTime<Utc>,
    pub closed_at: DateTime<Utc>,
    /// Original geometry kept so we can ask "if we hadn't closed…".
    #[serde(default)]
    pub original_stop_loss: f64,
    #[serde(default)]
    pub original_take_profit: f64,
    #[serde(default)]
    pub target_profit_usd: f64,
    #[serde(default)]
    pub max_loss_usd: f64,
    #[serde(default)]
    pub max_hold_seconds: u64,
    /// n/a | tracking | would_tp | would_sl | would_time
    #[serde(default = "default_would_status")]
    pub would_have_status: String,
    /// Mark / final PnL if we had held original SL/TP after the early close.
    #[serde(default)]
    pub would_have_pnl: Option<f64>,
    #[serde(default)]
    pub would_have_exit: Option<f64>,
    /// would_have_pnl − actual pnl (+ = leaving money on table / cut too early).
    #[serde(default)]
    pub regret_usd: Option<f64>,
    /// Gross mid-geometry PnL before round-trip costs.
    #[serde(default)]
    pub gross_pnl_usd: f64,
    /// Estimated round-trip costs (spread/commission/slip).
    #[serde(default)]
    pub costs_usd: f64,
    /// Net = gross − costs (authoritative for learning when costs enabled).
    #[serde(default)]
    pub net_pnl_usd: f64,
    /// Recent mid path during the hold (oldest→newest), capped for archive size.
    #[serde(default)]
    pub path_mids: Vec<f32>,
    /// Realized vol of path fractional returns (0 = unknown / short path).
    #[serde(default)]
    pub path_rvol: f64,
    /// End-to-end fractional mid change over the path.
    #[serde(default)]
    pub path_mom: f64,
    /// Fraction of first 3 path steps that moved against entry (0–1).
    #[serde(default)]
    pub adverse_3: f64,
    /// Relative spread at open decision.
    #[serde(default)]
    pub open_rel_spread: f64,
    /// Exchange→local lag at open (ms); 0 = unknown.
    #[serde(default)]
    pub open_lag_ms: i64,
    /// Calibrated p̂ the brain used when selecting this open.
    #[serde(default)]
    pub decision_p_hat: f64,
    /// 0=greedy 1=ucb 2=challenger at open.
    #[serde(default)]
    pub explore_kind: u8,
}

fn default_would_status() -> String {
    "n/a".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShadowPosition {
    pub intent: ShadowIntent,
    pub unrealized_pnl_usd: f64,
    pub last_mid: f64,
    /// Peak favorable unrealized $ since entry (for trailing).
    pub peak_pnl_usd: f64,
    /// Live survival probability of hitting TP before SL.
    pub survive_prob: f64,
    /// Last management decision note for the dashboard.
    pub manage_note: String,
    pub original_stop_loss: f64,
    pub original_take_profit: f64,
    /// C3: already banked ~50% at scale-out level (runner remains).
    #[serde(default)]
    pub scaled_out: bool,
    /// Decision context captured at open for hard-fill archive enrichment.
    #[serde(default)]
    pub open_rel_spread: f64,
    #[serde(default)]
    pub open_lag_ms: i64,
    #[serde(default)]
    pub decision_p_hat: f64,
    #[serde(default)]
    pub explore_kind: u8,
    /// Recent mids for live momentum (not shown on UI).
    #[serde(skip)]
    pub recent_mids: Vec<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShadowBook {
    #[serde(default)]
    pub opens: Vec<ShadowPosition>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub open: Option<ShadowPosition>, // Legacy field for backward compat on deserialize
    pub closed: Vec<ShadowTrade>,
    pub realized_pnl_usd: f64,
}

impl ShadowBook {
    pub fn floating_pnl(&self) -> f64 {
        self.opens
            .iter()
            .map(|p| p.unrealized_pnl_usd)
            .sum()
    }

    pub fn total_pnl(&self) -> f64 {
        self.realized_pnl_usd + self.floating_pnl()
    }

    /// Migrate old single-open state on first access after deserialize
    pub fn migrate_legacy(&mut self) {
        if let Some(legacy) = self.open.take() {
            if self.opens.is_empty() {
                self.opens.push(legacy);
            }
        }
    }
}

/// Live broker account info (read-only from sidecar `/account`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountInfo {
    pub balance: f64,
    pub equity: f64,
    pub margin_free: f64,
    #[serde(default)]
    pub currency: String,
    #[serde(default)]
    pub mt5_connected: bool,
}
