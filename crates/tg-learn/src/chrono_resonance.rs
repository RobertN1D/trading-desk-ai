//! Chrono-Holographic Phase-Space & Microstructure Physics Engine.
//!
//! Models each symbol's tick tape as a multi-scale wavefield across the
//! micro-horizon spectrum (5s..180s), extracting:
//! - Multi-scale Phase Coherence (`coherence` in [-1, 1]) & Curvature (`curvature`)
//! - Local Roughness / Micro-Hurst Exponent (`hurst` via multi-lag Variance Ratio)
//! - Self-Exciting Hawkes Arrival Intensity (`hawkes_ratio`)
//! - Tick-Rule Flow Toxicity (`toxicity` in [0, 1])
//! - Martingale Trap detection (avoid paying spread in pure Brownian noise)

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use tg_core::{Side, Tick};

const MAX_TICKS: usize = 512;
const FAST_SCALES_SECS: &[u32] = &[5, 10, 15, 30];
const SLOW_SCALES_SECS: &[u32] = &[45, 60, 90, 120, 180];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResonanceState {
    pub symbol: String,
    pub sample_count: usize,
    /// Multi-scale phase alignment between fast (<=30s) and slow (>=45s) waves in [-1, 1].
    pub coherence: f64,
    /// Fast minus slow normalized z-momentum (positive = accelerating, negative = exhausting).
    pub curvature: f64,
    /// Multi-lag Variance-Ratio Hurst exponent estimate in [0.18, 0.85]. 0.5 = random walk.
    pub hurst: f64,
    /// Hawkes self-exciting tick arrival intensity relative to baseline (>1.0 = active burst).
    pub hawkes_ratio: f64,
    /// Tick-rule flow toxicity * spread expansion in [0, 1]. High = adverse selection risk.
    pub toxicity: f64,
    /// Fast normalized momentum z-score (used for directional alignment checks).
    pub fast_z: f64,
    /// True when tape looks like a featureless Brownian martingale (don't pay spread).
    pub martingale_trap: bool,
}

impl Default for ResonanceState {
    fn default() -> Self {
        Self {
            symbol: String::new(),
            sample_count: 0,
            coherence: 0.0,
            curvature: 0.0,
            hurst: 0.50,
            hawkes_ratio: 1.0,
            toxicity: 0.0,
            fast_z: 0.0,
            martingale_trap: false,
        }
    }
}

impl ResonanceState {
    /// Multiplicative score modulation for a candidate signal's family and side.
    /// Returns a bounded multiplier in [0.65, 1.35].
    pub fn resonance_multiplier(&self, is_momentum: bool, is_mean_revert: bool, side: Side) -> f64 {
        if self.sample_count < 16 {
            return 1.0;
        }
        let mut mult = 1.0;

        // Martingale coin-flip zone: gently penalize paying spread for random noise.
        if self.martingale_trap {
            mult *= 0.84;
        }

        // Toxicity penalty when spread expands on one-sided bursts (adverse selection).
        if self.toxicity > 0.65 {
            let excess = (self.toxicity - 0.65) / 0.35;
            mult *= 1.0 - 0.18 * excess.clamp(0.0, 1.0);
        }

        let side_sign = match side {
            Side::Buy => 1.0,
            Side::Sell => -1.0,
        };
        let aligned_fast = self.fast_z * side_sign;

        if is_momentum {
            // Super-diffusive persistence + constructive multi-scale interference + Hawkes burst.
            if self.hurst > 0.54 {
                mult *= 1.0 + ((self.hurst - 0.54) * 1.4).clamp(0.0, 0.18);
            } else if self.hurst < 0.45 {
                mult *= 1.0 - ((0.45 - self.hurst) * 1.3).clamp(0.0, 0.18);
            }
            if self.coherence > 0.30 && aligned_fast > 0.0 {
                mult *= 1.0 + (self.coherence * 0.14).clamp(0.0, 0.14);
            } else if self.coherence < -0.25 {
                mult *= 0.90;
            }
            if self.hawkes_ratio > 1.25 && self.toxicity < 0.55 && aligned_fast > 0.0 {
                mult *= 1.0 + ((self.hawkes_ratio - 1.25) * 0.08).clamp(0.0, 0.10);
            }
        } else if is_mean_revert {
            // Anti-persistent roughness + fast extension against slow anchor = spring tension.
            if self.hurst < 0.47 {
                mult *= 1.0 + ((0.47 - self.hurst) * 1.5).clamp(0.0, 0.20);
            } else if self.hurst > 0.60 && self.coherence > 0.55 {
                // Don't step in front of a strongly persistent laminar breakout.
                mult *= 0.76;
            }
            // Mean-revert fades fast_z, so aligned_fast < 0 means fading an overextension.
            if self.coherence < -0.15 && aligned_fast < -0.4 {
                mult *= 1.10;
            }
        }

        mult.clamp(0.65, 1.35)
    }
}

