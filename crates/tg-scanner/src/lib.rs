//! Opportunity scanner — relative-spread / momentum gate; idle when nothing clears.

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Duration, Utc};
use tg_core::{DeskConfig, Opportunity, OpportunityScanner, UniverseSnapshot};
use uuid::Uuid;

/// Exchange-time window for `Opportunity.momentum_secs` (A1).
const MOM_WINDOW_SECS: i64 = 8;
const MOM_RING_MAX: usize = 48;

pub struct ConfidenceScanner {
    min_confidence: f64,
    min_reward_to_spread: f64,
    /// Prior mid per symbol so we can compute poll-to-poll momentum.
    last_mids: HashMap<String, f64>,
    /// Short mid ring for time-window momentum (ts_exch, mid).
    mid_ring: HashMap<String, VecDeque<(DateTime<Utc>, f64)>>,
}

impl ConfidenceScanner {
    pub fn from_config(cfg: &DeskConfig) -> Self {
        Self {
            min_confidence: cfg.scalp.min_confidence,
            min_reward_to_spread: cfg.scalp.min_reward_to_spread,
            last_mids: HashMap::new(),
            mid_ring: HashMap::new(),
        }
    }
}

/// Realized mid-return vol per √second over the scanner ring. Needs ≥8 usable returns.
fn sigma_per_sec_from_ring(ring: &VecDeque<(DateTime<Utc>, f64)>) -> Option<f64> {
    if ring.len() < 9 {
        return None;
    }
    let mut sum_r2 = 0.0;
    let mut sum_dt = 0.0;
    let mut used = 0usize;
    for i in 1..ring.len() {
        let (t0, p0) = ring[i - 1];
        let (t1, p1) = ring[i];
        let dt = (t1 - t0).num_milliseconds() as f64 / 1000.0;
        if dt <= 0.0 || p0 <= 0.0 {
            continue;
        }
        let r = (p1 - p0) / p0;
        sum_r2 += r * r;
        sum_dt += dt;
        used += 1;
    }
    if used < 8 || sum_dt <= 0.0 {
        None
    } else {
        Some((sum_r2 / sum_dt).sqrt())
    }
}

impl OpportunityScanner for ConfidenceScanner {
    /// Stateless trait entry — clones warm mid rings so a one-shot `scan` does not
    /// wipe A1 time-window / σ state (engine still prefers `scan_stateful`).
    fn scan(&self, snapshot: &UniverseSnapshot) -> Vec<Opportunity> {
        let mut tmp = ConfidenceScanner {
            min_confidence: self.min_confidence,
            min_reward_to_spread: self.min_reward_to_spread,
            last_mids: self.last_mids.clone(),
            mid_ring: self.mid_ring.clone(),
        };
        tmp.scan_stateful(snapshot)
    }
}

