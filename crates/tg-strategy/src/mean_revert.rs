use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{
    adaptive_floor_for_opp, buy_levels, emit, opp_window_mom, scalp_pad, sell_levels, ScalpParams,
    SignalDraft, SCANNER_MOM_WINDOW_SECS,
};

/// Relative stretch needed to fade over the scanner window (was 5e-5 on a poll delta).
const MEAN_REVERT_MOM_FLOOR: f64 = 2.5e-5;

/// Mean-reversion scalp — fades short extensions when confidence clears.
pub struct MeanRevertScalp {
    id: StrategyId,
    params: ScalpParams,
}

impl MeanRevertScalp {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("mean-revert-scalp"),
            params: ScalpParams::from_config(symbols, cfg),
        }
    }
}

impl Strategy for MeanRevertScalp {
    fn id(&self) -> StrategyId {
        self.id
    }

    fn name(&self) -> &str {
        "mean-revert-scalp"
    }

    fn symbols(&self) -> &[Symbol] {
        &self.params.symbols
    }

    fn on_opportunity(&mut self, opp: &Opportunity, ctx: &StratCtx) -> Option<Signal> {
        // A1: scanner time-window mom + σ-adaptive floor (quiet relax / noisy tighten).
        let mom = opp_window_mom(opp);
        let floor = adaptive_floor_for_opp(opp, MEAN_REVERT_MOM_FLOOR, SCANNER_MOM_WINDOW_SECS);
        if mom.abs() < floor {
            return None;
        }
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.0004);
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
                strategy_name: "mean-revert-scalp",
                side,
                confidence: opp.confidence * 0.98,
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 150.0,
            },
        ctx.portfolio.equity,
        )
    }

    fn on_tick(&mut self, _tick: &Tick, _ctx: &StratCtx) -> Option<Signal> {
        None
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
