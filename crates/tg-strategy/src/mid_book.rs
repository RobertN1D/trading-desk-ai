//! Short per-symbol mid/spread ring used by tick-aware strategies + micro-horizons.

use std::collections::{HashMap, VecDeque};
use tg_core::{Symbol, Tick};

/// ~4+ minutes at 500ms polls — enough for ≤180s micro-horizons, not hours.
const CAP: usize = 512;

/// Vol lookback for σ-adaptive floors.
const VOL_WINDOW_SECS: u32 = 120;
/// A move must exceed ~1.5σ of the window's random-walk scale to count as "directional".
const MOM_Z: f64 = 1.5;

#[derive(Debug, Clone, Default)]
pub struct SymSeries {
    pub mids: VecDeque<f64>,
    pub spreads: VecDeque<f64>,
    pub ts_msc: VecDeque<i64>,
}

impl SymSeries {
    pub fn push(&mut self, mid: f64, spread: f64, ts_msc: i64) {
        self.mids.push_back(mid);
        self.spreads.push_back(spread);
        self.ts_msc.push_back(ts_msc);
        while self.mids.len() > CAP {
            self.mids.pop_front();
            self.spreads.pop_front();
            self.ts_msc.pop_front();
        }
    }

    pub fn len(&self) -> usize {
        self.mids.len()
    }

    pub fn last_mid(&self) -> Option<f64> {
        self.mids.back().copied()
    }

    #[allow(dead_code)]
    pub fn momentum(&self, lookback: usize) -> f64 {
        let n = self.mids.len();
        if n < lookback + 1 {
            return 0.0;
        }
        let now = self.mids[n - 1];
        let prev = self.mids[n - 1 - lookback];
        if prev <= 0.0 {
            0.0
        } else {
            (now - prev) / prev
        }
    }

    /// Momentum over approximately `secs` using exchange timestamps.
    pub fn momentum_secs(&self, secs: u32, now_msc: i64) -> f64 {
        let n = self.mids.len();
        if n < 2 {
            return 0.0;
        }
        let target = now_msc.saturating_sub(secs as i64 * 1000);
        let now = self.mids[n - 1];
        let mut prev = self.mids[0];
        for i in (0..n - 1).rev() {
            if self.ts_msc[i] <= target {
                prev = self.mids[i];
                break;
            }
            prev = self.mids[i];
        }
        if prev <= 0.0 {
            0.0
        } else {
            (now - prev) / prev
        }
    }

    /// Exchange timestamp of the newest sample (anchor for time-window math — immune to
    /// broker-vs-local clock skew, unlike `Utc::now()`).
    pub fn last_ts_msc(&self) -> Option<i64> {
        self.ts_msc.back().copied()
    }

    /// Momentum over the last `secs` seconds anchored at the newest tick.
    pub fn momentum_window(&self, secs: u32) -> f64 {
        match self.last_ts_msc() {
            Some(ts) => self.momentum_secs(secs, ts),
            None => 0.0,
        }
    }

