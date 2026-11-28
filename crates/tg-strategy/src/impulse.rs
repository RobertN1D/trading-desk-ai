use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{
    adaptive_floor_for_opp, buy_levels, emit, opp_window_mom, scalp_pad, ScalpParams, SignalDraft,
    SCANNER_MOM_WINDOW_SECS,
};

/// Relative mom floor over the scanner window (was 2e-5 on a ~500ms poll delta).
const IMPULSE_MOM_FLOOR: f64 = 1.2e-5;

/// Impulse / momentum scalp — buys short upthrusts with tight relative spread.
pub struct ImpulseM1 {
    id: StrategyId,
    params: ScalpParams,
}

impl ImpulseM1 {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("impulse-m1"),
            params: ScalpParams::from_config(symbols, cfg),
        }
    }
}

impl Strategy for ImpulseM1 {
    fn id(&self) -> StrategyId {
        self.id
    }

    fn name(&self) -> &str {
        "impulse-m1"
    }

    fn symbols(&self) -> &[Symbol] {
        &self.params.symbols
    }

    fn on_opportunity(&mut self, opp: &Opportunity, ctx: &StratCtx) -> Option<Signal> {
        // A1: scanner time-window mom + σ-adaptive floor (anti-overfit clamp, not a lower constant).
        let mom = opp_window_mom(opp);
        let floor = adaptive_floor_for_opp(opp, IMPULSE_MOM_FLOOR, SCANNER_MOM_WINDOW_SECS);
        if mom <= floor || opp.relative_spread > 0.0008 {
            return None;
        }
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00035);
        let (entry, sl, tp) = buy_levels(opp.ask, pad);
        emit(
            &self.params,
            opp,
            SignalDraft {
                strategy_id: self.id,
                strategy_name: "impulse-m1",
                side: Side::Buy,
                confidence: (opp.confidence + mom.abs() * 300.0).min(0.99),
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 75.0,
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
