//! Shadow / demo execution — **never** places MT5 orders.
//!
//! Live-manages would-have positions: trail stops, cut losses when survival
//! odds collapse, run profits when tape stays aligned.

use std::collections::HashMap;

use chrono::Utc;
use std::sync::Arc;

use tg_core::{
    default_symbol_specs, merge_symbol_specs, net_after_costs, price_move_to_usd,
    round_trip_cost_usd, spread_friction_usd, AdaptiveEdgeConfig, ClientOrderId, CostsConfig,
    ExecutionPort, OrderIntent, OrderState, OrderUpdate, ShadowBook, ShadowIntent, ShadowPosition,
    ShadowTrade, Side, SymbolSpec, Tick, TradingMode, TgError, TgResult,
};
use tg_learn::{survive_probability, survive_probability_vol, ExitPolicyHints};

/// Demo stub kept for compatibility — still never talks to MT5.
pub struct DemoExecution {
    mode: TradingMode,
    allow_demo_submit: bool,
    orders: HashMap<ClientOrderId, OrderIntent>,
}

impl DemoExecution {
    pub fn new(mode: TradingMode) -> Self {
        Self {
            mode,
            allow_demo_submit: false,
            orders: HashMap::new(),
        }
    }

    pub fn with_demo_submit(mut self, enabled: bool) -> Self {
        self.allow_demo_submit = enabled;
        self
    }
}

impl ExecutionPort for DemoExecution {
    fn submit(&mut self, intent: OrderIntent) -> TgResult<ClientOrderId> {
        if self.mode == TradingMode::Live {
            return Err(TgError::LiveDisabled);
        }
        let id = ClientOrderId::new();
        tracing::info!(
            ?id,
            symbol = %intent.symbol,
            side = ?intent.side,
            "demo stub: intent recorded (NO MT5 order)"
        );
        self.orders.insert(id, intent);
        Ok(id)
    }

    fn cancel(&mut self, id: ClientOrderId) -> TgResult<()> {
        self.orders.remove(&id);
        Ok(())
    }

    fn reconcile(&mut self) -> TgResult<Vec<OrderUpdate>> {
        Ok(self
            .orders
            .keys()
            .map(|id| OrderUpdate {
                client_id: *id,
                state: OrderState::Pending,
                broker_id: None,
                fill_px: None,
                fill_qty: None,
                message: Some("demo stub: not sent to MT5".into()),
            })
            .collect())
    }
}

/// Continues original SL/TP after an early shadow close — "if we hadn't exited…".
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WouldHaveTrack {
    pub id: ClientOrderId,
    pub side: Side,
    pub symbol: tg_core::Symbol,
    pub entry: f64,
    pub original_sl: f64,
    pub original_tp: f64,
    pub target_profit_usd: f64,
    pub max_loss_usd: f64,
    pub max_hold_seconds: u64,
    pub opened_at: chrono::DateTime<Utc>,
    pub closed_pnl: f64,
    #[serde(default = "default_wh_qty")]
    pub qty: f64,
}

fn default_wh_qty() -> f64 {
    0.01
}

/// Shadow fill realism (roadmap E1) — TP must clear by N ticks; optional widen reject.
#[derive(Debug, Clone)]
pub struct ShadowFillModel {
    pub enabled: bool,
    pub tp_miss_ticks: f64,
    pub widen_reject_mult: f64,
    pub open_reject_prob: f64,
}

impl Default for ShadowFillModel {
    fn default() -> Self {
        Self {
            enabled: true,
            tp_miss_ticks: 1.0,
            widen_reject_mult: 2.5,
            open_reject_prob: 0.0,
        }
    }
}

/// Shadow book — would-have trades only. Zero order paths to the broker.
pub struct ShadowExecution {
    book: ShadowBook,
    last_score: f64,
    strategy_names: HashMap<ClientOrderId, String>,
    would_haves: Vec<WouldHaveTrack>,
    costs: CostsConfig,
    specs: Arc<HashMap<String, SymbolSpec>>,
    /// Last known spread by symbol (for cost model on close).
    last_spread: HashMap<String, f64>,
    /// Rolling mean spread for widen-reject (E1).
    mean_spread: HashMap<String, f64>,
    fill_model: ShadowFillModel,
    /// Opens rejected by fill model this session.
    pub fill_rejects: u64,
    adaptive: AdaptiveEdgeConfig,
    /// Stashed at allocate time → stamped onto the open position.
    pending_open_rel_spread: f64,
    pending_open_lag_ms: i64,
    pending_decision_p_hat: f64,
    pending_explore_kind: u8,
    /// Brain-owned exit policy (self-healed from hard fills).
    exit_hints: ExitPolicyHints,
}

impl ShadowExecution {
    pub fn new() -> Self {
        Self::with_costs(CostsConfig::default())
    }

    pub fn with_costs(costs: CostsConfig) -> Self {
        Self {
            book: ShadowBook::default(),
            last_score: 0.0,
            strategy_names: HashMap::new(),
            would_haves: Vec::new(),
            costs,
            specs: Arc::new(default_symbol_specs()),
            last_spread: HashMap::new(),
            mean_spread: HashMap::new(),
            fill_model: ShadowFillModel::default(),
            fill_rejects: 0,
            adaptive: AdaptiveEdgeConfig::default(),
            pending_open_rel_spread: 0.0,
            pending_open_lag_ms: 0,
            pending_decision_p_hat: 0.0,
            pending_explore_kind: 0,
            exit_hints: ExitPolicyHints::default(),
        }
    }

    pub fn set_exit_hints(&mut self, hints: ExitPolicyHints) {
        self.exit_hints = hints;
    }

    pub fn set_symbol_specs(&mut self, overrides: Vec<SymbolSpec>) {
        if overrides.is_empty() {
            return;
        }
        let merged = merge_symbol_specs(&self.specs, overrides);
        self.specs = Arc::new(merged);
    }

    fn estimate_pnl(&self, intent: &ShadowIntent, mid: f64) -> f64 {
        let spec = self.specs.get(intent.symbol.as_str());
        let anchor_tp = self
            .book
            .opens
            .iter()
            .find(|p| p.intent.id == intent.id)
            .map(|p| p.original_take_profit)
            .unwrap_or(intent.take_profit);
        estimate_unrealized_with_spec_tp(intent, mid, spec, anchor_tp)
    }

    /// Exit fill price: when side_fills, close longs at bid / shorts at ask so
    /// spread lives in the fill (and is not also subtracted in apply_costs).
    fn exit_fill_px(&self, side: Side, tick: &Tick, fallback_mid: f64) -> f64 {
        if self.costs.side_fills {
            match side {
                Side::Buy => {
                    if tick.bid > 0.0 {
                        tick.bid
                    } else {
                        fallback_mid
                    }
                }
                Side::Sell => {
                    if tick.ask > 0.0 {
                        tick.ask
                    } else {
                        fallback_mid
                    }
                }
            }
        } else {
            fallback_mid
        }
    }

    pub fn set_adaptive_edge(&mut self, cfg: AdaptiveEdgeConfig) {
        self.adaptive = cfg;
    }

    pub fn set_fill_model(&mut self, model: ShadowFillModel) {
        self.fill_model = model;
    }

    pub fn fill_model(&self) -> &ShadowFillModel {
        &self.fill_model
    }

    /// E1: refuse open when spread is abnormally wide or Bernoulli reject fires.
    pub fn accept_open(&mut self, symbol: &str, spread: f64) -> Result<(), String> {
        if !self.fill_model.enabled {
            return Ok(());
        }
        let typical = self.mean_spread.get(symbol).copied().unwrap_or(spread);
        if self.fill_model.widen_reject_mult > 0.0
            && typical > 0.0
            && spread > typical * self.fill_model.widen_reject_mult
        {
            self.fill_rejects = self.fill_rejects.saturating_add(1);
            return Err(format!(
                "fill reject: spread {spread:.6} > {:.1}× typical {typical:.6}",
                self.fill_model.widen_reject_mult
            ));
        }
        if self.fill_model.open_reject_prob > 0.0 {
            // Deterministic hash of time+symbol — no RNG dependency.
            let h = (Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64)
                .wrapping_mul(0x9E3779B97F4A7C15)
                .wrapping_add(symbol.len() as u64);
            let u = (h % 10_000) as f64 / 10_000.0;
            if u < self.fill_model.open_reject_prob {
                self.fill_rejects = self.fill_rejects.saturating_add(1);
                return Err("fill reject: stochastic open miss".into());
            }
        }
        Ok(())
    }

    pub fn set_costs(&mut self, costs: CostsConfig) {
        self.costs = costs;
    }

    pub fn costs(&self) -> &CostsConfig {
        &self.costs
    }