#[derive(Debug, Clone)]
struct Sample {
    ts_msc: i64,
    mid: f64,
    spread: f64,
}

#[derive(Debug, Clone)]
struct SymbolPhysics {
    samples: VecDeque<Sample>,
    hawkes_lambda: f64,
    hawkes_baseline: f64,
    ewma_spread: f64,
    ewma_hurst: f64,
    last_ts_msc: i64,
    last_state: ResonanceState,
}

impl Default for SymbolPhysics {
    fn default() -> Self {
        Self {
            samples: VecDeque::with_capacity(MAX_TICKS),
            hawkes_lambda: 1.0,
            hawkes_baseline: 1.0,
            ewma_spread: 0.0,
            ewma_hurst: 0.50,
            last_ts_msc: 0,
            last_state: ResonanceState::default(),
        }
    }
}

impl SymbolPhysics {
    fn push(&mut self, sym: &str, tick: &Tick) {
        let mid = tick.mid();
        if !mid.is_finite() || mid <= 0.0 {
            return;
        }
        let spread = tick.spread();
        let ts_msc = tick.ts_exch.timestamp_millis();

        let prev_mid = self.samples.back().map(|s| s.mid).unwrap_or(mid);
        let dt_secs = if self.last_ts_msc > 0 {
            ((ts_msc - self.last_ts_msc).max(50) as f64) / 1000.0
        } else {
            0.5
        };

        // Hawkes intensity decay + self-excitation on genuine price tick.
        let decay = (-0.18 * dt_secs).exp();
        let moved = (mid - prev_mid).abs() > f64::EPSILON;
        let excite = if moved { 0.42 } else { 0.0 };
        self.hawkes_lambda = (0.35 + (self.hawkes_lambda - 0.35) * decay + excite).clamp(0.2, 8.0);
        self.hawkes_baseline = 0.97 * self.hawkes_baseline + 0.03 * self.hawkes_lambda;

        if self.ewma_spread <= 0.0 {
            self.ewma_spread = spread;
        } else {
            self.ewma_spread = 0.94 * self.ewma_spread + 0.06 * spread;
        }

        self.last_ts_msc = ts_msc;
        self.samples.push_back(Sample {
            ts_msc,
            mid,
            spread,
        });
        while self.samples.len() > MAX_TICKS {
            self.samples.pop_front();
        }
        self.recompute(sym);
    }

    fn ret_over_secs(&self, secs: u32, now_msc: i64) -> f64 {
        let n = self.samples.len();
        if n < 2 {
            return 0.0;
        }
        let target = now_msc.saturating_sub(secs as i64 * 1000);
        let now_mid = self.samples[n - 1].mid;
        let mut prev_mid = self.samples[0].mid;
        for i in (0..n - 1).rev() {
            prev_mid = self.samples[i].mid;
            if self.samples[i].ts_msc <= target {
                break;
            }
        }
        if prev_mid <= 1e-12 {
            0.0
        } else {
            (now_mid - prev_mid) / prev_mid
        }
    }