impl ConfidenceScanner {
    /// Stateful scan: relative spread + momentum. Updates last mids / ring.
    pub fn scan_stateful(&mut self, snapshot: &UniverseSnapshot) -> Vec<Opportunity> {
        let now = Utc::now();
        let mut out = Vec::new();

        for tick in &snapshot.ticks {
            let mid = tick.mid();
            if mid <= 0.0 {
                continue;
            }
            let spread = tick.spread();
            let rel_spread = spread / mid;
            let rel_ceiling = (0.00035 / self.min_reward_to_spread.max(0.5)).clamp(0.00005, 0.002);
            let spread_score = (rel_ceiling / rel_spread.max(1e-12)).clamp(0.0, 1.0);

            let key = tick.symbol.as_str().to_string();
            let momentum = match self.last_mids.get(&key) {
                Some(&prev) if prev > 0.0 => (mid - prev) / prev,
                _ => 0.0,
            };
            self.last_mids.insert(key.clone(), mid);

            let ring = self.mid_ring.entry(key).or_default();
            ring.push_back((tick.ts_exch, mid));
            while ring.len() > MOM_RING_MAX {
                ring.pop_front();
            }
            let cutoff = tick.ts_exch - Duration::seconds(MOM_WINDOW_SECS);
            while ring.front().map(|(t, _)| *t < cutoff).unwrap_or(false) {
                ring.pop_front();
            }
            let momentum_secs = if let Some(&(ts0, mid0)) = ring.front() {
                if mid0 > 0.0 && (tick.ts_exch - ts0).num_milliseconds() >= 400 {
                    (mid - mid0) / mid0
                } else {
                    0.0
                }
            } else {
                0.0
            };

            // A1: σ from the same exchange-time ring strategies use — never invent quiet σ.
            let sigma_per_sec = sigma_per_sec_from_ring(ring);

            let mom_for_conf = if momentum_secs.abs() > momentum.abs() {
                momentum_secs
            } else {
                momentum
            };
            let mom_boost = (mom_for_conf.abs() * 8_000.0).clamp(0.0, 0.08);
            // Flat tape + tight spread must not mint ~0.92 confidence. Cap spread-only
            // contribution; require non-trivial momentum or σ for high confidence.
            let flat_tape = mom_for_conf.abs() < 2e-6
                && sigma_per_sec.map(|s| s < 1e-6).unwrap_or(true);
            let spread_contrib = if flat_tape {
                0.40 * spread_score * 0.35
            } else {
                0.40 * spread_score
            };
            let confidence = (0.52 + spread_contrib + mom_boost).clamp(0.0, 0.99);
            if confidence < self.min_confidence {
                continue;
            }
            if flat_tape && confidence < 0.70 {
                continue;
            }

            let score = confidence
                * (0.55 + 0.45 * spread_score)
                * (1.0 / (1.0 + rel_spread * 4_000.0));

            out.push(Opportunity {
                id: Uuid::now_v7(),
                symbol: tick.symbol.clone(),
                score,
                confidence,
                bid: tick.bid,
                ask: tick.ask,
                mid,
                relative_spread: rel_spread,
                momentum,
                momentum_secs,
                sigma_per_sec,
                reasons: vec![
                    "rel_spread_ok".into(),
                    format!("confidence={confidence:.3}"),
                    format!("rel_spread={rel_spread:.6}"),
                    format!("momentum={momentum:.6}"),
                    format!("momentum_secs={momentum_secs:.6}"),
                    match sigma_per_sec {
                        Some(s) => format!("sigma_per_sec={s:.8}"),
                        None => "sigma_per_sec=na".into(),
                    },
                ],
                expires_at: now + Duration::seconds(30),
            });
        }

        out.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        tracing::debug!(n = out.len(), "scanner opportunities");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use tg_core::{Symbol, Tick, UniverseSnapshot};

    fn tick(sym: &str, bid: f64, ask: f64) -> Tick {
        let now = Utc::now();
        Tick {
            symbol: Symbol::new(sym),
            ts_exch: now,
            ts_local: now,
            bid,
            ask,
        }
    }

    #[test]
    fn relative_spread_accepts_fx_and_metals() {
        let cfg = DeskConfig::default();
        let mut scanner = ConfidenceScanner::from_config(&cfg);
        let snap = UniverseSnapshot {
            ticks: vec![
                tick("EURUSD", 1.1000, 1.1001),
                tick("XAUUSD", 2650.0, 2650.15),
                tick("GBPUSD", 1.2500, 1.2501),
            ],
            bars: Vec::new(),
        };
        // Warm ring
        let _ = scanner.scan_stateful(&snap);
        let opps = scanner.scan_stateful(&snap);
        assert!(!opps.is_empty());
        assert!(opps.iter().all(|o| o.confidence >= cfg.scalp.min_confidence));
    }

    #[test]
    fn wide_relative_spread_is_rejected() {
        let cfg = DeskConfig::default();
        let mut scanner = ConfidenceScanner::from_config(&cfg);
        let snap = UniverseSnapshot {
            ticks: vec![tick("EURUSD", 1.10, 1.12)],
            bars: Vec::new(),
        };
        let opps = scanner.scan_stateful(&snap);
        assert!(opps.is_empty());
    }
}