    pub fn book(&self) -> &ShadowBook {
        &self.book
    }

    pub fn would_haves(&self) -> &[WouldHaveTrack] {
        &self.would_haves
    }

    pub fn set_pending_score(&mut self, score: f64) {
        self.last_score = score;
    }

    /// Capture decision-time market/brain context for the next hard open.
    pub fn set_pending_decision_ctx(
        &mut self,
        rel_spread: f64,
        lag_ms: i64,
        decision_p_hat: f64,
        explore_kind: u8,
    ) {
        self.pending_open_rel_spread = rel_spread;
        self.pending_open_lag_ms = lag_ms;
        self.pending_decision_p_hat = decision_p_hat;
        self.pending_explore_kind = explore_kind;
    }

    /// Re-arm open + blotter + unfinished would-have tracks after restart.
    pub fn restore_runtime(
        &mut self,
        opens: Vec<ShadowPosition>,
        closed: Vec<ShadowTrade>,
        realized_pnl_usd: f64,
        would_haves: Vec<WouldHaveTrack>,
    ) {
        self.book.opens = opens;
        self.book.closed = closed;
        if self.book.closed.len() > 100 {
            let drain = self.book.closed.len() - 100;
            self.book.closed.drain(0..drain);
        }
        self.book.realized_pnl_usd = realized_pnl_usd;
        self.would_haves = would_haves;
        if self.would_haves.len() > 32 {
            let drain = self.would_haves.len() - 32;
            self.would_haves.drain(0..drain);
        }
        // Downtime must not count toward max_hold — otherwise resume → instant time_stop.
        let now = Utc::now();
        for p in &mut self.book.opens {
            p.intent.opened_at = now;
        }
        self.strategy_names.clear();
        for p in &self.book.opens {
            self.strategy_names
                .insert(p.intent.id, p.intent.strategy_name.clone());
            self.last_score = p.intent.score; // Last one wins for now
        }
    }

    fn apply_costs(&self, trade: &mut ShadowTrade) {
        let gross = if trade.gross_pnl_usd.abs() > 1e-12 {
            trade.gross_pnl_usd
        } else {
            trade.pnl_usd
        };
        trade.gross_pnl_usd = gross;
        let mid = (trade.entry + trade.exit) * 0.5;
        let spread = self
            .last_spread
            .get(trade.symbol.as_str())
            .copied()
            .unwrap_or_else(|| (trade.entry - trade.exit).abs().min(mid * 0.0002));
        let spec = self.specs.get(trade.symbol.as_str());
        let costs = round_trip_cost_usd(&self.costs, spec, trade.qty, mid, spread);
        trade.costs_usd = costs;
        trade.net_pnl_usd = net_after_costs(gross, costs);
        // Authoritative blotter / brain PnL is net when costs are charged.
        if self.costs.charge_spread || self.costs.commission_per_lot_side > 0.0 {
            trade.pnl_usd = trade.net_pnl_usd;
        } else {
            trade.net_pnl_usd = gross;
            trade.pnl_usd = gross;
        }
    }

    fn push_closed(&mut self, mut trade: ShadowTrade, remove_id: ClientOrderId) -> ShadowTrade {
        if let Some(pos) = self.book.opens.iter().find(|p| p.intent.id == remove_id) {
            stamp_path_context(&mut trade, pos);
        }
        self.apply_costs(&mut trade);
        let trackable = matches!(
            trade.exit_reason.as_str(),
            "cut_loss"
                | "cut_drawdown"
                | "prob_bank"
                | "soft_tp"
                | "giveback_bank"
                | "trail_lock"
                | "stale_exit"
                | "time_stop"
                | "exceptional_switch"
        );
        if trackable
            && trade.original_take_profit > 0.0
            && trade.original_stop_loss > 0.0
        {
            trade.would_have_status = "tracking".into();
            trade.would_have_pnl = Some(trade.pnl_usd);
            trade.would_have_exit = Some(trade.exit);
            trade.regret_usd = Some(0.0);
            if self.would_haves.len() >= 32 {
                self.would_haves.remove(0);
            }
            self.would_haves.push(WouldHaveTrack {
                id: trade.id,
                side: trade.side,
                symbol: trade.symbol.clone(),
                entry: trade.entry,
                original_sl: trade.original_stop_loss,
                original_tp: trade.original_take_profit,
                target_profit_usd: trade.target_profit_usd.max(0.01),
                max_loss_usd: trade.max_loss_usd.max(0.01),
                max_hold_seconds: trade.max_hold_seconds.max(60),
                opened_at: trade.opened_at,
                closed_pnl: trade.pnl_usd,
                qty: trade.qty.max(0.001),
            });
        } else {
            trade.would_have_status = "n/a".into();
        }

        self.book.realized_pnl_usd += trade.pnl_usd;
        self.book.closed.push(trade.clone());
        if self.book.closed.len() > 100 {
            let drain = self.book.closed.len() - 100;
            self.book.closed.drain(0..drain);
        }
        // Remove the specific position
        self.book.opens.retain(|p| p.intent.id != remove_id);
        trade
    }

    /// Mark open counterfactuals vs live ticks. Returns newly resolved trades for learning.
    pub fn resolve_would_haves(&mut self, ticks: &[Tick]) -> Vec<ShadowTrade> {
        let mut remain = Vec::new();
        let mut resolved = Vec::new();
        let now = Utc::now();
        for wh in self.would_haves.drain(..) {
            let mid = ticks
                .iter()
                .find(|t| t.symbol.as_str() == wh.symbol.as_str())
                .map(|t| t.mid());
            let Some(mid) = mid else {
                remain.push(wh);
                continue;
            };
            let held = (now - wh.opened_at).num_seconds().max(0) as u64;
            let (hit_tp, hit_sl) = match wh.side {
                Side::Buy => (mid >= wh.original_tp, mid <= wh.original_sl),
                Side::Sell => (mid <= wh.original_tp, mid >= wh.original_sl),
            };
            let timed = held >= wh.max_hold_seconds;
            // Prefer tick economics so mark doesn't depend on TP geometry theater.
            let spec = self.specs.get(wh.symbol.as_str());
            let mark = if let Some(s) = spec.filter(|s| s.usd_per_price_unit_per_lot() > 0.0) {
                let signed = match wh.side {
                    Side::Buy => mid - wh.entry,
                    Side::Sell => wh.entry - mid,
                };
                // Would-have tracks use 0.01 lot convention when qty unknown on track.
                price_move_to_usd(s, signed, wh.qty.max(0.001))
                    .clamp(-wh.max_loss_usd, wh.target_profit_usd * 1.35)
            } else {
                let progress = match wh.side {
                    Side::Buy => {
                        (mid - wh.entry) / (wh.original_tp - wh.entry).abs().max(1e-12)
                    }
                    Side::Sell => {
                        (wh.entry - mid) / (wh.entry - wh.original_tp).abs().max(1e-12)
                    }
                };
                (progress * wh.target_profit_usd)
                    .clamp(-wh.max_loss_usd, wh.target_profit_usd * 1.35)
            };

            let (status, pnl, exit) = if hit_tp {
                ("would_tp", wh.target_profit_usd, wh.original_tp)
            } else if hit_sl {
                ("would_sl", -wh.max_loss_usd, wh.original_sl)
            } else if timed {
                ("would_time", mark, mid)
            } else {
                // Still tracking — update blotter live mark.
                if let Some(t) = self
                    .book
                    .closed
                    .iter_mut()
                    .rev()
                    .find(|t| t.id == wh.id)
                {
                    t.would_have_status = "tracking".into();
                    t.would_have_pnl = Some(mark);
                    t.would_have_exit = Some(mid);
                    t.regret_usd = Some(mark - wh.closed_pnl);
                }
                remain.push(wh);
                continue;
            };

            if let Some(t) = self
                .book
                .closed
                .iter_mut()
                .rev()
                .find(|t| t.id == wh.id)
            {
                t.would_have_status = status.into();
                t.would_have_pnl = Some(pnl);
                t.would_have_exit = Some(exit);
                t.regret_usd = Some(pnl - wh.closed_pnl);
                resolved.push(t.clone());
            }
        }
        self.would_haves = remain;
        resolved
    }

    /// Record a shadow entry from an approved intent. Never sends to MT5.
    pub fn open_shadow(&mut self, intent: OrderIntent, strategy_name: String) -> ShadowIntent {
        self.open_shadow_at(intent, strategy_name, None)
    }

