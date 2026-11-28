use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, mom_floor_for, scalp_pad, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// Enter with the tape when relative spread compresses vs its recent average.
pub struct SpreadCompress {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
}

impl SpreadCompress {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("spread-compress"),
            params: ScalpParams::from_config(symbols, cfg),
            book: MidBook::new(),
        }
    }
}

impl Strategy for SpreadCompress {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "spread-compress"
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
        if series.len() < 8 {
            return None;
        }
        let avg = series.avg_spread(12).max(1e-12);
        let compressed = opp.relative_spread > 0.0 && (opp.ask - opp.bid) < avg * 0.72;
        // A1: MidBook 5s window mom + σ-adaptive floor (base 1.5e-5 → 1e-5 × symbol class).
        let mom = series.momentum_window(5);
        let floor = series.adaptive_mom_floor(mom_floor_for(opp.symbol.as_str(), 1.0e-5), 5);
        if !compressed || mom.abs() < floor {
            return None;
        }
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00032);
        let (entry, sl, tp) = buy_levels(opp.ask, pad);
        let side = if mom >= 0.0 {
            Side::Buy
        } else {
            Side::Sell
        };
        let (entry, sl, tp) = if side == Side::Buy {
            (entry, sl, tp)
        } else {
            crate::common::sell_levels(opp.bid, pad)
        };
        emit(
            &self.params,
            opp,
            SignalDraft {
                strategy_id: self.id,
                strategy_name: "spread-compress",
                side,
                confidence: (opp.confidence + 0.03).min(0.99),
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 100.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
