use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, mom_floor_for, scalp_pad, sell_levels, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// Follow sustained session micro-drift across a longer lookback.
pub struct SessionDrift {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
}

impl SessionDrift {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("session-drift"),
            params: ScalpParams::from_config(symbols, cfg),
            book: MidBook::new(),
        }
    }
}

impl Strategy for SessionDrift {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "session-drift"
    }
    fn symbols(&self) -> &[Symbol] {
        &self.params.symbols
    }

    fn on_tick(&mut self, tick: &Tick, _ctx: &StratCtx) -> Option<Signal> {
        self.book.on_tick(tick);
        None
    }

    fn on_opportunity(&mut self, opp: &Opportunity, ctx: &StratCtx) -> Option<Signal> {
        let series = self.book.get(&opp.symbol)?;
        if series.len() < 24 {
            return None;
        }
        // A1: 30s drift / 5s short on time windows (was 20/4 ticks) with σ-adaptive floor
        // (base 1.2e-4 → 6e-5 × symbol class).
        let drift = series.momentum_window(30);
        let short = series.momentum_window(5);
        let floor = series.adaptive_mom_floor(mom_floor_for(opp.symbol.as_str(), 6e-5), 30);
        // Require drift and short momentum to agree.
        if drift.abs() < floor || short == 0.0 || drift.signum() != short.signum() {
            return None;
        }
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.0004);
        let (side, entry, sl, tp) = if drift > 0.0 {
            let (e, s, t) = buy_levels(opp.ask, pad);
            (Side::Buy, e, s, t)
        } else {
            let (e, s, t) = sell_levels(opp.bid, pad);
            (Side::Sell, e, s, t)
        };
        emit(
            &self.params,
            opp,
            SignalDraft {
                strategy_id: self.id,
                strategy_name: "session-drift",
                side,
                confidence: (opp.confidence + 0.01).min(0.99),
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 140.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