    /// Shadow open with optional live tick so `side_fills` can enter at ask/bid
    /// (matching exit fills). Without a tick, falls back to intent mid entry.
    pub fn open_shadow_at(
        &mut self,
        intent: OrderIntent,
        strategy_name: String,
        tick: Option<&Tick>,
    ) -> ShadowIntent {
        let id = ClientOrderId::new();
        let mid_entry = intent.entry;
        let (entry, stop_loss, take_profit) = if self.costs.side_fills {
            if let Some(t) = tick {
                let fill = match intent.side {
                    Side::Buy if t.ask > 0.0 => t.ask,
                    Side::Sell if t.bid > 0.0 => t.bid,
                    _ => mid_entry,
                };
                // Preserve SL/TP geometry relative to the mid-based plan.
                let delta = fill - mid_entry;
                (fill, intent.stop_loss + delta, intent.take_profit + delta)
            } else {
                (mid_entry, intent.stop_loss, intent.take_profit)
            }
        } else {
            (mid_entry, intent.stop_loss, intent.take_profit)
        };
        let last_mid = tick.map(|t| t.mid()).filter(|m| *m > 0.0).unwrap_or(entry);
        let shadow = ShadowIntent {
            id,
            strategy_name: strategy_name.clone(),
            symbol: intent.symbol.clone(),
            side: intent.side,
            qty: intent.qty,
            entry,
            stop_loss,
            take_profit,
            target_profit_usd: intent.target_profit_usd,
            max_loss_usd: intent.max_loss_usd,
            min_hold_seconds: intent.min_hold_seconds,
            max_hold_seconds: intent.max_hold_seconds,
            confidence: intent.confidence,
            score: self.last_score,
            opened_at: Utc::now(),
        };
        self.strategy_names.insert(id, strategy_name);
        self.book.opens.push(ShadowPosition {
            intent: shadow.clone(),
            unrealized_pnl_usd: 0.0,
            last_mid,
            peak_pnl_usd: 0.0,
            survive_prob: 0.55,
            manage_note: "armed — watching tape".into(),
            original_stop_loss: stop_loss,
            original_take_profit: take_profit,
            scaled_out: false,
            open_rel_spread: self.pending_open_rel_spread,
            open_lag_ms: self.pending_open_lag_ms,
            decision_p_hat: self.pending_decision_p_hat,
            explore_kind: self.pending_explore_kind,
            recent_mids: vec![last_mid],
        });
        tracing::info!(
            ?id,
            strategy = %shadow.strategy_name,
            symbol = %shadow.symbol,
            side = ?shadow.side,
            entry = shadow.entry,
            sl = shadow.stop_loss,
            tp = shadow.take_profit,
            G = shadow.target_profit_usd,
            L = shadow.max_loss_usd,
            open_count = self.book.opens.len(),
            side_fill = self.costs.side_fills && tick.is_some(),
            "SHADOW open (would-have; NO MT5 order)"
        );
        shadow
    }

    pub fn has_open(&self) -> bool {
        !self.book.opens.is_empty()
    }

    pub fn open_count(&self) -> usize {
        self.book.opens.len()
    }

    /// Force-close ALL open shadows at mid (exceptional switch / flatten). Never sends MT5 orders.
    /// Returns Vec of closed trades.
    pub fn force_close(&mut self, ticks: &[Tick], reason: &str) -> Vec<ShadowTrade> {
        let mut trades = Vec::new();
        let positions: Vec<_> = self.book.opens.iter().map(|p| {
            let sym = p.intent.symbol.as_str();
            let mid = ticks
                .iter()
                .find(|t| t.symbol.as_str() == sym)
                .map(|t| t.mid())
                .unwrap_or(p.last_mid);
            (p.intent.clone(), mid, p.original_stop_loss, p.original_take_profit)
        }).collect();

        for (intent, mid, original_sl, original_tp) in positions {
            let pnl = self.estimate_pnl(&intent, mid);
            let trade = self.push_closed(empty_trade(
                intent.id,
                &intent.strategy_name,
                &intent.symbol,
                intent.side,
                intent.qty,
                intent.entry,
                mid,
                pnl,
                reason,
                intent.opened_at,
                original_sl,
                original_tp,
                intent.target_profit_usd,
                intent.max_loss_usd,
                intent.max_hold_seconds,
            ), intent.id);
            tracing::info!(
                ?trade.id,
                strategy = %trade.strategy_name,
                symbol = %trade.symbol,
                side = ?trade.side,
                pnl = trade.pnl_usd,
                net = trade.net_pnl_usd,
                costs = trade.costs_usd,
                reason = %trade.exit_reason,
                path_n = trade.path_mids.len(),
                remaining = self.book.opens.len(),
                "SHADOW force-close (would-have; NO MT5 order)"
            );
            trades.push(trade);
        }
        trades
    }

    /// Force-close open shadow for a specific symbol. Returns closed trade if any.
    pub fn force_close_symbol(&mut self, ticks: &[Tick], reason: &str, symbol: &str) -> Option<ShadowTrade> {
        let pos_data = self.book.opens.iter().find(|p| p.intent.symbol.as_str() == symbol).map(|p| {
            let sym = p.intent.symbol.as_str();
            let mid = ticks
                .iter()
                .find(|t| t.symbol.as_str() == sym)
                .map(|t| t.mid())
                .unwrap_or(p.last_mid);
            (p.intent.clone(), mid, p.original_stop_loss, p.original_take_profit)
        })?;

        let (intent, mid, original_sl, original_tp) = pos_data;
        let pnl = self.estimate_pnl(&intent, mid);
        let trade = self.push_closed(empty_trade(
            intent.id,
            &intent.strategy_name,
            &intent.symbol,
            intent.side,
            intent.qty,
            intent.entry,
            mid,
            pnl,
            reason,
            intent.opened_at,
            original_sl,
            original_tp,
            intent.target_profit_usd,
            intent.max_loss_usd,
            intent.max_hold_seconds,
        ), intent.id);
        tracing::info!(
            ?trade.id,
            strategy = %trade.strategy_name,
            symbol = %trade.symbol,
            side = ?trade.side,
            pnl = trade.pnl_usd,
            net = trade.net_pnl_usd,
            costs = trade.costs_usd,
            reason = %trade.exit_reason,
            path_n = trade.path_mids.len(),
            "SHADOW force-close-symbol (would-have; NO MT5 order)"
        );
        Some(trade)
    }

