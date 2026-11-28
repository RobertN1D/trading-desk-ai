//! Micro-horizon mesh — evaluate scalp families across many SHORT horizons.
//!
//! Design intent: Rust can score thousands of (family × symbol × horizon) arms
//! per poll in well under a millisecond. Horizons are seconds-scale only
//! (default ≤ 3 minutes). No 4H / swing bars — this is a scalp probability mesh.

use chrono::Utc;
use tg_core::{
    compute_edge_budget, DeskConfig, EdgeBudgetInput, Opportunity, Side, Signal, StrategyId, Tick,
};
use uuid::Uuid;

use crate::common::{
    buy_levels_asym, mom_symbol_scale, scalp_pad, sell_levels_asym, ScalpParams,
};
use crate::mid_book::MidBook;

/// Default short horizons (seconds). Kept ≤ max_hold so phantoms stay meaningful.
pub const DEFAULT_MICRO_HORIZONS_SECS: &[u32] = &[5, 10, 15, 30, 45, 60, 90, 120, 180];

#[derive(Debug, Clone, Copy)]
struct FamilyRule {
    name: &'static str,
    /// +1 follow momentum, -1 fade momentum, 0 streak-follow.
    bias: i8,
    mom_floor: f64,
    range_max: f64,
    pad_mult: f64,
    base_eta: f64,
}

const FAMILIES: &[FamilyRule] = &[
    FamilyRule {
        name: "mh-impulse",
        bias: 1,
        mom_floor: 1e-5,
        range_max: 1.0,
        pad_mult: 0.00035,
        base_eta: 75.0,
    },
    FamilyRule {
        name: "mh-fade",
        bias: -1,
        mom_floor: 2.5e-5,
        range_max: 1.0,
        pad_mult: 0.00040,
        base_eta: 120.0,
    },
    FamilyRule {
        name: "mh-breakout",
        bias: 1,
        mom_floor: 4e-5,
        range_max: 0.0015,
        pad_mult: 0.00030,
        base_eta: 90.0,
    },
    FamilyRule {
        name: "mh-squeeze",
        bias: 1,
        mom_floor: 3e-5,
        range_max: 0.00035,
        pad_mult: 0.00034,
        base_eta: 100.0,
    },
    FamilyRule {
        name: "mh-burst",
        bias: 0,
        mom_floor: 5e-5,
        range_max: 1.0,
        pad_mult: 0.00042,
        base_eta: 70.0,
    },
    FamilyRule {
        name: "mh-twin",
        bias: 0,
        mom_floor: 8e-6,
        range_max: 1.0,
        pad_mult: 0.00028,
        base_eta: 85.0,
    },
];

/// Shared tape + micro-horizon fan-out. One instance per engine.
#[derive(Debug)]
pub struct MicroHorizonMesh {
    book: MidBook,
    horizons_secs: Vec<u32>,
    params: ScalpParams,
    enabled: bool,
    /// Keep only the top-N proposals per opportunity (by confidence).
    max_emit: usize,
}

impl MicroHorizonMesh {
    pub fn from_config(cfg: &DeskConfig) -> Self {
        let horizons = if cfg.brain.micro_horizons_secs.is_empty() {
            DEFAULT_MICRO_HORIZONS_SECS.to_vec()
        } else {
            cfg.brain
                .micro_horizons_secs
                .iter()
                .copied()
                .filter(|&h| (1..=600).contains(&h)) // hard reject multi-hour
                .collect()
        };
        Self {
            book: MidBook::new(),
            horizons_secs: horizons,
            params: ScalpParams::from_config(cfg.watchlist_symbols(), cfg),
            enabled: cfg.brain.micro_horizons_enable,
            max_emit: cfg.brain.micro_horizons_max_emit.max(1),
        }
    }

    pub fn on_tick(&mut self, tick: &Tick) {
        self.book.on_tick(tick);
    }

    pub fn horizon_count(&self) -> usize {
        self.horizons_secs.len()
    }

