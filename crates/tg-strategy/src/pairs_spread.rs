//! Statistical arbitrage / pair mean-reversion — trade the rubber band.
//!
//! Uses a rolling OLS hedge ratio β so inverse pairs (EURUSD vs .DXA-) cointegrate
//! instead of double-counting USD moves. Desk opens one leg per signal (book may hold multiple).

use std::collections::VecDeque;

use tg_core::{
    Bar, DeskConfig, Opportunity, Side, Signal, StratCtx, Strategy, StrategyId, Symbol, Tick,
};

use crate::common::{buy_levels, emit, scalp_pad, sell_levels, ScalpParams, SignalDraft};

const WINDOW: usize = 48;
const Z_ENTER: f64 = 1.85;
const MIN_OLS: usize = 20;

struct PairSpec {
    a: &'static str,
    b: &'static str,
    /// Prior sign for β (negative = inverse correlation). Used until OLS warms.
    prior_beta: f64,
}

const PAIRS: &[PairSpec] = &[
    PairSpec {
        a: "EURUSD",
        b: "GBPUSD",
        prior_beta: 1.0,
    },
    PairSpec {
        a: "XAUUSD",
        b: "XAGUSD",
        prior_beta: 1.0,
    },
    PairSpec {
        a: "EURUSD",
        b: ".DXA-",
        prior_beta: -1.0, // inverse: USD strength lifts DXY, sinks EURUSD
    },
];

#[derive(Default)]
struct PairTape {
    /// (log_a, log_b)
    samples: VecDeque<(f64, f64)>,
    /// EWMA of residual for half-life / decay awareness.
    ewma_resid: f64,
    ewma_var: f64,
    beta: f64,
    warmed: bool,
}

impl PairTape {
    fn with_prior(prior: f64) -> Self {
        Self {
            samples: VecDeque::new(),
            ewma_resid: 0.0,
            ewma_var: 0.0,
            beta: prior,
            warmed: false,
        }
    }

    fn push(&mut self, mid_a: f64, mid_b: f64, prior_beta: f64) {
        if mid_a <= 0.0 || mid_b <= 0.0 {
            return;
        }
        self.samples.push_back((mid_a.ln(), mid_b.ln()));
        while self.samples.len() > WINDOW {
            self.samples.pop_front();
        }
        if self.samples.len() >= MIN_OLS {
            if let Some(b) = rolling_ols_beta(&self.samples) {
                // Blend toward OLS; keep prior sign if OLS flips with tiny |β|.
                let blended = 0.72 * b + 0.28 * self.beta;
                self.beta = if blended.abs() < 0.15 {
                    prior_beta.signum() * blended.abs().max(0.15)
                } else {
                    blended
                };
                self.warmed = true;
            }
        } else {
            self.beta = prior_beta;
        }
        let (la, lb) = *self.samples.back().unwrap();
        let resid = la - self.beta * lb;
        if self.ewma_var <= 1e-18 {
            self.ewma_resid = resid;
            self.ewma_var = 1e-8;
        } else {
            let a = 0.12;
            let prev = self.ewma_resid;
            self.ewma_resid = a * resid + (1.0 - a) * prev;
            let d = resid - self.ewma_resid;
            self.ewma_var = a * d * d + (1.0 - a) * self.ewma_var;
        }
    }

    fn zscore(&self) -> Option<f64> {
        let n = self.samples.len();
        if n < 16 {
            return None;
        }
        // Residual series vs current β.
        let resids: Vec<f64> = self
            .samples
            .iter()
            .map(|(la, lb)| la - self.beta * lb)
            .collect();
        let mean = resids.iter().sum::<f64>() / n as f64;
        let var = resids
            .iter()
            .map(|x| {
                let d = x - mean;
                d * d
            })
            .sum::<f64>()
            / (n as f64 - 1.0).max(1.0);
        let sd = var.sqrt().max(1e-10);
        let last = *resids.last()?;
        let z = (last - mean) / sd;
        // Half-life gate: if residual EWMA is already decaying toward 0, require larger |z|.
        let decaying = self.ewma_resid.signum() == last.signum()
            && self.ewma_resid.abs() < last.abs() * 0.85;
        if decaying && z.abs() < Z_ENTER + 0.35 {
            return None;
        }
        Some(z)
    }
}