    /// Mark open shadows vs ticks; adapt SL/TP; close on TP / SL / cut / time-stop.
    /// Returns Vec of closed trades this tick.
    pub fn on_ticks(&mut self, ticks: &[Tick]) -> Vec<ShadowTrade> {
        for t in ticks {
            let spr = t.spread();
            let key = t.symbol.as_str().to_string();
            self.last_spread.insert(key.clone(), spr);
            let e = self.mean_spread.entry(key).or_insert(spr);
            *e = 0.92 * *e + 0.08 * spr;
        }

        let mut closes = Vec::new();
        let mut scale_outs = Vec::new(); // (index, mid)
        let mut to_close = Vec::new(); // (index, reason, exit, pnl, original_sl, original_tp)

        // First pass: collect all position data WITHOUT mutating
        let position_data: Vec<_> = self.book.opens.iter().enumerate().map(|(idx, pos)| {
            (idx, pos.intent.clone(), pos.original_stop_loss, pos.original_take_profit, pos.intent.symbol.clone())
        }).collect();

        // Second pass: mutate positions and determine exits
        for (idx, intent, original_sl, original_tp, symbol) in position_data {
            let sym = symbol.as_str();
            let Some(tick) = ticks.iter().find(|t| t.symbol.as_str() == sym) else {
                continue;
            };
            let mid = tick.mid();

            // Adaptive management mutates SL/TP / may request early exit or scale-out.
            // Pass full tick so uPnL marks at exit side (bid/ask), not mid after side-fill entry.
            let manage_exit = self.adapt_open_at(idx, tick);
            if manage_exit == Some("scale_out") {
                scale_outs.push((idx, mid));
                continue;
            }

            let held = (Utc::now() - intent.opened_at).num_seconds().max(0) as u64;

            // E1: TP fill requires mid past TP by N tick_size (touch alone is fantasy).
            let miss = if self.fill_model.enabled {
                let tick_sz = self
                    .specs
                    .get(sym)
                    .map(|s| s.tick_size)
                    .unwrap_or(0.0)
                    .max(0.0);
                self.fill_model.tp_miss_ticks.max(0.0) * tick_sz
            } else {
                0.0
            };
            // With side_fills, barriers must use the closeable price (bid/ask), not mid —
            // else uPnL can sit past −L while mid hasn't crossed SL (live XAG −$3.45 case).
            let barrier_px = if self.costs.side_fills {
                self.exit_fill_px(intent.side, tick, mid)
            } else {
                mid
            };
            let (hit_tp, hit_sl) = match intent.side {
                Side::Buy => (
                    barrier_px >= intent.take_profit + miss,
                    barrier_px <= intent.stop_loss,
                ),
                Side::Sell => (
                    barrier_px <= intent.take_profit - miss,
                    barrier_px >= intent.stop_loss,
                ),
            };
            let past_min = held >= intent.min_hold_seconds;
            let time_stop = held >= intent.max_hold_seconds;

            // Trailed SL in profit must not look like a hard thesis stop_loss.
            let sl_trailed = match intent.side {
                Side::Buy => intent.stop_loss > original_sl + 1e-9,
                Side::Sell => intent.stop_loss + 1e-9 < original_sl,
            };
            let reason = if hit_sl {
                if sl_trailed {
                    Some("trail_lock")
                } else {
                    Some("stop_loss")
                }
            } else if manage_exit.is_some() {
                manage_exit
            } else if hit_tp && past_min {
                Some("take_profit")
            } else if time_stop {
                Some("time_stop")
            } else {
                None
            };

            if let Some(reason) = reason {
                let is_metal = matches!(
                    intent.symbol.as_str(),
                    "XAUUSD" | "XAGUSD" | "UKOIL.sp"
                );
                let risk_cap = if is_metal {
                    intent.max_loss_usd.max(0.40).min(0.65)
                } else {
                    intent.max_loss_usd.max(0.40)
                };
                let exit = match reason {
                    // Side fills: never invent a mid/TP print — exit at the closeable side.
                    "take_profit" if self.costs.side_fills => {
                        self.exit_fill_px(intent.side, tick, intent.take_profit)
                    }
                    "take_profit" => intent.take_profit,
                    // Hard SL fill at the stop price (would-have), not a gapped bid past L.
                    "stop_loss" => intent.stop_loss,
                    "trail_lock" if self.costs.side_fills => {
                        self.exit_fill_px(intent.side, tick, intent.stop_loss)
                    }
                    "trail_lock" => intent.stop_loss,
                    // Discretionary cuts: if tape gapped past risk_cap, exit at the cap
                    // price — live printed −$1.18 on a $0.65 decision in ~3s.
                    "cut_loss" | "cut_drawdown" => {
                        let gap = self.exit_fill_px(intent.side, tick, mid);
                        let gap_pnl = self.estimate_pnl(&intent, gap);
                        let cap_pnl = -risk_cap;
                        if gap_pnl < cap_pnl - 1e-9 {
                            pnl_to_price_with_spec(
                                &intent,
                                cap_pnl,
                                self.specs.get(intent.symbol.as_str()),
                                original_tp,
                            )
                        } else {
                            gap
                        }
                    }
                    _ => self.exit_fill_px(intent.side, tick, mid),
                };
                // Mark-to-market for adaptive exits via SymbolSpec.
                let marked = self.estimate_pnl(&intent, exit);
                let pnl = match reason {
                    // With side_fills, forced ±G/L was fantasy (entry ask, exit mid TP).
                    "take_profit" if !self.costs.side_fills
                        && (intent.take_profit - original_tp).abs() < 1e-9 =>
                    {
                        intent.target_profit_usd
                    }
                    "stop_loss" => (-intent.max_loss_usd).max(-risk_cap * 1.05),
                    "cut_loss" | "cut_drawdown" => marked.max(-risk_cap * 1.05),
                    "trail_lock" | "prob_bank" | "soft_tp" | "giveback_bank" => marked.max(0.0),
                    _ => marked,
                };
                to_close.push((idx, reason, exit, pnl, original_sl, original_tp));
            }
        }

        // Handle scale-outs (don't remove positions)
        for (idx, mid) in scale_outs {
            if let Some(trade) = self.apply_scale_out_at(idx, mid) {
                closes.push(trade);
            }
        }

        // Third pass: close positions (in reverse order to maintain indices)
        to_close.sort_by_key(|(idx, _, _, _, _, _)| std::cmp::Reverse(*idx));
        for (idx, reason, exit, pnl, original_sl, original_tp) in to_close {
            if idx >= self.book.opens.len() {
                continue;
            }
            let pos = &self.book.opens[idx];
            let intent = pos.intent.clone();
            let trade = self.push_closed(empty_trade(
                intent.id,
                &intent.strategy_name,
                &intent.symbol,
                intent.side,
                intent.qty,
                intent.entry,
                exit,
                pnl,
                reason,
                intent.opened_at,
                original_sl,
                original_tp,
                intent.target_profit_usd,
                intent.max_loss_usd,
                intent.max_hold_seconds,
            ), intent.id);
            tracing::info!(
                ?trade.id,
                strategy = %trade.strategy_name,
                symbol = %trade.symbol,
                side = ?trade.side,
                pnl = trade.pnl_usd,
                net = trade.net_pnl_usd,
                costs = trade.costs_usd,
                reason = %trade.exit_reason,
                path_n = trade.path_mids.len(),
                would = %trade.would_have_status,
                remaining = self.book.opens.len(),
                "SHADOW close (would-have; NO MT5 order)"
            );
            closes.push(trade);
        }

        closes
    }

    /// Trail / cut / extend while open (by index). Returns early-exit reason if organism cuts.
    fn adapt_open_at(&mut self, idx: usize, tick: &Tick) -> Option<&'static str> {
        let mid = tick.mid();
        let side = self.book.opens.get(idx)?.intent.side;
        // Honest mark: what you'd get if you closed now (exit side), not mid theater.
        let mark_px = if self.costs.side_fills {
            self.exit_fill_px(side, tick, mid)
        } else {
            mid
        };
        let Some(pos) = self.book.opens.get_mut(idx) else {
            return None;
        };
        pos.recent_mids.push(mid);
        if pos.recent_mids.len() > 24 {
            let drain = pos.recent_mids.len() - 24;
            pos.recent_mids.drain(0..drain);
        }
        let momentum = short_momentum(&pos.recent_mids);
        let rvol = realized_vol_frac(&pos.recent_mids);
        let mut intent = pos.intent.clone();
        let spec = self.specs.get(intent.symbol.as_str());
        let unrealized = estimate_unrealized_with_spec(&intent, mark_px, spec);
        pos.last_mid = mid;
        pos.unrealized_pnl_usd = unrealized;
        pos.peak_pnl_usd = pos.peak_pnl_usd.max(unrealized);
        let mom_p = survive_probability(
            intent.side,
            intent.entry,
            intent.stop_loss,
            intent.take_profit,
            mid,
            momentum,
        );
        // C1: blend path-vol/spread survive once ≥6 mids exist.
        let survive = if pos.recent_mids.len() >= 6 {
            let spr = self
                .last_spread
                .get(intent.symbol.as_str())
                .copied()
                .unwrap_or(0.0);
            let vol_p = survive_probability_vol(
                intent.side,
                intent.entry,
                intent.stop_loss,
                intent.take_profit,
                mid,
                rvol,
                spr,
            );
            0.55 * mom_p + 0.45 * vol_p
        } else {
            mom_p
        };
        pos.survive_prob = survive;

        let held = (Utc::now() - intent.opened_at).num_seconds().max(0) as u64;
        let favor_mom = match intent.side {
            Side::Buy => momentum,
            Side::Sell => -momentum,
        };

        let g = intent.target_profit_usd.max(0.01);
        let p = pos.survive_prob;
        let sym = intent.symbol.as_str();
        // Gold/oil need room — 50¢ noise must NOT auto-kill the trade.
        // Floors come from brain ExitPolicyHints (self-healed from hard cuts).
        let (noise_floor, cut_wait, mom_adverse) = match sym {
            "XAUUSD" | "XAGUSD" | "UKOIL.sp" => (
                self.exit_hints.metal_noise_floor,
                self.exit_hints.metal_cut_wait,
                -0.00004,
            ),
            ".DXA-" => (0.55, 14_u64, -0.000025),
            _ => (
                self.exit_hints.fx_noise_floor,
                self.exit_hints.fx_cut_wait,
                -0.00002,
            ),
        };

        // ── Probability-first exits (do NOT cling to rigid $2) ──────────────
        // Bank scraps when edge dies while green — but require a real scrap, not noise.
        if held >= 10 && unrealized >= 0.25 && p < 0.34 && favor_mom <= 0.0 {
            pos.manage_note = format!(
                "PROB BANK — edge dead (survive {:.0}%) · take ${:.2}",
                p * 100.0,
                unrealized
            );
            return Some("prob_bank");
        }

        let spr = self.last_spread.get(sym).copied().unwrap_or(0.0);
        let spec = self.specs.get(sym);
        let charged = round_trip_cost_usd(&self.costs, spec, intent.qty, pos.last_mid, spr);
        // With side_fills, blotter cost is 0 but friction still exists in fills — use it for gates.
        let rt_cost = if self.costs.side_fills {
            spread_friction_usd(spec, intent.qty, pos.last_mid, spr).max(charged)
        } else {
            charged
        };

