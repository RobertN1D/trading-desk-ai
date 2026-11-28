//! Adaptive edge budget — replaces the fixed $2 G/L religion.
//!
//! Per trade we size **loss budget L** from costs + tape noise + equity risk %,
//! then **reward budget G = L × R** where R stretches with confidence / vol.
//! Price SL/TP pads are derived from L/G via [`SymbolSpec`] tick value so geometry
//! matches the dollar budget (not the other way around).
//!
//! Winners are not hard-capped at $2: exec may still extend TP when survival is
//! strong (`expand_on_survive`). L never exceeds `max_risk_usd` / equity pct.

use serde::{Deserialize, Serialize};

use crate::costs::{
    default_symbol_specs, price_move_to_usd, round_trip_cost_usd, spread_friction_usd,
    CostsConfig, SymbolSpec,
};

/// Tunables for the adaptive edge engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdaptiveEdgeConfig {
    /// When false, strategies fall back to scalp.target / max_loss (legacy $2).
    pub enabled: bool,
    /// Floor on risk per trade (covers scrap noise + costs).
    pub min_risk_usd: f64,
    /// Hard ceiling on risk — NOT a profit cap.
    pub max_risk_usd: f64,
    /// Floor / ceiling on reward budget G.
    pub min_reward_usd: f64,
    pub max_reward_usd: f64,
    /// Risk as % of equity (also clamped by risk.max_risk_per_trade_pct upstream).
    pub risk_equity_pct: f64,
    /// Base reward/risk multiple.
    pub reward_risk_base: f64,
    /// Max R when confidence + vol stretch.
    pub reward_risk_max: f64,
    /// L ≥ this × round-trip cost estimate.
    pub cost_cover_mult: f64,
    /// Noise floor: L ≥ N × σ_$ of recent mid moves (when vol known).
    pub noise_sigma_mult: f64,
    /// Horizon (seconds) for noise σ scaling √t.
    pub noise_horizon_secs: f64,
    /// When open survive_prob ≥ this, exec may expand TP past initial G.
    pub expand_on_survive: f64,
    /// Soft-bank fraction of G (replaces rigid 0.45×$2).
    pub soft_bank_frac: f64,
    /// Scale-out trigger as fraction of G (replaces fixed +$1).
    pub scale_out_frac: f64,
}

impl Default for AdaptiveEdgeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_risk_usd: 0.40,
            max_risk_usd: 25.0,
            min_reward_usd: 0.55,
            max_reward_usd: 80.0,
            risk_equity_pct: 0.30,
            reward_risk_base: 1.25,
            reward_risk_max: 3.25,
            cost_cover_mult: 3.0,
            noise_sigma_mult: 2.0,
            noise_horizon_secs: 60.0,
            expand_on_survive: 0.76,
            soft_bank_frac: 0.48,
            scale_out_frac: 0.55,
        }
    }
}

/// Inputs for one opportunity → budget.
#[derive(Debug, Clone)]
pub struct EdgeBudgetInput<'a> {
    pub symbol: &'a str,
    pub mid: f64,
    pub spread: f64,
    pub qty: f64,
    pub equity: f64,
    pub confidence: f64,
    /// Fractional per-√second mid vol (0 if unknown).
    pub realized_vol: f64,
    /// Signal horizon in seconds (mesh @45s / strategy ETA). Scales noise √t.
    pub horizon_secs: Option<f64>,
    pub costs: &'a CostsConfig,
    pub adaptive: &'a AdaptiveEdgeConfig,
    /// Legacy fallbacks when adaptive disabled.
    pub legacy_target: f64,
    pub legacy_max_loss: f64,
    pub min_reward_risk: f64,
}

/// Dollar + price geometry for one scalp.
#[derive(Debug, Clone)]
pub struct EdgeBudget {
    pub max_loss_usd: f64,
    pub target_profit_usd: f64,
    pub stop_pad: f64,
    pub take_pad: f64,
    pub reward_risk: f64,
    pub note: String,
}

