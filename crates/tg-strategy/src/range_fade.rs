use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, mom_floor_for, scalp_pad, sell_levels, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// Fade the edge of a short micro-range when price tags the high/low.
pub struct RangeFade {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
}

impl RangeFade {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("range-fade"),
            params: ScalpParams::from_config(symbols, cfg),
            book: MidBook::new(),
        }
    }
}

impl Strategy for RangeFade {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "range-fade"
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
        if series.len() < 16 {
            return None;
        }
        let range = series.range_frac(20);
        if !(0.00015..=0.0012).contains(&range) {
            return None;
        }
        // A1: 5s window mom (was 3 ticks) + σ-adaptive floor (base 4e-5 → 2.5e-5 × symbol class).
        let mom = series.momentum_window(5);
        let floor = series.adaptive_mom_floor(mom_floor_for(opp.symbol.as_str(), 2.5e-5), 5);
        // Near top of range → sell; near bottom → buy (agree with window mom, not poll delta).
        let near_high = mom > floor;
        let near_low = mom < -floor;
        if !near_high && !near_low {
            return None;
        }
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00038);
        let (side, entry, sl, tp) = if near_high {
            let (e, s, t) = sell_levels(opp.bid, pad);
            (Side::Sell, e, s, t)
        } else {
            let (e, s, t) = buy_levels(opp.ask, pad);
            (Side::Buy, e, s, t)
        };
        emit(
            &self.params,
            opp,
            SignalDraft {
                strategy_id: self.id,
                strategy_name: "range-fade",
                side,
                confidence: opp.confidence * 0.97,
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 160.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