        // Giveback: bank remaining green after a real scrap peak fades.
        // Old g×0.40 / $0.20 floors never fired on FX (peaks ~$0.07) → stale_exit red.
        // Also: EURUSD peaked $0.11 then cost_scraped $0.01 because p stayed >0.46 —
        // once peak is real, fading below 40% of peak is enough to bank (don't wait for p).
        let peak_need = (rt_cost + 0.05).max(g * 0.10).max(0.08);
        let fade = unrealized < pos.peak_pnl_usd * 0.55;
        let deep_fade = unrealized <= pos.peak_pnl_usd * 0.40;
        if held >= 10
            && pos.peak_pnl_usd >= peak_need
            && unrealized >= 0.05
            && fade
            && (p < 0.48 || deep_fade)
        {
            pos.manage_note = format!(
                "GIVEBACK BANK — peak ${:.2}→${:.2} survive {:.0}%",
                pos.peak_pnl_usd,
                unrealized,
                p * 100.0
            );
            return Some("giveback_bank");
        }

        // Soft dynamic TP: bank when meaningfully green + survival softens,
        // and mark clears estimated round-trip cost + buffer (net-positive scrap).
        let soft_frac = self.adaptive.soft_bank_frac.clamp(0.25, 0.85);
        let min_bank = (rt_cost + 0.05).max(g * 0.18);
        if held >= 12 && unrealized >= (g * soft_frac).max(min_bank) && p < 0.46 {
            pos.manage_note = format!(
                "SOFT TP — ${:.2} of adaptive G ${:.2} · cost~${:.2} · survive {:.0}%",
                unrealized, g, rt_cost, p * 100.0
            );
            return Some("soft_tp");
        }
        // Micro-bank: edge dying while still net-green after friction — book the scrap
        // before mean-revert eats the only winner of the cycle (small-G FX scalp path).
        let micro_bank = (rt_cost + 0.05).max(0.10);
        if held >= 10 && unrealized >= micro_bank && p < 0.42 && favor_mom <= 0.0 {
            pos.manage_note = format!(
                "MICRO BANK — edge fade survive {:.0}% · take ${:.2} (rt~${:.2})",
                p * 100.0,
                unrealized,
                rt_cost
            );
            return Some("soft_tp");
        }

        // C3: bank ~½ once mark clears scale_out_frac of adaptive G.
        let scale_trigger = (g * self.adaptive.scale_out_frac.clamp(0.30, 0.90)).max(0.35);
        if !pos.scaled_out
            && held >= 18
            && unrealized >= scale_trigger
            && p >= 0.42
            && intent.qty > 0.005
        {
            pos.manage_note = format!(
                "SCALE-OUT — bank ~½ at ${:.2} (G=${g:.2}) · runner stays (survive {:.0}%)",
                unrealized,
                p * 100.0
            );
            return Some("scale_out");
        }

        // Cost scrap: free a dead-flat slot — never lock mid-red (that was a death-by-cuts bug:
        // mid looked ~flat, side-fill exit realized −$0.08..−$0.16 over and over).
        if held >= intent.min_hold_seconds.max(60)
            && unrealized >= 0.0
            && unrealized < rt_cost.max(0.08)
            && p < 0.44
        {
            pos.manage_note = format!(
                "COST SCRAP — flat/green vs rt~${rt_cost:.2} after {held}s · uPnL ${unrealized:.2}"
            );
            return Some("cost_scrap");
        }

        // Stale scrap: floor from heal ExitPolicyHints (raises when OPE regret says early cut).
        let stale_after = {
            let hz = intent
                .strategy_name
                .split_once('@')
                .and_then(|(_, r)| {
                    r.chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .parse::<u64>()
                        .ok()
                })
                .unwrap_or(0);
            let floor = self.exit_hints.stale_floor_secs.max(120);
            let from_hz = if hz > 0 { hz.saturating_mul(3) } else { floor };
            from_hz
                .max(floor)
                .min(intent.max_hold_seconds.saturating_sub(30).max(floor))
        };
        // Stale only near-flat/green never-peaked slots. Locking −$0.11 red via
        // stale (never-green GBPUSD) was a silent bleed — leave those to cut/time.
        let had_scrap_peak = pos.peak_pnl_usd >= (rt_cost + 0.05).max(0.08);
        if held >= stale_after
            && unrealized >= -(rt_cost.max(0.05))
            && unrealized.abs() < g * 0.10
            && !had_scrap_peak
            && p < self.exit_hints.stale_survive_max
        {
            pos.manage_note = format!(
                "STALE EXIT — no edge after {held}s · uPnL ${:.2}",
                unrealized
            );
            return Some("stale_exit");
        }

        // Hard risk cap = adaptive L only. Noise floor is for discretionary cut timing —
        // inflating risk_cap with metal_noise_floor let oil/FX sit past L as zombies
        // (uPnL clamped near −L while price SL never printed).
        // Metals often carry L=$2–3 from wide stops — clamp the *time-stop* risk
        // cap so never-green heartbeat/range-fade can't bleed to −$2 before DOA.
        let is_metal = matches!(sym, "XAUUSD" | "XAGUSD" | "UKOIL.sp");
        let risk_cap = if is_metal {
            // Align with adaptive metal L cap ($0.85): fire before side-fill exit
            // turns a $0.70 decision into a −$1.0 blotter print.
            intent.max_loss_usd.max(0.40).min(0.65)
        } else {
            intent.max_loss_usd.max(0.40)
        };
        if unrealized <= -risk_cap * 1.05 {
            pos.manage_note = format!(
                "RISK CAP — uPnL ${unrealized:.2} past L ${risk_cap:.2} · survive {:.0}%",
                p * 100.0
            );
            return Some("cut_loss");
        }

        // Shared trail arm threshold (also used below for SL trail).
        // Greenpack: arm even earlier (~$0.12) so +$0.80–1.20 peaks lock before flip.
        let trail_arm = if is_metal {
            (rt_cost + 0.06).max(0.12).min((g * 0.14).max(0.12))
        } else {
            (rt_cost + 0.20).max(0.30).min((g * 0.22).max(0.30))
        };

        // Dead-on-arrival: never peaked, still red past friction, edge dead —
        // don't sit to full L (post-fix: many −$0.40 cuts with peak=$0).
        // DOA wait is FIXED — must NOT bind to metal_cut_wait. Heal softens that
        // knob for discretionary noise cuts; binding DOA let XAU bleed −$1.4+
        // with peak=$0 while manage_note said DEFEND.
        // Deep never-green: ignore favor_mom / soften p — noisy "favorable" ticks
        // were blocking DOA while uPnL ran to −$2.
        // Greenpack: faster metal DOA (12s) — never-green scrap was the bleed.
        let doa_wait = if is_metal { 12_u64 } else { 28_u64 };
        let doa_deep = unrealized <= if is_metal { -0.48 } else { -0.28 };
        if held >= doa_wait
            && pos.peak_pnl_usd < 0.02
            && unrealized <= -(rt_cost.max(0.10))
            && (p < 0.36 || doa_deep)
            && (favor_mom <= 0.00002 || doa_deep)
        {
            pos.manage_note = format!(
                "DOA CUT — never green · uPnL ${unrealized:.2} · survive {:.0}% after {held}s",
                p * 100.0
            );
            return Some("cut_loss");
        }

        // Peak regret: had a bankable peak, now red and dying — cut before full L
        // (XAU peaked $0.54 then sat to −$1.2 waiting for risk_cap).
        // Same fixed-clock rule as DOA — don't wait metal_cut_wait.
        // Greenpack: regret_wait 10s — bank scrap peaks before they flip to −$0.65.
        let regret_wait = if is_metal { 10_u64 } else { 18_u64 };
        if held >= regret_wait
            && pos.peak_pnl_usd >= trail_arm
            && unrealized <= -(rt_cost.max(0.12))
            && p < 0.42
            && favor_mom <= 0.00001
        {
            pos.manage_note = format!(
                "PEAK REGRET — had ${:.2} now ${unrealized:.2} · survive {:.0}%",
                pos.peak_pnl_usd,
                p * 100.0
            );
            return Some("cut_loss");
        }

        // Cut loss only after real red + time + collapsed odds.
        // Do NOT panic on −$0.50 gold noise.
        if held >= cut_wait
            && unrealized <= -noise_floor
            && p < 0.26
            && favor_mom <= mom_adverse
        {
            pos.manage_note = format!(
                "CUT LOSS — survive {:.0}% tape adverse · uPnL ${:.2} (past ${:.2} noise floor)",
                p * 100.0,
                unrealized,
                noise_floor
            );
            return Some("cut_loss");
        }
        // Deep drawdown toward the $2 cap — still leave room before hard SL.
        if held >= cut_wait && unrealized <= -(g * 0.70).max(1.20) && p < 0.34 {
            pos.manage_note = format!(
                "CUT DRAWDOWN — ${:.2} of ${:.2} risk · survive {:.0}%",
                unrealized,
                g,
                p * 100.0
            );
            return Some("cut_drawdown");
        }

