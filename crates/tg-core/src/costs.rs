//! Broker economics — round-trip costs + symbol tick-value specs.
//!
//! Shadow PnL historically mapped mid progress → ±$2 theater. Net expectancy
//! must subtract half-spread, commission, and optional slip, and `$2` risk must
//! map through tick value when available.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Desk-wide cost model (account currency).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CostsConfig {
    /// Pay half-spread (or side) on entry+exit when true.
    pub charge_spread: bool,
    /// Commission in account currency per side per lot (0.01 lot → ×0.01).
    pub commission_per_lot_side: f64,
    /// Extra slip in price relative terms (e.g. 0.00001 = 0.1 pip on FX).
    pub slip_rel: f64,
    /// Extra slip in absolute price units (metals/oil).
    pub slip_abs: f64,
    /// If true, shadow open uses ask (buy) / bid (sell); close uses opposite.
    pub side_fills: bool,
}

impl Default for CostsConfig {
    fn default() -> Self {
        Self {
            charge_spread: true,
            commission_per_lot_side: 0.0,
            slip_rel: 0.0,
            slip_abs: 0.0,
            side_fills: true,
        }
    }
}

/// Per-symbol contract economics (broker-like defaults; override via sidecar later).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolSpec {
    pub symbol: String,
    /// Minimum price increment.
    pub tick_size: f64,
    /// Account-currency value of one tick for 1.0 lot.
    pub tick_value: f64,
    /// Contract size (e.g. 100_000 FX, 100 gold).
    pub contract_size: f64,
    /// Broker min stop distance in price units (0 = unknown).
    pub min_stop_distance: f64,
}

impl SymbolSpec {
    pub fn usd_per_price_unit_per_lot(&self) -> f64 {
        if self.tick_size <= 0.0 {
            return 0.0;
        }
        self.tick_value / self.tick_size
    }
}

/// Built-in specs for the local watchlist — approximate retail CFD/FX.
pub fn default_symbol_specs() -> HashMap<String, SymbolSpec> {
    let mut m = HashMap::new();
    let push = |m: &mut HashMap<String, SymbolSpec>, s: SymbolSpec| {
        m.insert(s.symbol.clone(), s);
    };
    // FX: $1 per pip (0.0001) per 0.01 lot ⇒ $10 / 0.0001 / 1.0 lot = $100000 per 1.0 price
    // tick_value for 1.0 lot at tick 0.00001 → often $1; use tick 0.00001, tick_value 1.0
    for sym in ["EURUSD", "GBPUSD"] {
        push(
            &mut m,
            SymbolSpec {
                symbol: sym.into(),
                tick_size: 0.00001,
                tick_value: 1.0,
                contract_size: 100_000.0,
                min_stop_distance: 0.0,
            },
        );
    }
    push(
        &mut m,
        SymbolSpec {
            symbol: "USDJPY".into(),
            tick_size: 0.001,
            tick_value: 0.65, // ~$0.65 / 0.001 / lot rough
            contract_size: 100_000.0,
            min_stop_distance: 0.0,
        },
    );
    push(
        &mut m,
        SymbolSpec {
            symbol: "XAUUSD".into(),
            tick_size: 0.01,
            tick_value: 1.0, // $1 per $0.01 move per 1.0 lot typical CFD
            contract_size: 100.0,
            min_stop_distance: 0.0,
        },
    );
    push(
        &mut m,
        SymbolSpec {
            symbol: "XAGUSD".into(),
            tick_size: 0.001,
            tick_value: 5.0,
            contract_size: 5_000.0,
            min_stop_distance: 0.0,
        },
    );
    push(
        &mut m,
        SymbolSpec {
            symbol: "UKOIL.sp".into(),
            tick_size: 0.01,
            tick_value: 1.0,
            contract_size: 100.0,
            min_stop_distance: 0.0,
        },
    );
    push(
        &mut m,
        SymbolSpec {
            // Dollar index CFD ~$1 per 1.0 point per 0.01 lot (was tick_value=1.0
            // → $10/pt and phantom rt~$0.55 that froze start-tax on .DXA-).
            symbol: ".DXA-".into(),
            tick_size: 0.001,
            tick_value: 0.1,
            contract_size: 1.0,
            min_stop_distance: 0.0,
        },
    );
    m
}

/// Map a price move into account-currency PnL for `qty` lots.
pub fn price_move_to_usd(spec: &SymbolSpec, price_move: f64, qty: f64) -> f64 {
    let per_lot = spec.usd_per_price_unit_per_lot();
    if per_lot <= 0.0 {
        // Fallback: treat target geometry as already in USD (legacy).
        return 0.0;
    }
    price_move * per_lot * qty
}

/// Merge live broker specs over defaults (only valid positive tick_size/tick_value overwrite).
pub fn merge_symbol_specs(
    base: &HashMap<String, SymbolSpec>,
    overrides: Vec<SymbolSpec>,
) -> HashMap<String, SymbolSpec> {
    let mut merged = base.clone();
    for s in overrides {
        if s.tick_size > 0.0 && s.tick_value > 0.0 {
            merged.insert(s.symbol.clone(), s);
        }
    }
    merged
}

