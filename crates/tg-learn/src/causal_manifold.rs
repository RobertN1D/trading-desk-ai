//! Cross-Asset Causal Manifold & Lead-Lag Information Flow.
//!
//! Learns online lagged cross-covariances across the entire multi-asset watchlist
//! (e.g., `.DXA- -> EURUSD`, `XAUUSD -> XAGUSD`, `UKOIL.sp -> USDJPY`) at lags
//! L in {1, 2, 4} polls, projecting a real-time Causal Echo (`predicted_ret`, `echo_z`)
//! for every instrument before the lagging asset finishes repricing.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use tg_core::{Side, Tick};

const MAX_RET_HIST: usize = 96;
const LAGS: &[usize] = &[1, 2, 4];
const MIN_SAMPLES: u64 = 14;
const MIN_ABS_RHO: f64 = 0.28;
const EWMA_ALPHA: f64 = 0.08;

#[derive(Debug, Clone, Default)]
struct LagPairStats {
    n: u64,
    mean_x: f64,
    mean_y: f64,
    var_x: f64,
    var_y: f64,
    cov_xy: f64,
}

impl LagPairStats {
    fn update(&mut self, x_lag: f64, y_now: f64) {
        self.n = self.n.saturating_add(1);
        if self.n == 1 {
            self.mean_x = x_lag;
            self.mean_y = y_now;
            return;
        }
        let a = if self.n < 16 {
            1.0 / self.n as f64
        } else {
            EWMA_ALPHA
        };
        let dx = x_lag - self.mean_x;
        let dy = y_now - self.mean_y;
        self.mean_x += a * dx;
        self.mean_y += a * dy;
        let dx2 = x_lag - self.mean_x;
        let dy2 = y_now - self.mean_y;
        self.var_x = (1.0 - a) * self.var_x + a * dx * dx2;
        self.var_y = (1.0 - a) * self.var_y + a * dy * dy2;
        self.cov_xy = (1.0 - a) * self.cov_xy + a * dx * dy2;
    }