        // Trail after a scrap-sized peak. Cap vs large metal G — XAU peaked $0.54 on
        // G~$5 then bled to −$1.2 because g×0.28 never armed the trail.
        // Big metal runners (peak≥$2): lock 80% — live +$5.18 peak only banked
        // ~$3.25 at 65% lock and left ~$2 on the table before flip-reentry scrap.
        if pos.peak_pnl_usd >= trail_arm {
            // Greenpack: lock more of metal peaks (+$1.30 giving back was erasing edge).
            let lock_frac = if is_metal && pos.peak_pnl_usd >= 2.0 {
                0.82
            } else if is_metal {
                0.78
            } else {
                0.65
            };
            let lock_pnl = (pos.peak_pnl_usd * lock_frac).max(trail_arm * 0.60);
            let spec = self.specs.get(intent.symbol.as_str());
            let trail_px = pnl_to_price_with_spec(
                &intent,
                lock_pnl,
                spec,
                pos.original_take_profit,
            );
            let improved = match intent.side {
                Side::Buy => trail_px > intent.stop_loss,
                Side::Sell => trail_px < intent.stop_loss,
            };
            if improved {
                intent.stop_loss = trail_px;
                pos.intent.stop_loss = trail_px;
                pos.manage_note = format!(
                    "TRAIL LOCK — SL→ bank ~${:.2} (peak ${:.2})",
                    lock_pnl, pos.peak_pnl_usd
                );
            }
            // Hit trail on closeable side (same as SL barrier), not mid theater.
            let trail_px_mark = if self.costs.side_fills {
                mark_px
            } else {
                mid
            };
            let trailed = match intent.side {
                Side::Buy => trail_px_mark <= intent.stop_loss,
                Side::Sell => trail_px_mark >= intent.stop_loss,
            };
            if trailed && unrealized > 0.0 {
                pos.manage_note = "TRAIL LOCK hit — banking open profit".into();
                return Some("trail_lock");
            }
        }

        // Breakeven once clearly green past friction (not a 5¢ flicker).
        let be_need = (rt_cost + 0.08).max(g * 0.18).max(0.15);
        if held >= 12 && unrealized >= be_need {
            let be = intent.entry;
            let move_be = match intent.side {
                Side::Buy => be > intent.stop_loss,
                Side::Sell => be < intent.stop_loss,
            };
            if move_be {
                intent.stop_loss = be;
                pos.intent.stop_loss = be;
                pos.manage_note = "BREAKEVEN — SL→ entry".into();
            }
        }

        // Run profit: when survival clears expand_on_survive, stretch TP past initial G
        // so the old $2 ceiling cannot eat a winner.
        let expand_gate = self.adaptive.expand_on_survive.clamp(0.55, 0.95);
        if p > expand_gate && favor_mom > 0.00003 && unrealized > 0.0 {
            let pad = (intent.take_profit - intent.entry).abs() * 0.10;
            let new_tp = match intent.side {
                Side::Buy => intent.take_profit + pad,
                Side::Sell => intent.take_profit - pad,
            };
            let extend = match intent.side {
                Side::Buy => new_tp > intent.take_profit,
                Side::Sell => new_tp < intent.take_profit,
            };
            // Allow up to +100% of original TP distance (adaptive G can grow into a runner).
            let max_ext = match intent.side {
                Side::Buy => pos.original_take_profit
                    + (pos.original_take_profit - intent.entry).abs() * 1.00,
                Side::Sell => pos.original_take_profit
                    - (intent.entry - pos.original_take_profit).abs() * 1.00,
            };
            let capped = match intent.side {
                Side::Buy => new_tp.min(max_ext),
                Side::Sell => new_tp.max(max_ext),
            };
            if extend {
                let old_dist = (pos.intent.take_profit - pos.intent.entry).abs().max(1e-12);
                let new_dist = (capped - pos.intent.entry).abs().max(1e-12);
                let scale = (new_dist / old_dist).clamp(1.0, 2.0);
                pos.intent.take_profit = capped;
                pos.intent.target_profit_usd = (pos.intent.target_profit_usd * scale)
                    .min(self.adaptive.max_reward_usd.max(pos.intent.target_profit_usd));
                pos.manage_note = format!(
                    "RUN PROFIT — TP extend past adaptive G (survive {:.0}% · G=${:.2})",
                    p * 100.0,
                    pos.intent.target_profit_usd
                );
            }
        } else if p >= 0.52 {
            pos.manage_note = format!(
                "WATCH — survive {:.0}% · uPnL ${:.2} · peak ${:.2}",
                p * 100.0,
                unrealized,
                pos.peak_pnl_usd
            );
        } else {
            pos.manage_note = format!(
                "DEFEND — survive {:.0}% · ready to bank/cut · uPnL ${:.2}",
                p * 100.0,
                unrealized
            );
        }

        None
    }

    /// C3: close half the shadow lot at mark; leave a runner (by index).
    fn apply_scale_out_at(&mut self, idx: usize, mid: f64) -> Option<ShadowTrade> {
        let pos = self.book.opens.get(idx)?;
        if pos.scaled_out {
            return None;
        }
        let intent = pos.intent.clone();
        
        let half_qty = (intent.qty * 0.5).max(0.001);
        let remain = (intent.qty - half_qty).max(0.001);
        let marked = self.estimate_pnl(&intent, mid);
        let half_frac = half_qty / intent.qty.max(1e-9);
        let remain_frac = (remain / intent.qty.max(1e-9)).clamp(0.1, 0.9);
        let leg_pnl = marked * half_frac;

        let pos = self.book.opens.get_mut(idx)?;
        pos.intent.qty = remain;
        pos.intent.target_profit_usd = (intent.target_profit_usd * remain_frac).max(0.05);
        pos.intent.max_loss_usd = (intent.max_loss_usd * remain_frac).max(0.05);
        pos.scaled_out = true;
        pos.peak_pnl_usd = (pos.peak_pnl_usd * remain_frac).max(0.0);
        pos.unrealized_pnl_usd = marked * remain_frac;
        pos.manage_note = format!(
            "RUNNER — scaled out ½ @ ${leg_pnl:.2}; qty {remain:.4} left"
        );

        let mut trade = ShadowTrade {
            // Fresh id (final close still uses intent.id) — parent linked in exit_reason.
            id: ClientOrderId::new(),
            strategy_name: intent.strategy_name.clone(),
            symbol: intent.symbol.clone(),
            side: intent.side,
            qty: half_qty,
            entry: intent.entry,
            exit: mid,
            pnl_usd: leg_pnl,
            // Keep exact prefix "scale_out" so engine/brain can detect partials.
            exit_reason: "scale_out".into(),

            opened_at: intent.opened_at,
            closed_at: Utc::now(),
            original_stop_loss: pos.original_stop_loss,
            original_take_profit: pos.original_take_profit,
            target_profit_usd: intent.target_profit_usd * 0.5,
            max_loss_usd: intent.max_loss_usd * 0.5,
            max_hold_seconds: intent.max_hold_seconds,
            would_have_status: "n/a".into(),
            would_have_pnl: None,
            would_have_exit: None,
            regret_usd: None,
            gross_pnl_usd: leg_pnl,
            costs_usd: 0.0,
            net_pnl_usd: leg_pnl,
            path_mids: Vec::new(),
            path_rvol: 0.0,
            path_mom: 0.0,
            adverse_3: 0.0,
            open_rel_spread: 0.0,
            open_lag_ms: 0,
            decision_p_hat: 0.0,
            explore_kind: 0,
        };
        stamp_path_context(&mut trade, pos);
        self.apply_costs(&mut trade);
        self.book.realized_pnl_usd += trade.pnl_usd;
        self.book.closed.push(trade.clone());
        if self.book.closed.len() > 100 {
            let drain = self.book.closed.len() - 100;
            self.book.closed.drain(0..drain);
        }
        // Keep open runner — do NOT remove from book.opens.
        tracing::info!(
            ?trade.id,
            strategy = %trade.strategy_name,
            symbol = %trade.symbol,
            pnl = trade.pnl_usd,
            remain_qty = remain,
            "SHADOW scale-out (would-have; NO MT5 order)"
        );
        Some(trade)
    }
}

impl Default for ShadowExecution {
    fn default() -> Self {
        Self::new()
    }
}