/// Embedded round-trip spread friction in account currency (full bid↔ask once).
/// Use for entry EV / scrap thresholds when `side_fills` embeds costs in prices
/// (so [`round_trip_cost_usd`] returns ~0 and must not double-charge the blotter).
pub fn spread_friction_usd(spec: Option<&SymbolSpec>, qty: f64, mid: f64, spread: f64) -> f64 {
    let q = qty.max(0.0);
    let spr = spread.max(0.0);
    if spr <= 0.0 || q <= 0.0 {
        return 0.0;
    }
    if let Some(spec) = spec {
        let econ = price_move_to_usd(spec, spr, q);
        if econ > 0.0 {
            return econ;
        }
    }
    // Fallback when tick value missing: relative spread × notional proxy.
    (spr / mid.max(1e-12)) * 100.0 * q
}

/// Round-trip cost estimate in account currency for a scalp.
///
/// When `side_fills` is on, spread is *not* added here (it lives in fill prices).
/// Call [`spread_friction_usd`] for decision thresholds that need an honest cost floor.
pub fn round_trip_cost_usd(
    costs: &CostsConfig,
    spec: Option<&SymbolSpec>,
    qty: f64,
    mid: f64,
    spread: f64,
) -> f64 {
    let mut c = 0.0;
    let q = qty.max(0.0);
    // Commission both sides.
    c += 2.0 * costs.commission_per_lot_side * q;
    // When side_fills is on, entries open at ask/bid and exits close at the opposite
    // side — the spread is already inside fill prices. Charging it again double-counts.
    let charge_spread = costs.charge_spread && !costs.side_fills;
    if charge_spread {
        let half = (spread * 0.5).max(0.0);
        let slip = costs.slip_abs + costs.slip_rel * mid.max(0.0);
        let total_price = half * 2.0 + slip * 2.0; // entry+exit
        if let Some(spec) = spec {
            let econ = price_move_to_usd(spec, total_price, q);
            if econ > 0.0 {
                c += econ;
            } else {
                // No tick value — approximate cost as fraction of $2 target via relative spread.
                c += (total_price / mid.max(1e-12)) * 2.0 * 50.0 * q; // rough
            }
        } else {
            c += spread.max(0.0) * 100.0 * q; // very rough fallback
        }
    } else if costs.charge_spread && costs.side_fills {
        // Side fills embed the spread; still charge explicit slip if configured.
        let slip = costs.slip_abs + costs.slip_rel * mid.max(0.0);
        if slip > 0.0 {
            let total_price = slip * 2.0;
            if let Some(spec) = spec {
                let econ = price_move_to_usd(spec, total_price, q);
                if econ > 0.0 {
                    c += econ;
                }
            }
        }
    }
    c.max(0.0)
}

/// Convert geometric progress PnL (±target) into net after costs.
pub fn net_after_costs(gross_usd: f64, costs_usd: f64) -> f64 {
    gross_usd - costs_usd.abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gold_tick_value_scales_with_qty() {
        let specs = default_symbol_specs();
        let gold = specs.get("XAUUSD").unwrap();
        // $1 move * $100 / $1 per lot? tick 0.01 tick_value 1 ⇒ $100 per $1 per 1.0 lot
        let usd = price_move_to_usd(gold, 1.0, 0.01);
        assert!((usd - 1.0).abs() < 1e-9, "usd={usd}");
    }

    #[test]
    fn round_trip_positive_with_spread() {
        // Mid-mark model: charge_spread with side_fills=false subtracts spread in $.
        let costs = CostsConfig {
            charge_spread: true,
            commission_per_lot_side: 0.0,
            slip_rel: 0.0,
            slip_abs: 0.0,
            side_fills: false,
        };
        let specs = default_symbol_specs();
        let eur = specs.get("EURUSD").unwrap();
        let c = round_trip_cost_usd(&costs, Some(eur), 0.01, 1.10, 0.00012);
        assert!(c > 0.0, "cost={c}");
    }

    #[test]
    fn side_fills_do_not_double_charge_spread() {
        let costs = CostsConfig {
            charge_spread: true,
            commission_per_lot_side: 0.0,
            slip_rel: 0.0,
            slip_abs: 0.0,
            side_fills: true,
        };
        let specs = default_symbol_specs();
        let eur = specs.get("EURUSD").unwrap();
        let c = round_trip_cost_usd(&costs, Some(eur), 0.01, 1.10, 0.00012);
        assert!(c.abs() < 1e-12, "side_fills must not re-charge spread, got {c}");
        let fr = spread_friction_usd(Some(eur), 0.01, 1.10, 0.00012);
        assert!(fr > 0.05, "friction must be honest for gates, got {fr}");
    }
}
