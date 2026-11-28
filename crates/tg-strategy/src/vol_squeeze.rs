use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, mom_floor_for, scalp_pad, sell_levels, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// Quiet tape then a directional poke — classic micro squeeze break.
pub struct VolSqueeze {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
}

impl VolSqueeze {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("vol-squeeze"),
            params: ScalpParams::from_config(symbols, cfg),
            book: MidBook::new(),
        }
    }
}

impl Strategy for VolSqueeze {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "vol-squeeze"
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
        if series.len() < 20 {
            return None;
        }
        let quiet = series.range_frac(14) < 0.00025;
        // A1: MidBook 5s window mom + σ-adaptive floor (base 6e-5 → 3e-5 × symbol class).
        let mom = series.momentum_window(5);
        let floor = series.adaptive_mom_floor(mom_floor_for(opp.symbol.as_str(), 3e-5), 5);
        let poke = mom.abs() >= floor;
        if !(quiet && poke) {
            return None;
        }
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00034);
        let (side, entry, sl, tp) = if mom >= 0.0 {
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
                strategy_name: "vol-squeeze",
                side,
                confidence: (opp.confidence + 0.025).min(0.99),
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 110.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