impl ExecutionPort for ShadowExecution {
    fn submit(&mut self, intent: OrderIntent) -> TgResult<ClientOrderId> {
        // No concurrency limit check here — that's the engine's job via max_open_positions
        let name = format!("{:?}", intent.strategy_id.0);
        let shadow = self.open_shadow(intent, name);
        Ok(shadow.id)
    }

    fn cancel(&mut self, id: ClientOrderId) -> TgResult<()> {
        self.book.opens.retain(|p| p.intent.id != id);
        Ok(())
    }

    fn reconcile(&mut self) -> TgResult<Vec<OrderUpdate>> {
        Ok(Vec::new())
    }
}

fn empty_trade(
    id: ClientOrderId,
    strategy_name: &str,
    symbol: &tg_core::Symbol,
    side: Side,
    qty: f64,
    entry: f64,
    exit: f64,
    pnl: f64,
    reason: &str,
    opened_at: chrono::DateTime<Utc>,
    original_sl: f64,
    original_tp: f64,
    target_profit_usd: f64,
    max_loss_usd: f64,
    max_hold_seconds: u64,
) -> ShadowTrade {
    ShadowTrade {
        id,
        strategy_name: strategy_name.into(),
        symbol: symbol.clone(),
        side,
        qty,
        entry,
        exit,
        pnl_usd: pnl,
        exit_reason: reason.into(),
        opened_at,
        closed_at: Utc::now(),
        original_stop_loss: original_sl,
        original_take_profit: original_tp,
        target_profit_usd,
        max_loss_usd,
        max_hold_seconds,
        would_have_status: "n/a".into(),
        would_have_pnl: None,
        would_have_exit: None,
        regret_usd: None,
        gross_pnl_usd: pnl,
        costs_usd: 0.0,
        net_pnl_usd: pnl,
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

/// Stamp hard-fill decision + path features from the live open position onto the close.
fn stamp_path_context(trade: &mut ShadowTrade, pos: &ShadowPosition) {
    trade.open_rel_spread = pos.open_rel_spread;
    trade.open_lag_ms = pos.open_lag_ms;
    trade.decision_p_hat = pos.decision_p_hat;
    trade.explore_kind = pos.explore_kind;
    let mids = &pos.recent_mids;
    trade.path_mids = mids.iter().map(|m| *m as f32).collect();
    trade.path_rvol = realized_vol_frac(mids);
    trade.path_mom = if mids.len() >= 2 && mids[0].abs() > 1e-12 {
        (mids[mids.len() - 1] - mids[0]) / mids[0]
    } else {
        0.0
    };
    // Adverse selection: first up-to-3 steps against entry direction.
    let mut against = 0u32;
    let mut steps = 0u32;
    for w in mids.windows(2).take(3) {
        let d = w[1] - w[0];
        let bad = match trade.side {
            Side::Buy => d < 0.0,
            Side::Sell => d > 0.0,
        };
        steps += 1;
        if bad {
            against += 1;
        }
    }
    trade.adverse_3 = if steps == 0 {
        0.0
    } else {
        against as f64 / steps as f64
    };
}

fn short_momentum(mids: &[f64]) -> f64 {
    let n = mids.len();
    if n < 3 {
        return 0.0;
    }
    let look = 4.min(n - 1);
    let now = mids[n - 1];
    let prev = mids[n - 1 - look];
    if prev <= 0.0 {
        0.0
    } else {
        (now - prev) / prev
    }
}

/// Per-step fractional stdev of mid returns (C1 path-vol input).
fn realized_vol_frac(mids: &[f64]) -> f64 {
    if mids.len() < 3 {
        return 0.0;
    }
    let mut rets = Vec::with_capacity(mids.len() - 1);
    for w in mids.windows(2) {
        if w[0] > 0.0 {
            rets.push((w[1] - w[0]) / w[0]);
        }
    }
    if rets.len() < 2 {
        return 0.0;
    }
    let mean = rets.iter().sum::<f64>() / rets.len() as f64;
    let var = rets.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (rets.len() as f64 - 1.0);
    var.max(0.0).sqrt()
}

fn pnl_to_price_with_spec(
    intent: &ShadowIntent,
    pnl_usd: f64,
    spec: Option<&SymbolSpec>,
    original_tp: f64,
) -> f64 {
    if let Some(s) = spec {
        let per = s.usd_per_price_unit_per_lot() * intent.qty.max(1e-12);
        if per > 0.0 {
            let move_px = pnl_usd / per;
            return match intent.side {
                Side::Buy => intent.entry + move_px,
                Side::Sell => intent.entry - move_px,
            };
        }
    }
    // Fallback: map $ → price using ORIGINAL TP geometry (not the extended runner TP).
    let tp = if original_tp > 0.0 {
        original_tp
    } else {
        intent.take_profit
    };
    let frac = (pnl_usd / intent.target_profit_usd.max(1e-9)).clamp(0.0, 2.0);
    let tp_span = (tp - intent.entry).abs().max(1e-12);
    match intent.side {
        Side::Buy => intent.entry + frac * tp_span,
        Side::Sell => intent.entry - frac * tp_span,
    }
}

fn estimate_unrealized_with_spec(
    intent: &ShadowIntent,
    mid: f64,
    spec: Option<&SymbolSpec>,
) -> f64 {
    estimate_unrealized_with_spec_tp(intent, mid, spec, intent.take_profit)
}

/// Unrealized $ from price move. Prefer SymbolSpec tick economics so extending TP
/// cannot shrink reported uPnL. Fallback uses `anchor_tp` (original TP at open).
fn estimate_unrealized_with_spec_tp(
    intent: &ShadowIntent,
    mid: f64,
    spec: Option<&SymbolSpec>,
    anchor_tp: f64,
) -> f64 {
    if let Some(s) = spec {
        if s.usd_per_price_unit_per_lot() > 0.0 {
            let signed_move = match intent.side {
                Side::Buy => mid - intent.entry,
                Side::Sell => intent.entry - mid,
            };
            let usd = price_move_to_usd(s, signed_move, intent.qty);
            // Cap runaway *gains* only. Never clamp losses — a −L×1.15 floor hid
            // broker-spec $/pt divergence and blocked risk_cap / honest marks.
            let max_cap = (intent.target_profit_usd * 2.5)
                .max(intent.max_loss_usd * 1.5)
                .max(1.0);
            return usd.min(max_cap);
        }
    }
    let tp = if anchor_tp > 0.0 {
        anchor_tp
    } else {
        intent.take_profit
    };
    let progress = match intent.side {
        Side::Buy => (mid - intent.entry) / (tp - intent.entry).abs().max(1e-12),
        Side::Sell => (intent.entry - mid) / (intent.entry - tp).abs().max(1e-12),
    };
    let pnl = progress * intent.target_profit_usd;
    pnl.clamp(-intent.max_loss_usd, intent.target_profit_usd * 2.5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tg_core::{Side, StrategyId, Symbol};
    use uuid::Uuid;

    fn intent(side: Side, entry: f64, sl: f64, tp: f64) -> OrderIntent {
        OrderIntent {
            signal_id: Uuid::now_v7(),
            strategy_id: StrategyId::from_name("test"),
            symbol: Symbol::new("EURUSD"),
            side,
            qty: 0.01,
            entry,
            stop_loss: sl,
            take_profit: tp,
            min_hold_seconds: 0,
            max_hold_seconds: 300,
            confidence: 0.9,
            reward_risk: 1.0,
            target_profit_usd: 2.0,
            max_loss_usd: 2.0,
        }
    }

    #[test]
    fn shadow_buy_hits_take_profit() {
        let mut shadow = ShadowExecution::new();
        // Disable TP-miss so exact touch still fills in unit test.
        shadow.set_fill_model(ShadowFillModel {
            enabled: false,
            ..ShadowFillModel::default()
        });
        shadow.open_shadow(intent(Side::Buy, 1.1000, 1.0990, 1.1010), "test".into());
        let now = Utc::now();
        let closed = shadow.on_ticks(&[Tick {
            symbol: Symbol::new("EURUSD"),
            ts_exch: now,
            ts_local: now,
            bid: 1.1010,
            ask: 1.1012,
        }]);
        assert_eq!(closed.len(), 1, "tp close");
        let trade = &closed[0];
        assert_eq!(trade.exit_reason, "take_profit");
        // side_fills: exit at bid, marked PnL — not fantasy +$2 mid theater.
        assert!(
            (trade.exit - 1.1010).abs() < 1e-9,
            "TP exit should be bid under side_fills, got {}",
            trade.exit
        );
        assert!(trade.gross_pnl_usd > 0.0, "tp should be green, got {}", trade.gross_pnl_usd);
        assert!(trade.costs_usd >= 0.0);
        assert!((trade.net_pnl_usd - (trade.gross_pnl_usd - trade.costs_usd)).abs() < 1e-9);
        // Authoritative pnl is net when costs charged.
        assert!((trade.pnl_usd - trade.net_pnl_usd).abs() < 1e-9);
        assert!(!shadow.has_open());
    }

    #[test]
    fn fill_model_requires_tp_miss_ticks() {
        let mut shadow = ShadowExecution::new();
        shadow.set_fill_model(ShadowFillModel {
            enabled: true,
            tp_miss_ticks: 2.0, // EURUSD tick 0.00001 → need +0.00002 past TP
            widen_reject_mult: 0.0,
            open_reject_prob: 0.0,
        });
        shadow.open_shadow(intent(Side::Buy, 1.1000, 1.0990, 1.1010), "test".into());
        let now = Utc::now();
        // Flat mid near entry — no TP, no run-profit extend.
        let none = shadow.on_ticks(&[Tick {
            symbol: Symbol::new("EURUSD"),
            ts_exch: now,
            ts_local: now,
            bid: 1.10000,
            ask: 1.10010,
        }]);
        assert!(none.is_empty());
        assert!(shadow.has_open());
        // Exact TP mid — still short of miss ticks.
        let none2 = shadow.on_ticks(&[Tick {
            symbol: Symbol::new("EURUSD"),
            ts_exch: now,
            ts_local: now,
            bid: 1.10095,
            ask: 1.10105,
        }]);
        assert!(none2.is_empty(), "touch without miss must not TP-fill");
        // Clear TP by several ticks (beyond any soft extend from one poll).
        let closed = shadow.on_ticks(&[Tick {
            symbol: Symbol::new("EURUSD"),
            ts_exch: now,
            ts_local: now,
            bid: 1.10120,
            ask: 1.10130,
        }]);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].exit_reason, "take_profit");
    }

    #[test]
    fn accept_open_rejects_wide_spread() {
        let mut shadow = ShadowExecution::new();
        shadow.set_fill_model(ShadowFillModel {
            enabled: true,
            tp_miss_ticks: 0.0,
            widen_reject_mult: 2.0,
            open_reject_prob: 0.0,
        });
        shadow.mean_spread.insert("EURUSD".into(), 0.00010);
        let err = shadow.accept_open("EURUSD", 0.00030).unwrap_err();
        assert!(err.contains("spread"), "{err}");
        assert_eq!(shadow.fill_rejects, 1);
    }

    #[test]
    fn side_fills_enter_at_ask_bid_not_mid() {
        let now = Utc::now();
        let tick = Tick {
            symbol: Symbol::new("EURUSD"),
            ts_exch: now,
            ts_local: now,
            bid: 1.09990,
            ask: 1.10010,
        };
        // Intent planned at mid 1.1000 — buy must fill ask, sell must fill bid.
        let mut buy = ShadowExecution::new();
        assert!(buy.costs.side_fills);
        buy.open_shadow_at(intent(Side::Buy, 1.1000, 1.0990, 1.1010), "buy".into(), Some(&tick));
        assert!((buy.book().opens[0].intent.entry - 1.10010).abs() < 1e-9);
        let mut sell = ShadowExecution::new();
        sell.open_shadow_at(intent(Side::Sell, 1.1000, 1.1010, 1.0990), "sell".into(), Some(&tick));
        assert!((sell.book().opens[0].intent.entry - 1.09990).abs() < 1e-9);
    }

    #[test]
    fn shadow_buy_stop_loss_ignores_min_hold() {
        let mut shadow = ShadowExecution::new();
        let mut i = intent(Side::Buy, 1.1000, 1.0990, 1.1010);
        i.min_hold_seconds = 60;
        shadow.open_shadow(i, "test".into());
        let now = Utc::now();
        let closed = shadow.on_ticks(&[Tick {
            symbol: Symbol::new("EURUSD"),
            ts_exch: now,
            ts_local: now,
            bid: 1.0985,
            ask: 1.0987,
        }]);
        assert_eq!(closed.len(), 1, "sl close");
        let trade = &closed[0];
        assert_eq!(trade.exit_reason, "stop_loss");
        // Hard SL fills at the stop price (gap clamp) — not a gapped bid past L.
        assert!(
            (trade.exit - 1.0990).abs() < 1e-9,
            "SL exit should be stop price, got {}",
            trade.exit
        );
        assert!(trade.gross_pnl_usd < 0.0, "sl should be red, got {}", trade.gross_pnl_usd);
        assert!(trade.net_pnl_usd <= trade.gross_pnl_usd + 1e-9);
        assert!((trade.pnl_usd - trade.net_pnl_usd).abs() < 1e-9);
        assert_eq!(trade.would_have_status, "n/a");
    }

    #[test]
    fn side_fills_sl_uses_bid_not_mid() {
        // Mid still above SL, bid through SL — must close (the live XAG bleed case).
        let mut shadow = ShadowExecution::new();
        shadow.set_fill_model(ShadowFillModel {
            enabled: false,
            ..ShadowFillModel::default()
        });
        let mut i = intent(Side::Buy, 1.1000, 1.0990, 1.1010);
        i.min_hold_seconds = 60;
        shadow.open_shadow_at(
            i,
            "test".into(),
            Some(&Tick {
                symbol: Symbol::new("EURUSD"),
                ts_exch: Utc::now(),
                ts_local: Utc::now(),
                bid: 1.09995,
                ask: 1.10005,
            }),
        );
        let now = Utc::now();
        let closed = shadow.on_ticks(&[Tick {
            symbol: Symbol::new("EURUSD"),
            ts_exch: now,
            ts_local: now,
            bid: 1.09895, // <= SL 1.0990
            ask: 1.09915, // mid 1.09905 > SL
        }]);
        assert_eq!(closed.len(), 1, "bid-through-SL must stop out");
        assert_eq!(closed[0].exit_reason, "stop_loss");
    }

    #[test]
    fn would_have_tracks_after_early_cut() {
        let mut shadow = ShadowExecution::new();
        shadow.open_shadow(intent(Side::Buy, 1.1000, 1.0990, 1.1010), "test".into());
        let now = Utc::now();
        let cuts = shadow
            .force_close(
                &[Tick {
                    symbol: Symbol::new("EURUSD"),
                    ts_exch: now,
                    ts_local: now,
                    bid: 1.0994,
                    ask: 1.0996,
                }],
                "cut_loss",
            );
        assert_eq!(cuts.len(), 1);
        let cut = &cuts[0];
        assert_eq!(cut.would_have_status, "tracking");
        let resolved = shadow.resolve_would_haves(&[Tick {
            symbol: Symbol::new("EURUSD"),
            ts_exch: now,
            ts_local: now,
            bid: 1.1010,
            ask: 1.1012,
        }]);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].would_have_status, "would_tp");
        assert!((resolved[0].would_have_pnl.unwrap() - 2.0).abs() < 1e-9);
        assert!(resolved[0].regret_usd.unwrap() > 0.5);
    }

    #[test]
    fn tp_extension_preserves_and_scales_unrealized_pnl() {
        let mut shadow = ShadowExecution::new();
        shadow.set_fill_model(ShadowFillModel {
            enabled: false,
            ..ShadowFillModel::default()
        });
        // XAUUSD: 0.01 lot -> $1.00 move = $1.00 USD
        let i = OrderIntent {
            signal_id: Uuid::now_v7(),
            strategy_id: StrategyId::from_name("test"),
            symbol: Symbol::new("XAUUSD"),
            side: Side::Buy,
            qty: 0.01,
            entry: 2650.0,
            stop_loss: 2648.0,
            take_profit: 2652.0,
            min_hold_seconds: 0,
            max_hold_seconds: 300,
            confidence: 0.9,
            reward_risk: 1.0,
            target_profit_usd: 2.0,
            max_loss_usd: 2.0,
        };
        shadow.open_shadow(i, "test".into());
        let now = Utc::now();
        // Push rising ticks so momentum aligns and TP extends
        for k in 1..=6 {
            let mid = 2650.0 + (k as f64) * 0.28;
            let _ = shadow.on_ticks(&[Tick {
                symbol: Symbol::new("XAUUSD"),
                ts_exch: now + chrono::Duration::seconds(k),
                ts_local: now + chrono::Duration::seconds(k),
                bid: mid - 0.1,
                ask: mid + 0.1,
            }]);
        }
        assert_eq!(shadow.book().opens.len(), 1, "position still open");
        let open = &shadow.book().opens[0];
        assert!(
            open.unrealized_pnl_usd >= 1.5,
            "TP extension must not collapse unrealized PnL, got {}",
            open.unrealized_pnl_usd
        );
    }
}
