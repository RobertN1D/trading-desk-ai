//! Causal-Echo strategy — trades cross-asset lead-lag pressure when a leading
//! instrument (e.g. `.DXA-`, `XAUUSD`, `UKOIL.sp`) has just repriced and the
//! target follower exhibits an unpriced causal gap.

use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, mom_floor_for, scalp_pad, sell_levels, ScalpParams, SignalDraft};
use crate::mid_book::MidBook;

/// Cross-asset lead-lag echo scalp across `.DXA-`, `EURUSD`, `GBPUSD`, `USDJPY`, `XAUUSD`, `XAGUSD`, `UKOIL.sp`.
pub struct CausalEchoStrategy {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
}

impl CausalEchoStrategy {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("causal-echo"),
            params: ScalpParams::from_config(symbols, cfg),
            book: MidBook::new(),
        }
    }

    fn leader_for(sym: &str) -> Option<(&'static str, f64)> {
        // Known structural transmission channels (leader, sign: -1 inverse, +1 direct)
        match sym {
            "EURUSD" => Some((".DXA-", -1.0)),
            "GBPUSD" => Some((".DXA-", -1.0)),
            "USDJPY" => Some((".DXA-", 1.0)),
            "XAGUSD" => Some(("XAUUSD", 1.0)),
            "XAUUSD" => Some((".DXA-", -1.0)),
            _ => None,
        }
    }
}

impl Strategy for CausalEchoStrategy {
    fn id(&self) -> StrategyId {
        self.id
    }

    fn name(&self) -> &str {
        "causal-echo"
    }

    fn symbols(&self) -> &[Symbol] {
        &self.params.symbols
    }

    fn on_tick(&mut self, tick: &Tick, _ctx: &StratCtx) -> Option<Signal> {
        self.book.on_tick(tick);
        None
    }

    fn on_opportunity(&mut self, opp: &Opportunity, ctx: &StratCtx) -> Option<Signal> {
        let sym = opp.symbol.as_str();
        let (leader_name, channel_sign) = Self::leader_for(sym)?;
        let leader_series = self.book.get(&Symbol::new(leader_name))?;
        let target_series = self.book.get(&opp.symbol)?;
        if leader_series.len() < 12 || target_series.len() < 12 {
            return None;
        }

        // Leader just moved over a 10s window while follower hasn't caught up over 5s.
        let leader_mom = leader_series.momentum_window(10);
        let leader_floor =
            leader_series.adaptive_mom_floor(mom_floor_for(leader_name, 2.2e-5), 10);
        if leader_mom.abs() < leader_floor * 1.15 {
            return None;
        }

        let expected_dir = leader_mom * channel_sign;
        let follower_mom = target_series.momentum_window(5);
        // Catch the echo only if follower hasn't already overshot past the leader's move.
        if follower_mom * expected_dir.signum() > leader_mom.abs() * 1.35 {
            return None;
        }

        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00036);
        let (side, entry, sl, tp) = if expected_dir > 0.0 {
            let (e, s, t) = buy_levels(opp.ask, pad);
            (Side::Buy, e, s, t)
        } else {
            let (e, s, t) = sell_levels(opp.bid, pad);
            (Side::Sell, e, s, t)
        };

        let ratio = (leader_mom.abs() / leader_floor.max(1e-9)).clamp(1.0, 3.0);
        let conf = (opp.confidence + 0.025 + (ratio - 1.0) * 0.025).clamp(0.65, 0.99);

        emit(
            &self.params,
            opp,
            SignalDraft {
                strategy_id: self.id,
                strategy_name: "causal-echo",
                side,
                confidence: conf,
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use tg_core::{Portfolio, StratCtx};

    fn mk_tick(sym: &str, mid: f64, i: i64) -> Tick {
        let ts = Utc::now() + chrono::Duration::milliseconds(i * 500);
        Tick {
            symbol: Symbol::new(sym),
            ts_exch: ts,
            ts_local: ts,
            bid: mid - 0.00005,
            ask: mid + 0.00005,
        }
    }

    #[test]
    fn emits_buy_on_eurusd_when_dxy_drops() {
        let cfg = DeskConfig::default();
        let mut strat = CausalEchoStrategy::new(
            vec![Symbol::new(".DXA-"), Symbol::new("EURUSD")],
            &cfg,
        );
        let ctx = StratCtx {
            portfolio: Portfolio {
                equity: 10_000.0,
                balance: 10_000.0,
                open_positions: vec![],
                realized_pnl_today: 0.0,
            },
            now: Some(Utc::now()),
        };

        let mut dxy = 105.40;
        let eur = 1.0850;
        for i in 0..24 {
            if i >= 14 {
                dxy -= 0.006; // sharp DXY drop
            }
            strat.on_tick(&mk_tick(".DXA-", dxy, i), &ctx);
            strat.on_tick(&mk_tick("EURUSD", eur, i), &ctx);
        }

        let opp = Opportunity {
            id: uuid::Uuid::now_v7(),
            symbol: Symbol::new("EURUSD"),
            score: 0.7,
            confidence: 0.85,
            bid: eur - 0.00005,
            ask: eur + 0.00005,
            mid: eur,
            relative_spread: 0.00009,
            momentum: 0.0,
            momentum_secs: 0.0,
            sigma_per_sec: Some(1.2e-5),
            reasons: vec![],
            expires_at: Utc::now(),
        };
        let sig = strat.on_opportunity(&opp, &ctx).expect("should emit causal echo");
        assert_eq!(sig.strategy_name, "causal-echo");
        assert_eq!(sig.side, Side::Buy);
    }
}
