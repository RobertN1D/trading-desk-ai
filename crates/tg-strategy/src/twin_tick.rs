use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, scalp_pad, sell_levels, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// Two (or more) consecutive ticks in the same direction — follow the print.
pub struct TwinTick {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
}

impl TwinTick {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("twin-tick"),
            params: ScalpParams::from_config(symbols, cfg),
            book: MidBook::new(),
        }
    }
}

impl Strategy for TwinTick {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "twin-tick"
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
        if streak.abs() < 2 {
            return None;
        }
        if opp.relative_spread > 0.0007 {
            return None;
        }
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00028);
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
                strategy_name: "twin-tick",
                side,
                confidence: opp.confidence,
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 85.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
