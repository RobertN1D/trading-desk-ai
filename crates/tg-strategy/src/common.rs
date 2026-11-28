//! Shared scalp economics + signal construction for the strategy roster.

use chrono::Utc;
use tg_core::{
    compute_edge_budget, AdaptiveEdgeConfig, CostsConfig, DeskConfig, EdgeBudgetInput, Opportunity,
    Side, Signal, StrategyId, Symbol,
};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ScalpParams {
    pub target_profit_usd: f64,
    pub max_loss_usd: f64,
    pub min_confidence: f64,
    pub min_reward_risk: f64,
    pub symbols: Vec<Symbol>,
    pub adaptive: AdaptiveEdgeConfig,
    pub costs: CostsConfig,
    pub qty: f64,
}

impl ScalpParams {
    pub fn from_config(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            target_profit_usd: cfg.scalp.target_profit_usd,
            max_loss_usd: cfg.scalp.max_loss_usd.min(cfg.scalp.target_profit_usd),
            min_confidence: cfg.scalp.min_confidence,
            min_reward_risk: cfg.scalp.min_reward_risk,
            symbols,
            adaptive: cfg.adaptive_edge.clone(),
            costs: cfg.costs.clone(),
            qty: cfg.scalp.max_lot_size.min(0.01).max(0.001),
        }
    }

    #[allow(dead_code)]
    pub fn reward_risk(&self) -> f64 {
        if self.max_loss_usd > 0.0 {
            self.target_profit_usd / self.max_loss_usd
        } else {
            0.0
        }
    }

    #[allow(dead_code)]
    pub fn clears_gates(&self, confidence: f64) -> bool {
        confidence >= self.min_confidence && self.reward_risk() >= self.min_reward_risk.min(1.0)
    }
}

/// Price pad for SL/TP — scales with mid and relative spread (legacy geometry hint).
pub fn scalp_pad(mid: f64, rel_spread: f64, mult: f64) -> f64 {
    let base = (mid * mult)
        .max(mid * rel_spread * 2.0)
        .max(mid * 1e-5);
    let floor = if mid > 500.0 {
        2.5
    } else if mid > 15.0 && mid < 80.0 {
        0.10
    } else if mid > 80.0 && mid < 200.0 {
        0.08
    } else {
        mid * 1.2e-4
    };
    base.max(floor)
}

/// Relative-momentum floor multiplier by instrument class.
pub fn mom_symbol_scale(symbol: &str) -> f64 {
    let s = symbol.to_ascii_uppercase();
    if s.starts_with("XAU") {
        1.5
    } else if s.starts_with("XAG") {
        1.7
    } else if s.contains("OIL") || s.starts_with("XTI") || s.starts_with("XBR") {
        1.8
    } else if s.contains("DXA") {
        0.8
    } else {
        1.0
    }
}

/// `base` relative floor scaled for this symbol's class.
pub fn mom_floor_for(symbol: &str, base: f64) -> f64 {
    base * mom_symbol_scale(symbol)
}

/// Scanner time-window length used for `Opportunity.momentum_secs` (must match tg-scanner).
pub const SCANNER_MOM_WINDOW_SECS: u32 = 8;

/// Z-score for σ-adaptive floors — same discipline as MidBook (anti-overfit: never invent edge).
const MOM_Z: f64 = 1.5;

/// Scanner time-window momentum (A1) when available, else the poll-to-poll fallback.
pub fn opp_window_mom(opp: &Opportunity) -> f64 {
    if opp.momentum_secs != 0.0 {
        opp.momentum_secs
    } else {
        opp.momentum
    }
}

/// σ-adaptive mom floor for scanner-fed strategies (no MidBook required).
/// Quiet tape → relax toward 0.6× symbol-scaled base; noisy tape → tighten to 1.8×.
/// Never invents a σ — falls back to the fixed base when the ring is too thin.
pub fn adaptive_floor_for_opp(opp: &Opportunity, base: f64, secs: u32) -> f64 {
    let scaled = mom_floor_for(opp.symbol.as_str(), base);
    match opp.sigma_per_sec {
        Some(s) if s.is_finite() && s > 0.0 => {
            (MOM_Z * s * (secs.max(1) as f64).sqrt()).clamp(scaled * 0.6, scaled * 1.8)
        }
        _ => scaled,
    }
}

#[cfg(test)]
mod adaptive_floor_tests {
    use super::*;
    use chrono::Utc;
    use tg_core::Symbol;
    use uuid::Uuid;

