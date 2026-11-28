//! Heartbeat — named strategy: the *average* regular move is the pulse.
//!
//! A living heartbeat is never “flat” — it always has a normal beat size.
//! This arm learns that baseline amplitude per symbol, reads the current beat
//! (size + up/down), and only acts on a **proper** deviation:
//!   - proper high (adrenaline) → fade / calm against the direction
//!   - proper low (weak beat) → restore with the direction (pick the pulse back up)
//! Near the personal average → do nothing (normal heartbeat, not idle-flat).

use std::collections::HashMap;

use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{
    buy_levels, emit, mom_floor_for, scalp_pad, sell_levels, ScalpParams, SignalDraft,
};
use crate::mid_book::MidBook;

const MOM_SECS: u32 = 12;
/// Current beat ≥ this × baseline → proper high (calm down).
const HIGH_MULT: f64 = 1.65;
/// Current beat ≤ this × baseline → proper low (restore with direction).
const LOW_MULT: f64 = 0.55;
/// EWMA on absolute beat size (personal resting heart rate).
const BASE_ALPHA: f64 = 0.10;
/// Need this many baseline updates before trusting high/low calls.
const MIN_BASE_SAMPLES: u32 = 24;

/// Mean absolute fractional step over the last `n` mid samples (seed / diagnostic).
fn mean_abs_step(series: &crate::mid_book::SymSeries, n: usize) -> f64 {
    let len = series.len();
    if len < 3 {
        return 0.0;
    }
    let start = len.saturating_sub(n.max(3));
    let mut sum = 0.0;
    let mut c = 0usize;
    for i in (start + 1)..len {
        let prev = series.mids[i - 1];
        if prev <= 1e-12 {
            continue;
        }
        sum += ((series.mids[i] - prev) / prev).abs();
        c += 1;
    }
    if c == 0 {
        0.0
    } else {
        sum / c as f64
    }
}

/// Named strategy: trade proper highs/lows vs the symbol's own average heartbeat.
pub struct Heartbeat {
    id: StrategyId,
    params: ScalpParams,
    book: MidBook,
    /// Per-symbol EWMA of |momentum_window| — the living average beat.
    baseline: HashMap<String, f64>,
    samples: HashMap<String, u32>,
}

impl Heartbeat {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        Self {
            id: StrategyId::from_name("heartbeat"),
            params: ScalpParams::from_config(symbols, cfg),
            book: MidBook::new(),
            baseline: HashMap::new(),
            samples: HashMap::new(),
        }
    }

    fn note_beat(&mut self, symbol: &str, beat: f64) {
        let b = beat.max(1e-12);
        let e = self.baseline.entry(symbol.to_string()).or_insert(b);
        *e = (1.0 - BASE_ALPHA) * *e + BASE_ALPHA * b;
        *self.samples.entry(symbol.to_string()).or_insert(0) += 1;
    }
}