fn rolling_ols_beta(samples: &VecDeque<(f64, f64)>) -> Option<f64> {
    let n = samples.len() as f64;
    if n < MIN_OLS as f64 {
        return None;
    }
    let mean_x = samples.iter().map(|(_, x)| *x).sum::<f64>() / n;
    let mean_y = samples.iter().map(|(y, _)| *y).sum::<f64>() / n;
    let mut cov = 0.0;
    let mut var_x = 0.0;
    for (y, x) in samples {
        let dx = x - mean_x;
        cov += dx * (y - mean_y);
        var_x += dx * dx;
    }
    if var_x < 1e-14 {
        return None;
    }
    Some(cov / var_x)
}

/// Cross-asset spread mean-reversion (stat-arb idea on the local watchlist).
pub struct PairsSpreadMr {
    id: StrategyId,
    params: ScalpParams,
    last_mid: std::collections::HashMap<String, f64>,
    tapes: Vec<PairTape>,
}

impl PairsSpreadMr {
    pub fn new(symbols: Vec<Symbol>, cfg: &DeskConfig) -> Self {
        let allow: Vec<Symbol> = symbols
            .into_iter()
            .filter(|s| {
                PAIRS
                    .iter()
                    .any(|p| p.a == s.as_str() || p.b == s.as_str())
            })
            .collect();
        Self {
            id: StrategyId::from_name("pairs-spread-mr"),
            params: ScalpParams::from_config(allow, cfg),
            last_mid: std::collections::HashMap::new(),
            tapes: PAIRS
                .iter()
                .map(|p| PairTape::with_prior(p.prior_beta))
                .collect(),
        }
    }

    fn refresh_tapes(&mut self) {
        for (i, spec) in PAIRS.iter().enumerate() {
            let Some(&a) = self.last_mid.get(spec.a) else {
                continue;
            };
            let Some(&b) = self.last_mid.get(spec.b) else {
                continue;
            };
            self.tapes[i].push(a, b, spec.prior_beta);
        }
    }
}

impl Strategy for PairsSpreadMr {
    fn id(&self) -> StrategyId {
        self.id
    }
    fn name(&self) -> &str {
        "pairs-spread-mr"
    }
    fn symbols(&self) -> &[Symbol] {
        &self.params.symbols
    }

    fn on_tick(&mut self, tick: &Tick, _ctx: &StratCtx) -> Option<Signal> {
        let mid = tick.mid();
        if mid > 0.0 {
            self.last_mid
                .insert(tick.symbol.as_str().to_string(), mid);
            self.refresh_tapes();
        }
        None
    }

    fn on_opportunity(&mut self, opp: &Opportunity, ctx: &StratCtx) -> Option<Signal> {
        let sym = opp.symbol.as_str();
        let mut best: Option<(f64, Side)> = None;
        for (i, spec) in PAIRS.iter().enumerate() {
            let on_a = spec.a == sym;
            let on_b = spec.b == sym;
            if !on_a && !on_b {
                continue;
            }
            let Some(z) = self.tapes[i].zscore() else {
                continue;
            };
            if z.abs() < Z_ENTER {
                continue;
            }
            // Residual = log(A) - β·log(B). z>0 ⇒ A rich vs hedged B → fade A / buy B.
            let side = if on_a {
                if z > 0.0 {
                    Side::Sell
                } else {
                    Side::Buy
                }
            } else if z > 0.0 {
                // On B leg: rich A ⇒ buy B (expect B to catch up when β>0;
                // for β<0 the residual already encodes the inverse hedge).
                Side::Buy
            } else {
                Side::Sell
            };
            let score = z.abs() * if self.tapes[i].warmed { 1.0 } else { 0.85 };
            if best.map(|(s, _)| score > s).unwrap_or(true) {
                best = Some((score, side));
            }
        }
        let (zabs, side) = best?;
        let pad = scalp_pad(opp.mid, opp.relative_spread, 0.00038);
        let (entry, sl, tp) = match side {
            Side::Buy => buy_levels(opp.ask, pad),
            Side::Sell => sell_levels(opp.bid, pad),
        };
        let conf = (opp.confidence + (zabs - Z_ENTER) * 0.04).clamp(0.65, 0.99);
        emit(
            &self.params,
            opp,
            SignalDraft {
                strategy_id: self.id,
                strategy_name: "pairs-spread-mr",
                side,
                confidence: conf,
                entry,
                stop_loss: sl,
                take_profit: tp,
                est_secs_to_target: 130.0,
            },
            ctx.portfolio.equity,
        )
    }

    fn on_bar(&mut self, _bar: &Bar, _ctx: &StratCtx) -> Option<Signal> {
        None
    }
}