    fn sigma_per_sec(&self) -> Option<f64> {
        let n = self.samples.len();
        if n < 10 {
            return None;
        }
        let last_ts = self.samples[n - 1].ts_msc;
        let cutoff = last_ts.saturating_sub(120_000);
        let mut sum_r2 = 0.0;
        let mut sum_dt = 0.0;
        let mut used = 0usize;
        for i in (1..n).rev() {
            if self.samples[i - 1].ts_msc < cutoff {
                break;
            }
            let dt = (self.samples[i].ts_msc - self.samples[i - 1].ts_msc) as f64 / 1000.0;
            let prev = self.samples[i - 1].mid;
            if dt <= 0.0 || prev <= 1e-12 {
                continue;
            }
            let r = (self.samples[i].mid - prev) / prev;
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

    fn estimate_hurst(&self) -> f64 {
        let n = self.samples.len();
        if n < 28 {
            return self.ewma_hurst;
        }
        let take = n.min(128);
        let start = n - take;
        let mut rets = Vec::with_capacity(take - 1);
        for i in (start + 1)..n {
            let p0 = self.samples[i - 1].mid;
            let p1 = self.samples[i].mid;
            if p0 > 1e-12 {
                rets.push((p1 - p0) / p0);
            }
        }
        if rets.len() < 24 {
            return self.ewma_hurst;
        }
        let var1 = variance(&rets);
        if var1 <= 1e-20 {
            return self.ewma_hurst;
        }
        let mut h_sum = 0.0;
        let mut h_n = 0.0;
        for q in [2usize, 4, 8] {
            if rets.len() < q * 3 {
                continue;
            }
            let mut q_rets = Vec::with_capacity(rets.len() / q);
            for chunk in rets.chunks_exact(q) {
                q_rets.push(chunk.iter().sum::<f64>());
            }
            let var_q = variance(&q_rets);
            if var_q > 1e-22 {
                let vr = (var_q / (q as f64 * var1)).clamp(0.15, 6.0);
                let h_q = 0.5 + 0.5 * vr.ln() / (q as f64).ln();
                h_sum += h_q.clamp(0.18, 0.85);
                h_n += 1.0;
            }
        }
        if h_n > 0.0 {
            (h_sum / h_n).clamp(0.18, 0.85)
        } else {
            self.ewma_hurst
        }
    }

    fn compute_toxicity(&self) -> f64 {
        let n = self.samples.len();
        if n < 10 {
            return 0.0;
        }
        let start = n.saturating_sub(24);
        let base_spr = self.ewma_spread.max(1e-12);
        let mut signed_flow = 0.0;
        let mut abs_flow = 0.0;
        for i in (start + 1)..n {
            let d = self.samples[i].mid - self.samples[i - 1].mid;
            if d.abs() <= f64::EPSILON {
                continue;
            }
            let spr_w = (self.samples[i].spread / base_spr).clamp(0.5, 3.0);
            signed_flow += d.signum() * spr_w;
            abs_flow += spr_w;
        }
        if abs_flow <= 1e-9 {
            return 0.0;
        }
        let imbalance = (signed_flow.abs() / abs_flow).clamp(0.0, 1.0);
        let cur_spr = self.samples[n - 1].spread;
        let spr_ratio = (cur_spr / base_spr).clamp(0.5, 3.0);
        let spr_stress = ((spr_ratio - 1.0) / 1.5).clamp(0.0, 1.0);
        (0.65 * imbalance + 0.35 * spr_stress).clamp(0.0, 1.0)
    }

    fn recompute(&mut self, sym: &str) {
        let n = self.samples.len();
        if n < 8 {
            self.last_state = ResonanceState {
                symbol: sym.to_string(),
                sample_count: n,
                ..ResonanceState::default()
            };
            return;
        }
        let now_msc = self.samples[n - 1].ts_msc;
        let sigma = self.sigma_per_sec().unwrap_or(1.2e-5).max(1e-7);

        let mut fast_zs = Vec::with_capacity(FAST_SCALES_SECS.len());
        for &tau in FAST_SCALES_SECS {
            let r = self.ret_over_secs(tau, now_msc);
            fast_zs.push((r / (sigma * (tau as f64).sqrt())).clamp(-5.0, 5.0));
        }
        let mut slow_zs = Vec::with_capacity(SLOW_SCALES_SECS.len());
        for &tau in SLOW_SCALES_SECS {
            let r = self.ret_over_secs(tau, now_msc);
            slow_zs.push((r / (sigma * (tau as f64).sqrt())).clamp(-5.0, 5.0));
        }

        let fast_mean = fast_zs.iter().sum::<f64>() / fast_zs.len() as f64;
        let slow_mean = slow_zs.iter().sum::<f64>() / slow_zs.len() as f64;

        // Scale coherence: signed agreement and normalized inner alignment between fast & slow.
        let mut all = fast_zs.clone();
        all.extend_from_slice(&slow_zs);
        let active: Vec<f64> = all.iter().copied().filter(|z| z.abs() > 0.15).collect();
        let consensus = if active.is_empty() {
            0.0
        } else {
            let pos = active.iter().filter(|&&z| z > 0.0).count() as f64;
            let neg = active.iter().filter(|&&z| z < 0.0).count() as f64;
            (pos - neg) / active.len() as f64
        };
        let fast_slow_align = if fast_mean.abs() < 0.1 || slow_mean.abs() < 0.1 {
            0.0
        } else if fast_mean.signum() == slow_mean.signum() {
            (fast_mean.abs().min(slow_mean.abs()) / fast_mean.abs().max(slow_mean.abs()))
                .clamp(0.0, 1.0)
        } else {
            -(fast_mean.abs().min(slow_mean.abs()) / fast_mean.abs().max(slow_mean.abs()))
                .clamp(0.0, 1.0)
        };
        let coherence = (0.55 * fast_slow_align + 0.45 * consensus.abs() * fast_slow_align.signum())
            .clamp(-1.0, 1.0);
        let curvature = (fast_mean - slow_mean).clamp(-5.0, 5.0);

        let raw_h = self.estimate_hurst();
        self.ewma_hurst = 0.85 * self.ewma_hurst + 0.15 * raw_h;
        let hurst = self.ewma_hurst;

        let hawkes_ratio = (self.hawkes_lambda / self.hawkes_baseline.max(0.25)).clamp(0.25, 5.0);
        let toxicity = self.compute_toxicity();
        let martingale_trap = n >= 24
            && (hurst - 0.50).abs() < 0.035
            && coherence.abs() < 0.25
            && hawkes_ratio < 1.15;

        self.last_state = ResonanceState {
            symbol: sym.to_string(),
            sample_count: n,
            coherence,
            curvature,
            hurst,
            hawkes_ratio,
            toxicity,
            fast_z: fast_mean,
            martingale_trap,
        };
    }
}

fn variance(xs: &[f64]) -> f64 {
    if xs.len() < 2 {
        return 0.0;
    }
    let m = xs.iter().sum::<f64>() / xs.len() as f64;
    xs.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (xs.len() as f64 - 1.0)
}

/// Multi-symbol Chrono-Holographic Phase-Space tracker.
#[derive(Debug, Default)]
pub struct ChronoResonanceEngine {
    by_sym: HashMap<String, SymbolPhysics>,
}

impl ChronoResonanceEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_ticks(&mut self, ticks: &[Tick]) {
        for t in ticks {
            let sym = t.symbol.as_str();
            self.by_sym
                .entry(sym.to_string())
                .or_default()
                .push(sym, t);
        }
    }

    pub fn state_for(&self, symbol: &str) -> Option<&ResonanceState> {
        self.by_sym.get(symbol).map(|p| &p.last_state)
    }

    pub fn all_states(&self) -> Vec<ResonanceState> {
        let mut v: Vec<ResonanceState> = self.by_sym.values().map(|p| p.last_state.clone()).collect();
        v.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use tg_core::Symbol;

    #[test]
    fn persistent_trend_drives_hurst_above_half_and_positive_coherence() {
        let mut eng = ChronoResonanceEngine::new();
        let sym = Symbol::new("EURUSD");
        let base = Utc::now();
        let mut mid = 1.1000;
        // Stronger monotonic drift — tiny steps + spread noise made Hurst flake <0.52.
        for i in 0..120 {
            mid += 0.00012;
            let ts = base + chrono::Duration::milliseconds(i * 1000);
            eng.on_ticks(&[Tick {
                symbol: sym.clone(),
                ts_exch: ts,
                ts_local: ts,
                bid: mid - 0.00002,
                ask: mid + 0.00002,
            }]);
        }
        let st = eng.state_for("EURUSD").unwrap();
        assert!(st.hurst > 0.52, "expected persistent hurst > 0.52, got {}", st.hurst);
        assert!(st.coherence > 0.3, "expected positive coherence, got {}", st.coherence);
        assert!(st.resonance_multiplier(true, false, Side::Buy) > 1.0);
        assert!(st.resonance_multiplier(false, true, Side::Sell) < 1.0);
    }

    #[test]
    fn alternating_chop_drives_hurst_below_half_and_favors_fade() {
        let mut eng = ChronoResonanceEngine::new();
        let sym = Symbol::new("XAUUSD");
        let base = Utc::now();
        let mut mid = 2650.0;
        for i in 0..90 {
            mid += if i % 2 == 0 { 0.35 } else { -0.34 };
            let ts = base + chrono::Duration::milliseconds(i * 1000);
            eng.on_ticks(&[Tick {
                symbol: sym.clone(),
                ts_exch: ts,
                ts_local: ts,
                bid: mid - 0.12,
                ask: mid + 0.12,
            }]);
        }
        let st = eng.state_for("XAUUSD").unwrap();
        assert!(st.hurst < 0.49, "expected anti-persistent hurst < 0.49, got {}", st.hurst);
        assert!(st.resonance_multiplier(false, true, Side::Sell) >= 1.0);
    }
}
