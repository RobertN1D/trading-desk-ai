//! Shadow Twin Parallel-Universe Exit Policy Arena.
//!
//! Whenever a shadow trade closes with a tick path (`path_mids`), the arena
//! replays that exact price path across 5 distinct exit policy archetypes
//! (Baseline, TightTrail, WideRunner, QuickBank, VolAdaptive) using the trade's
//! realized costs, then updates Hedge weights per (asset_class, regime) so the
//! organism empirically learns *how* to exit instead of relying on fixed heuristics.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tg_core::{ShadowTrade, Side};

use crate::heal::ExitPolicyHints;
use crate::MarketRegime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExitArchetype {
    Baseline,
    TightTrail,
    WideRunner,
    QuickBank,
    VolAdaptive,
}

impl ExitArchetype {
    pub const ALL: [ExitArchetype; 5] = [
        ExitArchetype::Baseline,
        ExitArchetype::TightTrail,
        ExitArchetype::WideRunner,
        ExitArchetype::QuickBank,
        ExitArchetype::VolAdaptive,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::TightTrail => "tight_trail",
            Self::WideRunner => "wide_runner",
            Self::QuickBank => "quick_bank",
            Self::VolAdaptive => "vol_adaptive",
        }
    }

    fn hints_for(self, is_metal: bool) -> ExitPolicyHints {
        match (self, is_metal) {
            (Self::Baseline, _) => ExitPolicyHints::default(),
            (Self::TightTrail, true) => ExitPolicyHints {
                stale_floor_secs: 150,
                stale_survive_max: 0.44,
                metal_cut_wait: 16,
                metal_noise_floor: 0.70,
                fx_cut_wait: 10,
                fx_noise_floor: 0.55,
            },
            (Self::TightTrail, false) => ExitPolicyHints {
                stale_floor_secs: 140,
                stale_survive_max: 0.44,
                metal_cut_wait: 18,
                metal_noise_floor: 0.75,
                fx_cut_wait: 10,
                fx_noise_floor: 0.50,
            },
            (Self::WideRunner, _) => ExitPolicyHints {
                stale_floor_secs: 240,
                stale_survive_max: 0.36,
                metal_cut_wait: 34,
                metal_noise_floor: 1.25,
                fx_cut_wait: 18,
                fx_noise_floor: 0.85,
            },
            (Self::QuickBank, _) => ExitPolicyHints {
                stale_floor_secs: 120,
                stale_survive_max: 0.48,
                metal_cut_wait: 18,
                metal_noise_floor: 0.80,
                fx_cut_wait: 10,
                fx_noise_floor: 0.55,
            },
            (Self::VolAdaptive, _) => ExitPolicyHints {
                stale_floor_secs: 195,
                stale_survive_max: 0.40,
                metal_cut_wait: 26,
                metal_noise_floor: 1.00,
                fx_cut_wait: 14,
                fx_noise_floor: 0.70,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyScore {
    pub policy: String,
    pub weight: f64,
    pub avg_net_usd: f64,
    pub plays: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PolicyBucket {
    weights: [f64; 5],
    avg_net: [f64; 5],
    plays: u64,
}

impl Default for PolicyBucket {
    fn default() -> Self {
        Self {
            weights: [1.0; 5],
            avg_net: [0.0; 5],
            plays: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShadowTwinArena {
    /// Keyed by "{asset_class}|{regime}" (e.g. "metal|trend", "fx|chop").
    buckets: HashMap<String, PolicyBucket>,
    pub total_evaluations: u64,
}

impl ShadowTwinArena {
    pub fn new() -> Self {
        Self::default()
    }

    fn asset_class(symbol: &str) -> &'static str {
        let s = symbol.to_ascii_uppercase();
        if s.contains("XAU") || s.contains("XAG") || s.contains("OIL") {
            "metal_cmd"
        } else {
            "fx_idx"
        }
    }

    fn bucket_key(symbol: &str, regime: MarketRegime) -> String {
        format!("{}|{}", Self::asset_class(symbol), regime.as_str())
    }

    /// Replay a closed trade's `path_mids` across all 5 exit policies and update Hedge weights.
    pub fn observe_trade(&mut self, trade: &ShadowTrade, regime: MarketRegime) {
        if trade.path_mids.len() < 3 {
            return;
        }
        let key = Self::bucket_key(trade.symbol.as_str(), regime);
        let bucket = self.buckets.entry(key).or_default();
        bucket.plays = bucket.plays.saturating_add(1);
        self.total_evaluations = self.total_evaluations.saturating_add(5);

        let g = trade.target_profit_usd.max(0.25);
        let l = trade.max_loss_usd.max(0.25);
        let costs = trade.costs_usd.max(0.0);
        let tp_span = (trade.original_take_profit - trade.entry).abs().max(1e-12);

        // Compute path PnL marks (dollars, gross) along path_mids.
        let marks: Vec<f64> = trade
            .path_mids
            .iter()
            .map(|&m| {
                let mid = m as f64;
                let prog = match trade.side {
                    Side::Buy => (mid - trade.entry) / tp_span,
                    Side::Sell => (trade.entry - mid) / tp_span,
                };
                (prog * g).clamp(-l, g * 2.0)
            })
            .collect();

        let eta = 0.22;
        for (idx, arch) in ExitArchetype::ALL.iter().enumerate() {
            let sim_gross = simulate_archetype(*arch, &marks, g, l);
            let sim_net = sim_gross - costs;
            let u = (sim_net / g).clamp(-1.0, 1.5);
            let loss = ((1.0 - u) * 0.5).clamp(0.0, 1.0);
            bucket.weights[idx] = (bucket.weights[idx] * (-eta * loss).exp()).clamp(0.10, 8.0);
            if u > 0.0 {
                bucket.weights[idx] =
                    (bucket.weights[idx] * (eta * u * 0.45).exp()).clamp(0.10, 8.0);
            }
            let a = 0.20;
            bucket.avg_net[idx] = if bucket.plays == 1 {
                sim_net
            } else {
                (1.0 - a) * bucket.avg_net[idx] + a * sim_net
            };
        }
    }

    /// Winning exit hints for `(symbol, regime)` once enough evaluations exist.
    pub fn recommended_hints(&self, symbol: &str, regime: MarketRegime) -> Option<ExitPolicyHints> {
        let key = Self::bucket_key(symbol, regime);
        let bucket = self.buckets.get(&key)?;
        if bucket.plays < 3 {
            return None;
        }
        let mut best_i = 0usize;
        let mut best_w = f64::NEG_INFINITY;
        for (i, &w) in bucket.weights.iter().enumerate() {
            if w > best_w {
                best_w = w;
                best_i = i;
            }
        }
        let arch = ExitArchetype::ALL[best_i];
        let is_metal = Self::asset_class(symbol) == "metal_cmd";
        Some(arch.hints_for(is_metal))
    }

    /// Global / recent policy leaderboard for dashboard telemetry.
    pub fn leaderboard(&self) -> Vec<PolicyScore> {
        let mut agg_w = [0.0f64; 5];
        let mut agg_net = [0.0f64; 5];
        let mut total_plays = 0u64;
        let mut buckets_n = 0usize;
        for b in self.buckets.values() {
            buckets_n += 1;
            total_plays += b.plays;
            for i in 0..5 {
                agg_w[i] += b.weights[i];
                agg_net[i] += b.avg_net[i];
            }
        }
        let div = (buckets_n.max(1)) as f64;
        let mut out: Vec<PolicyScore> = ExitArchetype::ALL
            .iter()
            .enumerate()
            .map(|(i, a)| PolicyScore {
                policy: a.as_str().into(),
                weight: if buckets_n == 0 { 1.0 } else { agg_w[i] / div },
                avg_net_usd: if buckets_n == 0 { 0.0 } else { agg_net[i] / div },
                plays: total_plays,
            })
            .collect();
        out.sort_by(|a, b| {
            b.weight
                .partial_cmp(&a.weight)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        out
    }
}

fn simulate_archetype(arch: ExitArchetype, marks: &[f64], g: f64, l: f64) -> f64 {
    let mut peak = 0.0f64;
    let n = marks.len();
    for (step, &m) in marks.iter().enumerate() {
        peak = peak.max(m);
        if m <= -l {
            return -l;
        }
        match arch {
            ExitArchetype::Baseline => {
                if m >= g {
                    return g;
                }
                if peak >= g * 0.50 && m <= peak * 0.55 {
                    return m;
                }
            }
            ExitArchetype::TightTrail => {
                if m >= g {
                    return g;
                }
                if peak >= g * 0.35 && m <= (peak * 0.65).max(0.05) {
                    return m;
                }
                if step >= 4 && m <= -l * 0.55 {
                    return m;
                }
            }
            ExitArchetype::WideRunner => {
                if m >= g * 1.65 {
                    return g * 1.65;
                }
                if peak >= g * 0.85 && m <= peak * 0.50 {
                    return m;
                }
            }
            ExitArchetype::QuickBank => {
                if m >= g * 0.38 {
                    return m;
                }
                if step >= 5 && m <= -l * 0.65 {
                    return m;
                }
            }
            ExitArchetype::VolAdaptive => {
                // Uses local swing amplitude to scale trail giveback.
                if m >= g * 1.20 {
                    return g * 1.20;
                }
                let giveback = if peak >= g * 0.60 { 0.60 } else { 0.40 };
                if peak >= g * 0.45 && m <= peak * giveback {
                    return m;
                }
            }
        }
        if step == n - 1 {
            return m;
        }
    }
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use tg_core::{ClientOrderId, Symbol};

    #[test]
    fn arena_learns_wide_runner_when_price_runs_past_1x_g() {
        let mut arena = ShadowTwinArena::new();
        let mut t = ShadowTrade {
            id: ClientOrderId::new(),
            strategy_name: "impulse-m1".into(),
            symbol: Symbol::new("XAUUSD"),
            side: Side::Buy,
            qty: 0.01,
            entry: 2650.0,
            exit: 2650.5,
            pnl_usd: 0.4,
            exit_reason: "soft_tp".into(),
            opened_at: Utc::now(),
            closed_at: Utc::now(),
            original_stop_loss: 2649.0,
            original_take_profit: 2651.0,
            target_profit_usd: 1.0,
            max_loss_usd: 1.0,
            max_hold_seconds: 300,
            would_have_status: "n/a".into(),
            would_have_pnl: None,
            would_have_exit: None,
            regret_usd: None,
            gross_pnl_usd: 0.5,
            costs_usd: 0.1,
            net_pnl_usd: 0.4,
            path_mids: vec![2650.0, 2650.4, 2650.9, 2651.3, 2651.7],
            path_rvol: 0.0002,
            path_mom: 0.0006,
            adverse_3: 0.0,
            open_rel_spread: 0.0001,
            open_lag_ms: 0,
            decision_p_hat: 0.7,
            explore_kind: 0,
        };
        for _ in 0..4 {
            arena.observe_trade(&t, MarketRegime::Trend);
            t.id = ClientOrderId::new();
        }
        let lb = arena.leaderboard();
        assert_eq!(lb[0].policy, "wide_runner", "expected wide_runner top: {lb:?}");
        assert!(arena.recommended_hints("XAUUSD", MarketRegime::Trend).is_some());
    }
}