impl EdgeBudget {
    pub fn legacy(target: f64, max_loss: f64, stop_pad: f64, take_pad: f64) -> Self {
        let g = target.max(0.01);
        let l = max_loss.max(0.01).min(g);
        Self {
            max_loss_usd: l,
            target_profit_usd: g,
            stop_pad,
            take_pad,
            reward_risk: g / l,
            note: "legacy fixed G/L".into(),
        }
    }
}

/// Invert [`price_move_to_usd`]: dollars → price distance for `qty` lots.
pub fn usd_to_price_move(spec: &SymbolSpec, usd: f64, qty: f64) -> f64 {
    let per = spec.usd_per_price_unit_per_lot() * qty.max(1e-9);
    if per <= 1e-12 {
        // Weak fallback: treat $1 ≈ 1e-4 relative on FX-ish mids.
        return usd.abs() * 1e-4;
    }
    usd.abs() / per
}

fn spec_for(symbol: &str) -> Option<SymbolSpec> {
    default_symbol_specs().get(symbol).cloned()
}

/// Core intelligence: size L from costs/noise/equity, G from R×L (not a $2 cap).
pub fn compute_edge_budget(input: EdgeBudgetInput<'_>) -> EdgeBudget {
    let a = input.adaptive;
    if !a.enabled {
        let g = input.legacy_target.max(0.01);
        let l = input.legacy_max_loss.max(0.01).min(g);
        let pad = (input.mid * 0.00035).max(input.mid * input.spread.max(0.0) * 2.0);
        return EdgeBudget::legacy(g, l, pad, pad);
    }

    let spec = spec_for(input.symbol);
    let qty = input.qty.max(0.001);
    let mid = input.mid.max(1e-9);
    let spread = input.spread.max(0.0);

    // Sizing must see spread even when side_fills zeros blotter RT (friction lives in fills).
    let charged = round_trip_cost_usd(input.costs, spec.as_ref(), qty, mid, spread);
    let friction = spread_friction_usd(spec.as_ref(), qty, mid, spread);
    let rt = charged.max(friction);

    // Noise √t over the *signal* horizon (45s mesh ≠ 60s default) so short arms
    // don't inherit full-minute dollar risk while chasing a scalp TP.
    let hz = input
        .horizon_secs
        .filter(|h| h.is_finite() && *h > 0.0)
        .unwrap_or(a.noise_horizon_secs)
        .clamp(20.0, a.noise_horizon_secs.max(20.0));
    let sigma_frac = if input.realized_vol > 0.0 {
        input.realized_vol * hz.sqrt()
    } else {
        (spread / mid).max(1e-5) * 3.0 * (hz / a.noise_horizon_secs.max(1.0)).sqrt()
    };
    let noise_price = mid * sigma_frac * a.noise_sigma_mult.max(0.5);
    let noise_usd = match spec.as_ref() {
        Some(s) => {
            let u = price_move_to_usd(s, noise_price, qty);
            if u > 0.0 {
                u
            } else {
                noise_price / mid * 50.0 * qty
            }
        }
        None => noise_price / mid * 50.0 * qty,
    };

    let equity_cap = if input.equity > 0.0 && a.risk_equity_pct > 0.0 {
        input.equity * a.risk_equity_pct / 100.0
    } else {
        a.max_risk_usd
    };

    let l_floor = a
        .min_risk_usd
        .max(rt * a.cost_cover_mult.max(1.0))
        .max(noise_usd);
    let l_ceil = a.max_risk_usd.min(equity_cap).max(a.min_risk_usd);
    let mut max_loss = l_floor.min(l_ceil).max(a.min_risk_usd);
    // Metals: noise+cost floors inflated L to $2–3 so price SL sat past the exec
    // risk_cap; live cuts filled −$1.0..−$1.2. Cap metal L so SL geometry matches
    // the time-stop budget.
    if matches!(input.symbol, "XAUUSD" | "XAGUSD" | "UKOIL.sp") {
        max_loss = max_loss.min(0.85);
    }

    // R stretches with confidence; mild vol expansion when tape is alive.
    let conf = input.confidence.clamp(0.0, 1.0);
    let conf_stretch = 0.90 + 0.55 * ((conf - 0.60) / 0.35).clamp(0.0, 1.0);
    let vol_stretch = if input.realized_vol > 0.0 {
        1.0 + (input.realized_vol * 8_000.0).clamp(0.0, 0.45)
    } else {
        1.0
    };
    let mut r = (a.reward_risk_base * conf_stretch * vol_stretch)
        .clamp(input.min_reward_risk.max(1.0), a.reward_risk_max);
    let mut target = (max_loss * r).clamp(a.min_reward_usd, a.max_reward_usd);
    // Keep R≥min after clamps.
    if target < max_loss * input.min_reward_risk.max(1.0) {
        target = (max_loss * input.min_reward_risk.max(1.0)).min(a.max_reward_usd);
        r = target / max_loss.max(1e-9);
    }
    // EV-consistency: G must clear a modest positive EV at p̂≈0.60 after friction,
    // else high-conf arms die at entry_min_ev while L stays at min_risk (side_fills trap).
    const P_REF: f64 = 0.60;
    let ev_aim = a.min_reward_usd.clamp(0.25, 0.55);
    let g_floor = ((ev_aim + (1.0 - P_REF) * max_loss + rt) / P_REF)
        .max(a.min_reward_usd)
        .min(a.max_reward_usd);
    if target < g_floor {
        target = g_floor;
        r = target / max_loss.max(1e-9);
    }

    let (stop_pad, take_pad) = match spec.as_ref() {
        Some(s) => (
            usd_to_price_move(s, max_loss, qty).max(mid * 1e-5),
            usd_to_price_move(s, target, qty).max(mid * 1e-5),
        ),
        None => {
            // Relative fallback: map $ via rough 0.01-lot FX/metal heuristics.
            let approx_per = if mid > 500.0 {
                1.0 * qty / 0.01 * 0.01
            } else if mid > 50.0 {
                0.65 * qty
            } else {
                mid * 0.1 * qty
            };
            let per = approx_per.max(1e-6);
            (max_loss / per, target / per)
        }
    };

    let note = format!(
        "adaptive L=${max_loss:.2} G=${target:.2} R={r:.2} cost~${rt:.2} friction~${friction:.2} noise~${noise_usd:.2} hz={hz:.0}s eq_cap=${equity_cap:.2}"
    );

    EdgeBudget {
        max_loss_usd: max_loss,
        target_profit_usd: target,
        stop_pad,
        take_pad,
        reward_risk: r,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_scales_above_two_on_strong_edge() {
        let adaptive = AdaptiveEdgeConfig {
            enabled: true,
            max_reward_usd: 80.0,
            reward_risk_base: 2.0,
            reward_risk_max: 3.5,
            ..AdaptiveEdgeConfig::default()
        };
        let costs = CostsConfig::default();
        let b = compute_edge_budget(EdgeBudgetInput {
            symbol: "XAUUSD",
            mid: 2650.0,
            spread: 0.30,
            qty: 0.01,
            equity: 10_000.0,
            confidence: 0.92,
            realized_vol: 0.00015,
            horizon_secs: Some(60.0),
            costs: &costs,
            adaptive: &adaptive,
            legacy_target: 2.0,
            legacy_max_loss: 2.0,
            min_reward_risk: 1.0,
        });
        assert!(b.target_profit_usd > 2.0, "G={}", b.target_profit_usd);
        assert!(b.max_loss_usd >= adaptive.min_risk_usd);
        assert!(b.reward_risk >= 1.0);
        assert!(b.take_pad > 0.0 && b.stop_pad > 0.0);
    }

    #[test]
    fn disabled_returns_legacy_two() {
        let adaptive = AdaptiveEdgeConfig {
            enabled: false,
            ..AdaptiveEdgeConfig::default()
        };
        let costs = CostsConfig::default();
        let b = compute_edge_budget(EdgeBudgetInput {
            symbol: "EURUSD",
            mid: 1.10,
            spread: 0.00012,
            qty: 0.01,
            equity: 10_000.0,
            confidence: 0.8,
            realized_vol: 0.0,
            horizon_secs: None,
            costs: &costs,
            adaptive: &adaptive,
            legacy_target: 2.0,
            legacy_max_loss: 2.0,
            min_reward_risk: 1.0,
        });
        assert!((b.target_profit_usd - 2.0).abs() < 1e-9);
        assert!((b.max_loss_usd - 2.0).abs() < 1e-9);
    }

    #[test]
    fn side_fills_friction_raises_g_above_min_risk_trap() {
        // When side_fills zeros blotter RT, L used to stick at min_risk and G stayed
        // too small for brain EV (honest friction) to clear entry_min_ev.
        let adaptive = AdaptiveEdgeConfig {
            enabled: true,
            min_risk_usd: 0.40,
            min_reward_usd: 0.55,
            cost_cover_mult: 3.0,
            noise_sigma_mult: 0.5,
            risk_equity_pct: 0.30,
            ..AdaptiveEdgeConfig::default()
        };
        let costs = CostsConfig {
            charge_spread: true,
            side_fills: true,
            ..CostsConfig::default()
        };
        let b = compute_edge_budget(EdgeBudgetInput {
            symbol: "EURUSD",
            mid: 1.10,
            spread: 0.00012,
            qty: 0.01,
            equity: 1_000.0,
            confidence: 0.90,
            realized_vol: 0.0,
            horizon_secs: Some(90.0),
            costs: &costs,
            adaptive: &adaptive,
            legacy_target: 2.0,
            legacy_max_loss: 2.0,
            min_reward_risk: 1.0,
        });
        assert!(
            b.target_profit_usd >= 1.0,
            "G too small for friction EV: G={} L={} note={}",
            b.target_profit_usd,
            b.max_loss_usd,
            b.note
        );
        let p = 0.60;
        let friction = 0.12_f64; // ~EURUSD 1.2 pip on 0.01
        let ev = p * b.target_profit_usd - (1.0 - p) * b.max_loss_usd - friction;
        assert!(
            ev >= 0.30,
            "EV@{p} should clear modest gate: ev={ev} G={} L={}",
            b.target_profit_usd,
            b.max_loss_usd
        );
    }

    #[test]
    fn risk_respects_equity_pct_ceiling() {
        let adaptive = AdaptiveEdgeConfig {
            enabled: true,
            risk_equity_pct: 0.10, // $10 on $10k
            min_risk_usd: 0.40,
            max_risk_usd: 25.0,
            cost_cover_mult: 1.0,
            noise_sigma_mult: 0.5,
            ..AdaptiveEdgeConfig::default()
        };
        let costs = CostsConfig {
            charge_spread: false,
            ..CostsConfig::default()
        };
        let b = compute_edge_budget(EdgeBudgetInput {
            symbol: "EURUSD",
            mid: 1.10,
            spread: 0.0001,
            qty: 0.01,
            equity: 10_000.0,
            confidence: 0.7,
            realized_vol: 0.0,
            horizon_secs: Some(45.0),
            costs: &costs,
            adaptive: &adaptive,
            legacy_target: 2.0,
            legacy_max_loss: 2.0,
            min_reward_risk: 1.0,
        });
        assert!(
            b.max_loss_usd <= 10.0 + 1e-6,
            "L={} should be ≤ equity cap",
            b.max_loss_usd
        );
    }
}