    /// (beta_{y <- x}, rho_{y, x})
    fn beta_rho(&self) -> (f64, f64) {
        if self.n < MIN_SAMPLES || self.var_x <= 1e-18 || self.var_y <= 1e-18 {
            return (0.0, 0.0);
        }
        let denom = (self.var_x * self.var_y).sqrt().max(1e-18);
        let rho = (self.cov_xy / denom).clamp(-0.99, 0.99);
        let beta = (self.cov_xy / self.var_x).clamp(-6.0, 6.0);
        (beta, rho)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CausalEcho {
    pub symbol: String,
    /// Predicted instantaneous return from active leading peers.
    pub predicted_ret: f64,
    /// Normalized echo strength (predicted_ret / target_sigma).
    pub echo_z: f64,
    /// Strongest active leader symbol (if any).
    pub top_leader: String,
    pub top_lag: usize,
    pub top_rho: f64,
    pub active_links: usize,
}

impl Default for CausalEcho {
    fn default() -> Self {
        Self {
            symbol: String::new(),
            predicted_ret: 0.0,
            echo_z: 0.0,
            top_leader: String::new(),
            top_lag: 0,
            top_rho: 0.0,
            active_links: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CausalEdgeView {
    pub leader: String,
    pub follower: String,
    pub lag: usize,
    pub rho: f64,
    pub beta: f64,
    pub samples: u64,
}

#[derive(Debug, Default)]
pub struct CausalManifold {
    last_mid: HashMap<String, f64>,
    rets: HashMap<String, VecDeque<f64>>,
    /// (leader, follower, lag) -> online lagged cross-cov stats
    edges: HashMap<(String, String, usize), LagPairStats>,
    echoes: HashMap<String, CausalEcho>,
}

impl CausalManifold {
    pub fn new() -> Self {
        Self::default()
    }

    /// Update return rings and lagged cross-asset manifold from one synchronized tick poll.
    pub fn on_ticks(&mut self, ticks: &[Tick]) {
        if ticks.is_empty() {
            return;
        }
        let mut step_rets: Vec<(String, f64)> = Vec::with_capacity(ticks.len());
        for t in ticks {
            let sym = t.symbol.as_str().to_string();
            let mid = t.mid();
            if !mid.is_finite() || mid <= 0.0 {
                continue;
            }
            let r = match self.last_mid.get(&sym) {
                Some(&prev) if prev > 1e-12 => (mid - prev) / prev,
                _ => 0.0,
            };
            self.last_mid.insert(sym.clone(), mid);
            let q = self.rets.entry(sym.clone()).or_default();
            q.push_back(r);
            while q.len() > MAX_RET_HIST {
                q.pop_front();
            }
            step_rets.push((sym, r));
        }

        // Update all ordered pairs (leader -> follower) for each lag L.
        let syms: Vec<String> = self.rets.keys().cloned().collect();
        for (follower, r_now) in &step_rets {
            for leader in &syms {
                if leader == follower {
                    continue;
                }
                let Some(l_hist) = self.rets.get(leader) else {
                    continue;
                };
                for &lag in LAGS {
                    if l_hist.len() <= lag {
                        continue;
                    }
                    let x_lag = l_hist[l_hist.len() - 1 - lag];
                    self.edges
                        .entry((leader.clone(), follower.clone(), lag))
                        .or_default()
                        .update(x_lag, *r_now);
                }
            }
        }

        // Project real-time Causal Echo for every symbol in the book.
        self.echoes.clear();
        for target in &syms {
            let mut pred = 0.0;
            let mut weight_sum = 0.0;
            let mut top_leader = String::new();
            let mut top_lag = 0usize;
            let mut top_rho = 0.0f64;
            let mut top_contrib = 0.0f64;
            let mut active = 0usize;

            for leader in &syms {
                if leader == target {
                    continue;
                }
                let Some(l_hist) = self.rets.get(leader) else {
                    continue;
                };
                for &lag in LAGS {
                    let Some(st) = self.edges.get(&(leader.clone(), target.clone(), lag)) else {
                        continue;
                    };
                    let (beta, rho) = st.beta_rho();
                    if rho.abs() < MIN_ABS_RHO {
                        continue;
                    }
                    // Forecast next-poll return using leader's recent return at offset (lag - 1).
                    // For lag=1, leader's JUST-OBSERVED return (back) predicts target's NEXT return!
                    if l_hist.len() < lag {
                        continue;
                    }
                    let x_recent = l_hist[l_hist.len() - lag];
                    let w = rho.abs().powi(2);
                    let contrib = beta * x_recent;
                    pred += w * contrib;
                    weight_sum += w;
                    active += 1;
                    if (w * contrib).abs() > top_contrib {
                        top_contrib = (w * contrib).abs();
                        top_leader = leader.clone();
                        top_lag = lag;
                        top_rho = rho;
                    }
                }
            }

            let predicted_ret = if weight_sum > 1e-9 {
                pred / weight_sum
            } else {
                0.0
            };
            let target_sigma = self
                .rets
                .get(target)
                .and_then(|q| stdev(q))
                .unwrap_or(1.5e-5)
                .max(1e-7);
            let echo_z = (predicted_ret / target_sigma).clamp(-5.0, 5.0);

            self.echoes.insert(
                target.clone(),
                CausalEcho {
                    symbol: target.clone(),
                    predicted_ret,
                    echo_z,
                    top_leader,
                    top_lag,
                    top_rho,
                    active_links: active,
                },
            );
        }
    }

    pub fn echo_for(&self, symbol: &str) -> Option<&CausalEcho> {
        self.echoes.get(symbol)
    }

    /// Soft score multiplier in [0.85, 1.15] — never a hard gate. Needs samples + |z|.
    pub fn alignment_multiplier(&self, symbol: &str, side: Side) -> f64 {
        let Some(echo) = self.echoes.get(symbol) else {
            return 1.0;
        };
        // Require meaningful echo + enough linked evidence before nudging rank.
        if echo.active_links == 0 || echo.echo_z.abs() < 0.55 {
            return 1.0;
        }
        let side_sign = match side {
            Side::Buy => 1.0,
            Side::Sell => -1.0,
        };
        let aligned = echo.echo_z * side_sign;
        if aligned > 0.0 {
            (1.0 + 0.05 * aligned.min(2.5)).clamp(1.0, 1.15)
        } else {
            (1.0 + 0.05 * aligned.max(-2.5)).clamp(0.85, 1.0)
        }
    }

    pub fn top_edges(&self, limit: usize) -> Vec<CausalEdgeView> {
        let mut out: Vec<CausalEdgeView> = self
            .edges
            .iter()
            .filter_map(|((leader, follower, lag), st)| {
                let (beta, rho) = st.beta_rho();
                if rho.abs() < MIN_ABS_RHO {
                    None
                } else {
                    Some(CausalEdgeView {
                        leader: leader.clone(),
                        follower: follower.clone(),
                        lag: *lag,
                        rho,
                        beta,
                        samples: st.n,
                    })
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.rho
                .abs()
                .partial_cmp(&a.rho.abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        out.truncate(limit);
        out
    }

    pub fn all_echoes(&self) -> Vec<CausalEcho> {
        let mut v: Vec<CausalEcho> = self.echoes.values().cloned().collect();
        v.sort_by(|a, b| {
            b.echo_z
                .abs()
                .partial_cmp(&a.echo_z.abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        v
    }
}

fn stdev(q: &VecDeque<f64>) -> Option<f64> {
    if q.len() < 8 {
        return None;
    }
    let n = q.len() as f64;
    let m = q.iter().sum::<f64>() / n;
    let var = q.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0);
    Some(var.max(0.0).sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use tg_core::Symbol;

    #[test]
    fn discovers_lagged_dxy_to_eurusd_causality() {
        let mut cm = CausalManifold::new();
        let mut dxy = 105.0;
        let mut eur = 1.1000;
        let mut prev_dxy_ret = 0.0;

        for i in 0..45 {
            // DXY oscillates; EURUSD reacts 1 poll later with negative beta!
            let dxy_ret = if i % 4 == 0 {
                0.0005
            } else if i % 4 == 2 {
                -0.0005
            } else {
                0.00005 * ((i as f64).sin())
            };
            let eur_ret = -0.8 * prev_dxy_ret;
            dxy *= 1.0 + dxy_ret;
            eur *= 1.0 + eur_ret;
            prev_dxy_ret = dxy_ret;

            let ts = Utc::now();
            cm.on_ticks(&[
                Tick {
                    symbol: Symbol::new(".DXA-"),
                    ts_exch: ts,
                    ts_local: ts,
                    bid: dxy - 0.01,
                    ask: dxy + 0.01,
                },
                Tick {
                    symbol: Symbol::new("EURUSD"),
                    ts_exch: ts,
                    ts_local: ts,
                    bid: eur - 0.00005,
                    ask: eur + 0.00005,
                },
            ]);
        }

        let edges = cm.top_edges(5);
        assert!(!edges.is_empty(), "should discover lagged causal link");
        let e = edges
            .iter()
            .find(|e| e.leader == ".DXA-" && e.follower == "EURUSD" && e.lag == 1)
            .expect("expected .DXA- -> EURUSD lag=1 edge");
        assert!(e.rho < -0.5, "expected negative correlation, got {}", e.rho);

        // Now spike DXY upward and check EURUSD echo predicts downward move (Sell favored).
        dxy *= 1.0012;
        let ts = Utc::now();
        cm.on_ticks(&[
            Tick {
                symbol: Symbol::new(".DXA-"),
                ts_exch: ts,
                ts_local: ts,
                bid: dxy - 0.01,
                ask: dxy + 0.01,
            },
            Tick {
                symbol: Symbol::new("EURUSD"),
                ts_exch: ts,
                ts_local: ts,
                bid: eur - 0.00005,
                ask: eur + 0.00005,
            },
        ]);
        let echo = cm.echo_for("EURUSD").unwrap();
        assert!(echo.echo_z < -0.35, "echo_z={}", echo.echo_z);
        assert!(cm.alignment_multiplier("EURUSD", Side::Sell) > 1.0);
        assert!(cm.alignment_multiplier("EURUSD", Side::Buy) < 1.0);
    }
}
