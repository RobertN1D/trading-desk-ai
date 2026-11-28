use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, mom_floor_for, scalp_pad, sell_levels, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// Metals specialist — XAU / XAG pulse when momentum clears a higher bar.
pub struct MetalPulse {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
}

impl MetalPulse {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        let metals: Vec<Symbol> = symbols
            .into_iter()
            .filter(|s| matches!(s.as_str(), "XAUUSD" | "XAGUSD"))
            .collect();
        Self {
            id: StrategyId::from_name("metal-pulse"),
            params: ScalpParams::from_config(metals, cfg),
            book: MidBook::new(),
        }
    }
}

impl Strategy for MetalPulse {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "metal-pulse"
    }
    fn symbols(&self) -> &[Symbol] {
        &self.params.symbols
    }

    fn on_tick(&mut self, tick: &Tick, _ctx: &StratCtx) -> Option<Signal> {
        if matches!(tick.symbol.as_str(), "XAUUSD" | "XAGUSD") {
            self.book.on_tick(tick);
        }
        None
    }

    fn on_opportunity(&mut self, opp: &Opportunity, ctx: &StratCtx) -> Option<Signal> {
        if !matches!(opp.symbol.as_str(), "XAUUSD" | "XAGUSD") {
            return None;
        }
        let series = self.book.get(&opp.symbol)?;
        // A1: 10s time-window mom (was 6 ticks ≈ 3s) with σ-adaptive floor.
        // Base 8e-5 → 3.2e-5 × metal scale (XAU 1.5 → 4.8e-5, XAG 1.7 → 5.4e-5).
        let mom = series.momentum_window(10);
        let floor = series.adaptive_mom_floor(mom_floor_for(opp.symbol.as_str(), 3.2e-5), 10);
        if mom.abs() < floor {
            return None;
        }
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00045);
        let (side, entry, sl, tp) = if mom > 0.0 {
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
                strategy_name: "metal-pulse",
                side,
                confidence: (opp.confidence + 0.03).min(0.99),
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 95.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