    /// Realized mid-return vol per √second over the last `window_secs` (zero-mean RMS).
    /// Skips repeated-timestamp samples. `None` until ≥ 8 usable returns.
    pub fn sigma_per_sec(&self, window_secs: u32) -> Option<f64> {
        let n = self.mids.len();
        let last_ts = self.last_ts_msc()?;
        let cutoff = last_ts.saturating_sub(window_secs as i64 * 1000);
        let mut sum_r2 = 0.0;
        let mut sum_dt = 0.0;
        let mut used = 0usize;
        for i in (1..n).rev() {
            if self.ts_msc[i - 1] < cutoff {
                break;
            }
            let dt = (self.ts_msc[i] - self.ts_msc[i - 1]) as f64 / 1000.0;
            let prev = self.mids[i - 1];
            if dt <= 0.0 || prev <= 0.0 {
                continue;
            }
            let r = (self.mids[i] - prev) / prev;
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

    /// Smallest non-zero |Δmid|/mid over the last `lookback` samples (≈ half-tick granularity).
    pub fn min_step_frac(&self, lookback: usize) -> f64 {
        let n = self.mids.len();
        let start = n.saturating_sub(lookback.max(2));
        let mut min = f64::MAX;
        for i in (start + 1)..n {
            let d = (self.mids[i] - self.mids[i - 1]).abs();
            if d > f64::EPSILON {
                min = min.min(d);
            }
        }
        let mid = self.last_mid().unwrap_or(0.0);
        if min == f64::MAX || mid <= 0.0 {
            0.0
        } else {
            min / mid
        }
    }

    /// σ-adaptive momentum floor for a `secs` window. `base` (already symbol-scaled) is the
    /// floor when vol is unknown; otherwise `MOM_Z·σ·√secs` clamped to `[0.6, 1.8]×base` so
    /// quiet tape relaxes (but never to zero) and noisy tape tightens. Never below one
    /// observed price step, so single-tick flicker can't qualify as a move.
    pub fn adaptive_mom_floor(&self, base: f64, secs: u32) -> f64 {
        let floor = match self.sigma_per_sec(VOL_WINDOW_SECS) {
            Some(s) => (MOM_Z * s * (secs.max(1) as f64).sqrt()).clamp(base * 0.6, base * 1.8),
            None => base,
        };
        floor.max(self.min_step_frac(120))
    }

    /// Per-second fractional mid vol for adaptive edge budgets (None if tape too thin).
    pub fn realized_vol_frac(&self) -> Option<f64> {
        self.sigma_per_sec(VOL_WINDOW_SECS)
    }

    pub fn range_frac(&self, lookback: usize) -> f64 {
        let n = self.mids.len();
        if n < 2 {
            return 0.0;
        }
        let start = n.saturating_sub(lookback.max(2));
        self.range_from(start, n)
    }

    pub fn range_frac_secs(&self, secs: u32, now_msc: i64) -> f64 {
        let n = self.mids.len();
        if n < 2 {
            return 0.0;
        }
        let target = now_msc.saturating_sub(secs as i64 * 1000);
        let mut start = 0usize;
        for i in (0..n).rev() {
            if self.ts_msc[i] <= target {
                start = i;
                break;
            }
        }
        self.range_from(start, n)
    }

    fn range_from(&self, start: usize, n: usize) -> f64 {
        let mut min = f64::MAX;
        let mut max = f64::MIN;
        for i in start..n {
            let v = self.mids[i];
            min = min.min(v);
            max = max.max(v);
        }
        let mid = self.last_mid().unwrap_or(1.0).max(1e-12);
        (max - min) / mid
    }

    pub fn avg_spread(&self, lookback: usize) -> f64 {
        let n = self.spreads.len();
        if n == 0 {
            return 0.0;
        }
        let start = n.saturating_sub(lookback.max(1));
        let mut sum = 0.0;
        let mut count = 0usize;
        for i in start..n {
            sum += self.spreads[i];
            count += 1;
        }
        if count == 0 {
            0.0
        } else {
            sum / count as f64
        }
    }

    pub fn same_dir_streak(&self) -> i32 {
        let n = self.mids.len();
        if n < 3 {
            return 0;
        }
        let mut streak = 0i32;
        for i in (1..n).rev() {
            let d = self.mids[i] - self.mids[i - 1];
            if d.abs() < f64::EPSILON {
                break;
            }
            let sign = if d > 0.0 { 1 } else { -1 };
            if streak == 0 {
                streak = sign;
            } else if sign == streak.signum() {
                streak += sign;
            } else {
                break;
            }
        }
        streak
    }
}

#[derive(Debug, Default)]
pub struct MidBook {
    inner: HashMap<String, SymSeries>,
}

impl MidBook {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_tick(&mut self, tick: &Tick) {
        let mid = tick.mid();
        if mid <= 0.0 {
            return;
        }
        let ts = tick.ts_exch.timestamp_millis();
        self.inner
            .entry(tick.symbol.as_str().to_string())
            .or_default()
            .push(mid, tick.spread(), ts);
    }

    pub fn get(&self, symbol: &Symbol) -> Option<&SymSeries> {
        self.inner.get(symbol.as_str())
    }
}
