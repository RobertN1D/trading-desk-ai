use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, mom_floor_for, scalp_pad, sell_levels, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// Strong continuation after a multi-tick directional burst.
pub struct MomentumBurst {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
}

impl MomentumBurst {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("momentum-burst"),
            params: ScalpParams::from_config(symbols, cfg),
            book: MidBook::new(),
        }
    }
}

impl Strategy for MomentumBurst {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "momentum-burst"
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
        let streak = series.same_dir_streak();
        if streak.abs() < 3 {
            return None;
        }
        // A1: 10s time-window mom (was 5 ticks ≈ 2.5s) with σ-adaptive floor
        // (base 1e-4 → 4e-5 × symbol class), and it must agree with the streak direction.
        let mom = series.momentum_window(10);
        let floor = series.adaptive_mom_floor(mom_floor_for(opp.symbol.as_str(), 4e-5), 10);
        if mom.abs() < floor || (mom > 0.0) != (streak > 0) {
            return None;
        }
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00042);
        let (side, entry, sl, tp) = if streak > 0 {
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
                strategy_name: "momentum-burst",
                side,
                confidence: (opp.confidence + 0.04).min(0.99),
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 70.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
