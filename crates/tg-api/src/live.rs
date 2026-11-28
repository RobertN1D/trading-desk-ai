//! Shared live desk snapshot for the shadow dashboard (Arc<Mutex>).

use serde::Serialize;
use std::sync::{Arc, Mutex};
use tg_core::{ScoredSignal, ShadowBook, ShadowTrade, Side, Tick};
use tg_learn::LearnSnapshot;

fn default_max_open_positions() -> usize {
    1
}

#[derive(Debug, Clone, Serialize)]
pub struct TickView {
    pub symbol: String,
    pub bid: f64,
    pub ask: f64,
    pub mid: f64,
    pub spread: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScoreView {
    pub strategy: String,
    pub symbol: String,
    pub side: String,
    pub confidence: f64,
    pub score: f64,
    pub est_secs_to_target: f64,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WinnerView {
    pub strategy: String,
    pub symbol: String,
    pub side: String,
    pub confidence: f64,
    pub score: f64,
    pub est_secs_to_target: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlotterRow {
    pub closed_at: String,
    pub strategy: String,
    pub symbol: String,
    pub side: String,
    pub entry: f64,
    pub exit: f64,
    pub pnl_usd: f64,
    pub gross_pnl_usd: f64,
    pub costs_usd: f64,
    pub net_pnl_usd: f64,
    pub exit_reason: String,
    /// n/a | tracking | would_tp | would_sl | would_time
    pub would_have_status: String,
    pub would_have_pnl: Option<f64>,
    /// would − actual (+ = cut left money / closed too early)
    pub regret_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenView {
    pub strategy: String,
    pub symbol: String,
    pub side: String,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub mid: f64,
    pub unrealized_pnl_usd: f64,
    pub peak_pnl_usd: f64,
    pub survive_prob: f64,
    pub manage_note: String,
    pub qty: f64,
    pub confidence: f64,
    pub score: f64,
    /// Adaptive edge budgets (replaces fixed $2).
    pub target_profit_usd: f64,
    pub max_loss_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeskSnapshot {
    pub trading_mode: String,
    pub feed_source: String,
    pub mt5_connected: bool,
    pub feed_note: Option<String>,
    pub watchlist: Vec<String>,
    pub strategies: Vec<String>,
    pub strategy_count: usize,
    pub target_profit_usd: f64,
    pub max_lot_size: f64,
    pub pick_best_of_best: bool,
    /// Configured concurrency cap (multi-open shadow book).
    #[serde(default = "default_max_open_positions")]
    pub max_open_positions: usize,
    pub halted: bool,
    pub live_orders: bool,
    pub cycle: u64,
    pub ticks: Vec<TickView>,
    pub scores: Vec<ScoreView>,
    pub winner: Option<WinnerView>,
    pub shadow: ShadowBook,
    pub open_view: Option<OpenView>,
    /// All concurrent shadow opens (multi-open book).
    #[serde(default)]
    pub opens: Vec<OpenView>,
    pub open_count: usize,
    pub blotter: Vec<BlotterRow>,
    pub last_closed: Option<ShadowTrade>,
    pub realized_pnl_usd: f64,
    pub floating_pnl_usd: f64,
    pub total_pnl_usd: f64,
    pub learn: Option<LearnSnapshot>,
    /// Quiet-tape funnel: scanner → strategy/mesh → ranked this cycle.
    pub funnel_opps: u64,
    pub funnel_signals: u64,
    pub funnel_strategy_signals: u64,
    pub funnel_mesh_signals: u64,
    pub funnel_ranked: u64,
    pub funnel_idle_reason: String,
    /// Compact archive health (session counters — reset on process restart).
    pub archive_signals: u64,
    pub archive_trades: u64,
    pub archive_ticks: u64,
    pub archive_parts: u64,
    pub archive_pending: u64,
    /// Equity the risk gate sees (starting equity + shadow P/L). Shadow only.
    pub account_equity: f64,
    /// Failed archive / SQLite / checkpoint writes this session (never silently swallowed).
    pub persist_errors: u64,
    pub persist_last_error: String,
    /// HTTP API listener bound OK (false only if started with TG_API_OPTIONAL=1 and bind failed).
    pub api_ok: bool,
    /// Lifetime archive parts on disk (F4).
    pub archive_disk_parts: u64,
    pub archive_disk_bytes: u64,
    /// Max |ts_local − ts_exch| this cycle (ms).
    pub latency_max_ms: i64,
    /// normal | defense | halt
    pub defense_state: String,
    /// Shadow opens refused by fill model (E1).
    pub fill_rejects: u64,
}

impl Default for DeskSnapshot {
    fn default() -> Self {
        Self {
            trading_mode: "shadow".into(),
            feed_source: "stub".into(),
            mt5_connected: false,
            feed_note: None,
            watchlist: Vec::new(),
            strategies: Vec::new(),
            strategy_count: 0,
            target_profit_usd: 2.0,
            max_lot_size: 0.01,
            pick_best_of_best: true,
            max_open_positions: default_max_open_positions(),
            halted: false,
            live_orders: false,
            cycle: 0,
            ticks: Vec::new(),
            scores: Vec::new(),
            winner: None,
            shadow: ShadowBook::default(),
            open_view: None,
            opens: Vec::new(),
            open_count: 0,
            blotter: Vec::new(),
            last_closed: None,
            realized_pnl_usd: 0.0,
            floating_pnl_usd: 0.0,
            total_pnl_usd: 0.0,
            learn: None,
            funnel_opps: 0,
            funnel_signals: 0,
            funnel_strategy_signals: 0,
            funnel_mesh_signals: 0,
            funnel_ranked: 0,
            funnel_idle_reason: String::new(),
            archive_signals: 0,
            archive_trades: 0,
            archive_ticks: 0,
            archive_parts: 0,
            archive_pending: 0,
            account_equity: 0.0,
            persist_errors: 0,
            persist_last_error: String::new(),
            api_ok: true,
            archive_disk_parts: 0,
            archive_disk_bytes: 0,
            latency_max_ms: 0,
            defense_state: "normal".into(),
            fill_rejects: 0,
        }
    }
}

pub type SharedDesk = Arc<Mutex<DeskSnapshot>>;

pub fn new_shared() -> SharedDesk {
    Arc::new(Mutex::new(DeskSnapshot::default()))
}

fn side_label(side: Side) -> String {
    match side {
        Side::Buy => "BUY".into(),
        Side::Sell => "SELL".into(),
    }
}

pub fn ticks_to_view(ticks: &[Tick]) -> Vec<TickView> {
    ticks
        .iter()
        .map(|t| TickView {
            symbol: t.symbol.as_str().to_string(),
            bid: t.bid,
            ask: t.ask,
            mid: t.mid(),
            spread: t.spread(),
        })
        .collect()
}

pub fn scores_to_view(scored: &[ScoredSignal]) -> Vec<ScoreView> {
    scored
        .iter()
        .map(|s| ScoreView {
            strategy: s.signal.strategy_name.clone(),
            symbol: s.signal.symbol.as_str().to_string(),
            side: side_label(s.signal.side),
            confidence: s.signal.confidence,
            score: s.score,
            est_secs_to_target: s.signal.est_secs_to_target,
            entry: s.signal.entry,
            stop_loss: s.signal.stop_loss,
            take_profit: s.signal.take_profit,
        })
        .collect()
}

pub fn winner_from(scored: &[ScoredSignal]) -> Option<WinnerView> {
    scored.first().map(|s| WinnerView {
        strategy: s.signal.strategy_name.clone(),
        symbol: s.signal.symbol.as_str().to_string(),
        side: side_label(s.signal.side),
        confidence: s.signal.confidence,
        score: s.score,
        est_secs_to_target: s.signal.est_secs_to_target,
    })
}

pub fn blotter_from(book: &ShadowBook) -> Vec<BlotterRow> {
    book.closed
        .iter()
        .rev()
        .take(50)
        .map(|t| BlotterRow {
            closed_at: t.closed_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            strategy: t.strategy_name.clone(),
            symbol: t.symbol.as_str().to_string(),
            side: side_label(t.side),
            entry: t.entry,
            exit: t.exit,
            pnl_usd: t.pnl_usd,
            gross_pnl_usd: t.gross_pnl_usd,
            costs_usd: t.costs_usd,
            net_pnl_usd: t.net_pnl_usd,
            exit_reason: t.exit_reason.clone(),
            would_have_status: t.would_have_status.clone(),
            would_have_pnl: t.would_have_pnl,
            regret_usd: t.regret_usd,
        })
        .collect()
}

/// Returns the first open position for dashboard display (or the one with largest |uPnL|)
pub fn open_from(book: &ShadowBook) -> Option<OpenView> {
    if book.opens.is_empty() {
        return None;
    }
    // Show the position with largest absolute unrealized PnL (most interesting)
    let p = book.opens.iter().max_by(|a, b| {
        a.unrealized_pnl_usd.abs().partial_cmp(&b.unrealized_pnl_usd.abs()).unwrap_or(std::cmp::Ordering::Equal)
    })?;
    
    Some(OpenView {
        strategy: p.intent.strategy_name.clone(),
        symbol: p.intent.symbol.as_str().to_string(),
        side: side_label(p.intent.side),
        entry: p.intent.entry,
        stop_loss: p.intent.stop_loss,
        take_profit: p.intent.take_profit,
        mid: p.last_mid,
        unrealized_pnl_usd: p.unrealized_pnl_usd,
        peak_pnl_usd: p.peak_pnl_usd,
        survive_prob: p.survive_prob,
        manage_note: p.manage_note.clone(),
        qty: p.intent.qty,
        confidence: p.intent.confidence,
        score: p.intent.score,
        target_profit_usd: p.intent.target_profit_usd,
        max_loss_usd: p.intent.max_loss_usd,
    })
}

/// Returns all open positions
pub fn opens_from(book: &ShadowBook) -> Vec<OpenView> {
    book.opens.iter().map(|p| OpenView {
        strategy: p.intent.strategy_name.clone(),
        symbol: p.intent.symbol.as_str().to_string(),
        side: side_label(p.intent.side),
        entry: p.intent.entry,
        stop_loss: p.intent.stop_loss,
        take_profit: p.intent.take_profit,
        mid: p.last_mid,
        unrealized_pnl_usd: p.unrealized_pnl_usd,
        peak_pnl_usd: p.peak_pnl_usd,
        survive_prob: p.survive_prob,
        manage_note: p.manage_note.clone(),
        qty: p.intent.qty,
        confidence: p.intent.confidence,
        score: p.intent.score,
        target_profit_usd: p.intent.target_profit_usd,
        max_loss_usd: p.intent.max_loss_usd,
    }).collect()
}