    pub fn family_count(&self) -> usize {
        FAMILIES.len()
    }

    /// Arms evaluated per opportunity ≈ families × horizons (typically ~54).
    pub fn arms_per_symbol(&self) -> usize {
        FAMILIES.len() * self.horizons_secs.len()
    }

    /// Hot path: score every short horizon × family for this opportunity.
    pub fn propose(&self, opp: &Opportunity) -> Vec<Signal> {
        self.propose_with_equity(opp, 10_000.0)
    }

    /// Same as [`propose`] but sizes adaptive G/L from live equity (no fixed $2).
    pub fn propose_with_equity(&self, opp: &Opportunity, equity: f64) -> Vec<Signal> {
        if !self.enabled {
            return Vec::new();
        }
        let Some(series) = self.book.get(&opp.symbol) else {
            return Vec::new();
        };
        if series.len() < 4 {
            return Vec::new();
        }

        let mut out = Vec::with_capacity(self.arms_per_symbol());
        let now_msc = series
            .last_ts_msc()
            .unwrap_or_else(|| Utc::now().timestamp_millis());
        let sym_scale = mom_symbol_scale(opp.symbol.as_str());
        let streak = series.same_dir_streak();
        let rvol = series.realized_vol_frac().unwrap_or(0.0);

        for &h_secs in &self.horizons_secs {
            let mom = series.momentum_secs(h_secs, now_msc);
            let range = series.range_frac_secs(h_secs, now_msc);
            let scale = (h_secs as f64 / 30.0).sqrt().clamp(0.55, 2.2);

            for fam in FAMILIES {
                let floor = series.adaptive_mom_floor(fam.mom_floor * sym_scale * scale, h_secs);
                let (side, ok) = match fam.bias {
                    1 => {
                        let follow = mom.abs() >= floor && range <= fam.range_max * scale.max(1.0);
                        if !follow {
                            (Side::Buy, false)
                        } else if mom >= 0.0 {
                            (Side::Buy, true)
                        } else {
                            (Side::Sell, true)
                        }
                    }
                    -1 => {
                        if mom.abs() < floor {
                            (Side::Buy, false)
                        } else if mom > 0.0 {
                            (Side::Sell, true)
                        } else {
                            (Side::Buy, true)
                        }
                    }
                    _ => {
                        if streak.abs() < 2 || mom.abs() < floor * 0.5 {
                            (Side::Buy, false)
                        } else if streak > 0 {
                            (Side::Buy, true)
                        } else {
                            (Side::Sell, true)
                        }
                    }
                };
                if !ok {
                    continue;
                }
                if fam.name == "mh-squeeze" && range > fam.range_max {
                    continue;
                }
                if opp.relative_spread > 0.0012 {
                    continue;
                }

                let conf = (opp.confidence + mom.abs() * 400.0 * (1.0 / scale))
                    .clamp(self.params.min_confidence, 0.99);
                if conf < self.params.min_confidence {
                    continue;
                }

                let budget = compute_edge_budget(EdgeBudgetInput {
                    symbol: opp.symbol.as_str(),
                    mid: opp.mid,
                    spread: opp.ask - opp.bid,
                    qty: self.params.qty,
                    equity,
                    confidence: conf,
                    realized_vol: rvol.max(mom.abs() * 0.25),
                    horizon_secs: Some(h_secs as f64),
                    costs: &self.params.costs,
                    adaptive: &self.params.adaptive,
                    legacy_target: self.params.target_profit_usd,
                    legacy_max_loss: self.params.max_loss_usd,
                    min_reward_risk: self.params.min_reward_risk,
                });
                if budget.reward_risk + 1e-9 < self.params.min_reward_risk {
                    continue;
                }

                let legacy = scalp_pad(opp.mid, opp.relative_spread, fam.pad_mult * scale.sqrt());
                let stop_pad = budget.stop_pad.max(legacy * 0.55);
                let take_pad = budget.take_pad.max(stop_pad);
                let (entry, sl, tp) = match side {
                    Side::Buy => buy_levels_asym(opp.ask, stop_pad, take_pad),
                    Side::Sell => sell_levels_asym(opp.bid, stop_pad, take_pad),
                };

                let name = format!("{}@{}s", fam.name, h_secs);
                out.push(Signal {
                    id: Uuid::now_v7(),
                    strategy_id: StrategyId::from_name(&name),
                    strategy_name: name,
                    symbol: opp.symbol.clone(),
                    side,
                    confidence: conf,
                    entry,
                    stop_loss: sl,
                    take_profit: tp,
                    reward_risk: budget.reward_risk,
                    target_profit_usd: budget.target_profit_usd,
                    max_loss_usd: budget.max_loss_usd,
                    est_secs_to_target: fam.base_eta.min(h_secs as f64 * 1.25).max(45.0),
                    ts: Utc::now(),
                });
            }
        }
        // Anti-clone: keep strongest mesh ideas only (still enough for learning).
        if out.len() > self.max_emit {
            out.sort_by(|a, b| {
                b.confidence
                    .partial_cmp(&a.confidence)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            out.truncate(self.max_emit);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tg_core::{Symbol, Tick};

    #[test]
    fn mesh_rejects_empty_book() {
        let cfg = DeskConfig::default();
        let mesh = MicroHorizonMesh::from_config(&cfg);
        let opp = Opportunity {
            id: Uuid::now_v7(),
            symbol: Symbol::new("EURUSD"),
            score: 0.5,
            confidence: 0.7,
            bid: 1.1,
            ask: 1.1001,
            mid: 1.10005,
            relative_spread: 0.00009,
            momentum: 0.0001,
            momentum_secs: 0.0001,
            sigma_per_sec: None,
            reasons: vec![],
            expires_at: Utc::now(),
        };
        assert!(mesh.propose(&opp).is_empty());
    }

    #[test]
    fn mesh_emits_across_horizons_when_tape_moves() {
        let mut cfg = DeskConfig::default();
        cfg.brain.micro_horizons_enable = true;
        cfg.brain.micro_horizons_secs = vec![5, 15, 30];
        let mut mesh = MicroHorizonMesh::from_config(&cfg);
        let sym = Symbol::new("EURUSD");
        for i in 0..40 {
            let ts = Utc::now() + chrono::Duration::milliseconds(i * 500 - 20_000);
            mesh.on_tick(&Tick {
                symbol: sym.clone(),
                bid: 1.10 + i as f64 * 0.00002,
                ask: 1.1001 + i as f64 * 0.00002,
                ts_exch: ts,
                ts_local: ts,
            });
        }
        let last_mid = 1.10 + 39.0 * 0.00002 + 0.00005;
        let opp = Opportunity {
            id: Uuid::now_v7(),
            symbol: sym,
            score: 0.8,
            confidence: 0.75,
            bid: last_mid - 0.00005,
            ask: last_mid + 0.00005,
            mid: last_mid,
            relative_spread: 0.00009,
            momentum: 0.0002,
            momentum_secs: 0.0002,
            sigma_per_sec: Some(2e-5),
            reasons: vec![],
            expires_at: Utc::now(),
        };
        let sigs = mesh.propose_with_equity(&opp, 10_000.0);
        assert!(
            !sigs.is_empty(),
            "expected micro-horizon proposals on trending tape"
        );
        assert!(sigs.iter().all(|s| s.strategy_name.contains('@')));
        assert!(mesh.arms_per_symbol() <= 6 * 3);
        // Adaptive edge: G/L are not the legacy fixed $2 stamp.
        assert!(
            sigs.iter().any(|s| (s.target_profit_usd - 2.0).abs() > 0.05),
            "expected at least one non-$2 adaptive target, got {:?}",
            sigs.iter().map(|s| s.target_profit_usd).collect::<Vec<_>>()
        );
        assert!(sigs.iter().all(|s| s.reward_risk >= 1.0 - 1e-9));
    }
}