impl Strategy for Heartbeat {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "heartbeat"
    }
    fn symbols(&self) -> &[Symbol] {
        &self.params.symbols
    }

    fn on_tick(&mut self, tick: &Tick, _ctx: &StratCtx) -> Option<Signal> {
        self.book.on_tick(tick);
        None
    }

    fn on_opportunity(&mut self, opp: &Opportunity, ctx: &StratCtx) -> Option<Signal> {
        let (mom, noise, step16, step40, ready) = {
            let series = self.book.get(&opp.symbol)?;
            if series.len() < 24 {
                return None;
            }
            (
                series.momentum_window(MOM_SECS),
                series.adaptive_mom_floor(mom_floor_for(opp.symbol.as_str(), 1.8e-5), MOM_SECS),
                mean_abs_step(series, 16),
                mean_abs_step(series, 40),
                true,
            )
        };
        let _ = ready;
        // Beat must be a real directional heartbeat tick, not tick noise.
        if mom.abs() < noise * 0.35 {
            // Still update baseline from micro-steps so the average keeps living.
            if step16 > 0.0 {
                self.note_beat(opp.symbol.as_str(), step16);
            }
            return None;
        }

        let beat = mom.abs();
        let key = opp.symbol.as_str().to_string();
        // Seed baseline from recent average step if missing.
        if !self.baseline.contains_key(&key) {
            let seed = step40.max(beat * 0.5).max(1e-12);
            self.baseline.insert(key.clone(), seed);
            self.samples.insert(key.clone(), 1);
        }
        self.note_beat(&key, beat);

        let n = *self.samples.get(&key).unwrap_or(&0);
        if n < MIN_BASE_SAMPLES {
            return None;
        }
        let base = *self.baseline.get(&key)?;
        if base <= 1e-12 {
            return None;
        }
        let ratio = beat / base;
        let up = mom > 0.0;

        // --- Proper HIGH vs personal average → calm / fade against direction ---
        if ratio >= HIGH_MULT {
            let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00040);
            let (side, entry, sl, tp) = if up {
                let (e, s, t) = sell_levels(opp.bid, pad);
                (Side::Sell, e, s, t)
            } else {
                let (e, s, t) = buy_levels(opp.ask, pad);
                (Side::Buy, e, s, t)
            };
            let conf =
                (opp.confidence + 0.03 + ((ratio - HIGH_MULT) / HIGH_MULT).min(1.0) * 0.07).min(0.99);
            return emit(
                &self.params,
                opp,
                SignalDraft {
                    strategy_id: self.id,
                    strategy_name: "heartbeat",
                    side,
                    confidence: conf,
                    entry,
                    stop_loss: sl,
                    take_profit: tp,
                    est_secs_to_target: 105.0,
                },
                ctx.portfolio.equity,
            );
        }

        // --- Proper LOW vs personal average → restore with direction (heartbeat picks up) ---
        if ratio <= LOW_MULT {
            // Direction must still be readable — a heartbeat moves; we don't invent side.
            if mom.abs() < noise * 0.55 {
                return None;
            }
            let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00034);
            let (side, entry, sl, tp) = if up {
                let (e, s, t) = buy_levels(opp.ask, pad);
                (Side::Buy, e, s, t)
            } else {
                let (e, s, t) = sell_levels(opp.bid, pad);
                (Side::Sell, e, s, t)
            };
            let conf = (opp.confidence * 0.94).clamp(0.0, 0.96);
            return emit(
                &self.params,
                opp,
                SignalDraft {
                    strategy_id: self.id,
                    strategy_name: "heartbeat",
                    side,
                    confidence: conf,
                    entry,
                    stop_loss: sl,
                    take_profit: tp,
                    est_secs_to_target: 130.0,
                },
                ctx.portfolio.equity,
            );
        }

        // Normal heartbeat band (near personal average) — living, not flat: no intervention.
        None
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

    fn tick(sym: &str, mid: f64, i: i64) -> Tick {
        let ts = Utc::now() + chrono::Duration::milliseconds(i * 500);
        Tick {
            symbol: Symbol::new(sym),
            bid: mid - 0.00005,
            ask: mid + 0.00005,
            ts_exch: ts,
            ts_local: ts,
        }
    }

    fn opp(sym: &str, mid: f64, conf: f64) -> Opportunity {
        Opportunity {
            id: uuid::Uuid::now_v7(),
            symbol: Symbol::new(sym),
            score: 0.6,
            confidence: conf,
            bid: mid - 0.00005,
            ask: mid + 0.00005,
            mid,
            relative_spread: 0.00009,
            momentum: 0.0,
            momentum_secs: 0.0,
            sigma_per_sec: Some(1.5e-5),
            reasons: vec![],
            expires_at: Utc::now(),
        }
    }

    fn ctx() -> StratCtx {
        StratCtx {
            portfolio: Portfolio {
                equity: 10_000.0,
                balance: 10_000.0,
                open_positions: vec![],
                realized_pnl_today: 0.0,
            },
            now: Some(Utc::now()),
        }
    }

    /// Feed a steady living pulse so baseline converges, then a proper high spike.
    #[test]
    fn proper_high_vs_baseline_fades_direction() {
        let cfg = DeskConfig::default();
        let mut hb = Heartbeat::new(vec![Symbol::new("EURUSD")], &cfg);
        let mut mid = 1.1000;
        // Regular heartbeat: small alternating steps (average beat).
        for i in 0..80 {
            mid += if i % 2 == 0 { 0.000012 } else { -0.000010 };
            hb.on_tick(&tick("EURUSD", mid, i), &ctx());
            let _ = hb.on_opportunity(&opp("EURUSD", mid, 0.80), &ctx());
        }
        // Proper high: strong up beat vs that average.
        for i in 80..100 {
            mid += 0.00009;
            hb.on_tick(&tick("EURUSD", mid, i), &ctx());
        }
        let sig = hb.on_opportunity(&opp("EURUSD", mid, 0.88), &ctx());
        assert!(sig.is_some(), "proper high vs baseline should emit");
        let s = sig.unwrap();
        assert_eq!(s.strategy_name, "heartbeat");
        assert_eq!(s.side, Side::Sell, "high up-beat → calm with sell");
    }

    #[test]
    fn near_personal_average_no_emit() {
        let cfg = DeskConfig::default();
        let mut hb = Heartbeat::new(vec![Symbol::new("EURUSD")], &cfg);
        let mut mid = 1.1000;
        // Steady living pulse (constant step) so current beat ≈ personal average.
        for i in 0..80 {
            mid += 0.000011;
            hb.on_tick(&tick("EURUSD", mid, i), &ctx());
            let _ = hb.on_opportunity(&opp("EURUSD", mid, 0.80), &ctx());
        }
        mid += 0.000011;
        hb.on_tick(&tick("EURUSD", mid, 81), &ctx());
        let sig = hb.on_opportunity(&opp("EURUSD", mid, 0.80), &ctx());
        assert!(
            sig.is_none(),
            "normal heartbeat near average must not force a trade"
        );
    }
}
