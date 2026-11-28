use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, mom_floor_for, scalp_pad, sell_levels, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// Spread widens then snaps back — fade the liquidity poke.
pub struct LiquidityPoke {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
    last_spread: f64,
}

impl LiquidityPoke {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("liquidity-poke"),
            params: ScalpParams::from_config(symbols, cfg),
            book: MidBook::new(),
            last_spread: 0.0,
        }
    }
}

impl Strategy for LiquidityPoke {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "liquidity-poke"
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
        let avg = series.avg_spread(10).max(1e-12);
        let wide_then_tight =
            self.last_spread > avg * 1.35 && (opp.ask - opp.bid) < avg * 1.05;
        self.last_spread = opp.ask - opp.bid;
        if !wide_then_tight {
            return None;
        }
        // A1: MidBook 5s window mom + σ-adaptive floor (base 2e-5 → 1.2e-5 × symbol class).
        let mom = series.momentum_window(5);
        let floor = series.adaptive_mom_floor(mom_floor_for(opp.symbol.as_str(), 1.2e-5), 5);
        if mom.abs() < floor {
            return None;
        }
        // Fade the poke direction.
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00036);
        let (side, entry, sl, tp) = if mom > 0.0 {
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
                strategy_name: "liquidity-poke",
                side,
                confidence: opp.confidence * 0.96,
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 120.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