    fn opp_with_sigma(sigma: Option<f64>) -> Opportunity {
        Opportunity {
            id: Uuid::now_v7(),
            symbol: Symbol::new("EURUSD"),
            score: 0.5,
            confidence: 0.7,
            bid: 1.1,
            ask: 1.1001,
            mid: 1.10005,
            relative_spread: 0.00009,
            momentum: 0.0,
            momentum_secs: 0.0,
            sigma_per_sec: sigma,
            reasons: vec![],
            expires_at: Utc::now(),
        }
    }

    #[test]
    fn adaptive_floor_clamps_quiet_and_noisy() {
        let base = 1.2e-5;
        let quiet = adaptive_floor_for_opp(&opp_with_sigma(Some(1e-8)), base, 8);
        let noisy = adaptive_floor_for_opp(&opp_with_sigma(Some(1e-3)), base, 8);
        let unknown = adaptive_floor_for_opp(&opp_with_sigma(None), base, 8);
        assert!((quiet - base * 0.6).abs() < 1e-15);
        assert!((noisy - base * 1.8).abs() < 1e-15);
        assert!((unknown - base).abs() < 1e-15);
    }
}

pub struct SignalDraft {
    pub strategy_id: StrategyId,
    pub strategy_name: &'static str,
    pub side: Side,
    pub confidence: f64,
    pub entry: f64,
    /// Hint only — emit() rebuilds SL/TP from adaptive pads.
    #[allow(dead_code)]
    pub stop_loss: f64,
    #[allow(dead_code)]
    pub take_profit: f64,
    pub est_secs_to_target: f64,
}

/// Emit a signal with **adaptive G/L** (or legacy $2 if adaptive disabled).
/// `equity` from StratCtx portfolio — sizes risk to the book, not a fixed $2.
pub fn emit(params: &ScalpParams, opp: &Opportunity, draft: SignalDraft, equity: f64) -> Option<Signal> {
    if draft.confidence < params.min_confidence {
        return None;
    }

    // compute_edge_budget expects per-√second fractional vol (σ), not a raw window return.
    let realized_vol = match opp.sigma_per_sec {
        Some(s) if s.is_finite() && s > 0.0 => s,
        _ => {
            let ret = opp.momentum_secs.abs().max(opp.momentum.abs());
            ret / (SCANNER_MOM_WINDOW_SECS as f64).sqrt().max(1.0)
        }
    };
    let budget = compute_edge_budget(EdgeBudgetInput {
        symbol: opp.symbol.as_str(),
        mid: opp.mid,
        spread: opp.ask - opp.bid,
        qty: params.qty,
        equity: equity.max(0.0),
        confidence: draft.confidence,
        realized_vol,
        horizon_secs: Some(draft.est_secs_to_target).filter(|h| *h > 0.0),
        costs: &params.costs,
        adaptive: &params.adaptive,
        legacy_target: params.target_profit_usd,
        legacy_max_loss: params.max_loss_usd,
        min_reward_risk: params.min_reward_risk,
    });

    if budget.reward_risk + 1e-9 < params.min_reward_risk {
        return None;
    }

    // Blend adaptive pads with legacy scalp_pad floor so geometry never collapses to 1 tick.
    let legacy = scalp_pad(opp.mid, opp.relative_spread, 0.00035);
    let stop_pad = budget.stop_pad.max(legacy * 0.55);
    let take_pad = budget.take_pad.max(stop_pad); // R≥1 in price space too

    let (entry, sl, tp) = match draft.side {
        Side::Buy => buy_levels_asym(draft.entry.max(opp.ask), stop_pad, take_pad),
        Side::Sell => sell_levels_asym(draft.entry.min(opp.bid), stop_pad, take_pad),
    };

    Some(Signal {
        id: Uuid::now_v7(),
        strategy_id: draft.strategy_id,
        strategy_name: draft.strategy_name.into(),
        symbol: opp.symbol.clone(),
        side: draft.side,
        confidence: draft.confidence.clamp(0.0, 0.99),
        entry,
        stop_loss: sl,
        take_profit: tp,
        reward_risk: budget.reward_risk,
        target_profit_usd: budget.target_profit_usd,
        max_loss_usd: budget.max_loss_usd,
        est_secs_to_target: draft.est_secs_to_target,
        ts: Utc::now(),
    })
}

pub fn buy_levels(ask: f64, pad: f64) -> (f64, f64, f64) {
    buy_levels_asym(ask, pad, pad)
}

pub fn sell_levels(bid: f64, pad: f64) -> (f64, f64, f64) {
    sell_levels_asym(bid, pad, pad)
}

pub fn buy_levels_asym(ask: f64, stop_pad: f64, take_pad: f64) -> (f64, f64, f64) {
    (ask, ask - stop_pad, ask + take_pad)
}

pub fn sell_levels_asym(bid: f64, stop_pad: f64, take_pad: f64) -> (f64, f64, f64) {
    (bid, bid + stop_pad, bid - take_pad)
}
