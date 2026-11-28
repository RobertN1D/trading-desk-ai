use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, mom_floor_for, scalp_pad, sell_levels, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// FX pair sync — EURUSD / GBPUSD must agree on short momentum before firing.
pub struct FxPairSync {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
}

impl FxPairSync {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        let fx: Vec<Symbol> = symbols
            .into_iter()
            .filter(|s| matches!(s.as_str(), "EURUSD" | "GBPUSD" | "USDJPY"))
            .collect();
        Self {
            id: StrategyId::from_name("fx-pair-sync"),
            params: ScalpParams::from_config(fx, cfg),
            book: MidBook::new(),
        }
    }
}

impl Strategy for FxPairSync {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "fx-pair-sync"
    }
    fn symbols(&self) -> &[Symbol] {
        &self.params.symbols
    }

    fn on_tick(&mut self, tick: &Tick, _ctx: &StratCtx) -> Option<Signal> {
        if matches!(tick.symbol.as_str(), "EURUSD" | "GBPUSD" | "USDJPY") {
            self.book.on_tick(tick);
        }
        None
    }

    fn on_opportunity(&mut self, opp: &Opportunity, ctx: &StratCtx) -> Option<Signal> {
        if !matches!(opp.symbol.as_str(), "EURUSD" | "GBPUSD") {
            return None;
        }
        let eur = self.book.get(&Symbol::new("EURUSD"))?;
        let gbp = self.book.get(&Symbol::new("GBPUSD"))?;
        if eur.len() < 8 || gbp.len() < 8 {
            return None;
        }
        // A1: 10s window mom on both legs (was 5 ticks) with σ-adaptive floors
        // (base 4e-5 → 2.5e-5).
        let e = eur.momentum_window(10);
        let g = gbp.momentum_window(10);
        let e_floor = eur.adaptive_mom_floor(mom_floor_for("EURUSD", 2.5e-5), 10);
        let g_floor = gbp.adaptive_mom_floor(mom_floor_for("GBPUSD", 2.5e-5), 10);
        if e.abs() < e_floor || g.abs() < g_floor || e.signum() != g.signum() {
            return None;
        }
        // Trade the opportunity symbol in the synced direction.
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.0003);
        let (side, entry, sl, tp) = if e > 0.0 {
            let (en, s, t) = buy_levels(opp.ask, pad);
            (Side::Buy, en, s, t)
        } else {
            let (en, s, t) = sell_levels(opp.bid, pad);
            (Side::Sell, en, s, t)
        };
        emit(
            &self.params,
            opp,
            SignalDraft {
                strategy_id: self.id,
                strategy_name: "fx-pair-sync",
                side,
                confidence: (opp.confidence + 0.035).min(0.99),
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 105.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
