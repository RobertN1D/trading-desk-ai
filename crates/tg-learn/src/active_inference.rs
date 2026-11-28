//! Active Inference Free-Energy Governor, BOCPD Change-Point Detection,
//! and Conformal / Beta Credal Uncertainty Bounds.
//!
//! Goes beyond point estimates by separating:
//! - Epistemic uncertainty (Beta credible lower bound `beta_lcb`) for entry gates
//! - Online Bayesian Change-Point Detection (`ChangePointMonitor`) for instant
//!   regime-shift plasticity spikes + epigenetic fast-weight resets
//! - Variational Free Energy (`free_energy = complexity - accuracy`)

use serde::{Deserialize, Serialize};

/// Online Bayesian Change-Point Detector (lightweight hazard vs surprise accumulator).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangePointMonitor {
    /// Current posterior probability of a structural break in the last few trades.
    pub cp_prob: f64,
    /// Estimated trades since last change-point.
    pub run_length: u64,
    /// Rolling Variational Free Energy (KL complexity + prediction surprise).
    pub free_energy: f64,
    /// Total detected structural breaks.
    pub total_breaks: u64,
    /// Running EWMA of log-loss (accuracy proxy).
    ewma_nll: f64,
}

impl Default for ChangePointMonitor {
    fn default() -> Self {
        Self {
            cp_prob: 0.05,
            run_length: 0,
            free_energy: 0.35,
            total_breaks: 0,
            ewma_nll: 0.69,
        }
    }
}

impl ChangePointMonitor {
    /// Observe one hard close (`p_hat` predicted win prob, `win` outcome, `net_pnl`).
    /// Returns `true` when a regime change-point fires (`cp_prob >= 0.58`).
    pub fn observe_hard_close(&mut self, p_hat: f64, win: bool, net_pnl: f64) -> bool {
        let p = p_hat.clamp(0.03, 0.97);
        let y = if win { 1.0 } else { 0.0 };
        let nll = -(y * p.ln() + (1.0 - y) * (1.0 - p).ln());
        let expected_nll = -(p * p.ln() + (1.0 - p) * (1.0 - p).ln());
        let surprise = (nll - expected_nll).max(0.0);

        self.ewma_nll = 0.80 * self.ewma_nll + 0.20 * nll;

        // Hazard rate h = 1/40 base, rises with surprise & negative high-conf shocks.
        let shock = if !win && p >= 0.72 {
            (p - 0.50) * 1.4 + (-net_pnl).max(0.0) * 0.15
        } else {
            0.0
        };
        let evidence_break = (0.18 * surprise + 0.35 * shock).clamp(0.0, 0.90);
        let hazard = 0.03;

        let raw_cp = (1.0 - hazard) * (0.45 * self.cp_prob + 0.55 * evidence_break) + hazard;
        self.cp_prob = raw_cp.clamp(0.02, 0.96);

        // Variational Free Energy ≈ empirical NLL + KL divergence against neutral Beta(2,2) prior.
        let kl = kl_bernoulli(p, 0.50);
        self.free_energy = (0.75 * self.free_energy + 0.25 * (nll + 0.35 * kl)).clamp(0.05, 4.0);

        if self.cp_prob >= 0.58 {
            self.run_length = 0;
            self.total_breaks = self.total_breaks.saturating_add(1);
            // Decay cp_prob slightly after firing so it doesn't latch permanently.
            self.cp_prob *= 0.65;
            true
        } else {
            self.run_length = self.run_length.saturating_add(1);
            false
        }
    }
}

/// KL(Bernoulli(q) || Bernoulli(p)) in nats.
pub fn kl_bernoulli(q: f64, p: f64) -> f64 {
    let q = q.clamp(1e-4, 1.0 - 1e-4);
    let p = p.clamp(1e-4, 1.0 - 1e-4);
    q * (q / p).ln() + (1.0 - q) * ((1.0 - q) / (1.0 - p)).ln()
}

/// Beta posterior lower credible bound (`mu - z * sigma` with Wilson floor).
/// Prevents thin or noisy cells from hallucinating high p̂ in entry gates.
pub fn beta_lower_credible_bound(
    wins: u64,
    trades: u64,
    prior_alpha: f64,
    prior_beta: f64,
    z: f64,
) -> f64 {
    let a = prior_alpha.max(0.5) + wins as f64;
    let b = prior_beta.max(0.5) + (trades.saturating_sub(wins)) as f64;
    let n = a + b;
    let mu = a / n;
    let sd = (mu * (1.0 - mu) / (n + 1.0)).sqrt();
    (mu - z.max(0.0) * sd).clamp(0.02, 0.98)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_conf_shock_triggers_change_point() {
        let mut cp = ChangePointMonitor::default();
        let mut fired = false;
        for _ in 0..4 {
            if cp.observe_hard_close(0.90, false, -2.5) {
                fired = true;
            }
        }
        assert!(fired, "repeated high-conf losses should fire BOCPD break");
        assert!(cp.total_breaks >= 1);
        assert!(cp.free_energy > 0.5);
    }

    #[test]
    fn beta_lcb_grows_with_sample_at_same_win_rate() {
        let small = beta_lower_credible_bound(3, 4, 2.0, 2.0, 1.28);
        let large = beta_lower_credible_bound(30, 40, 2.0, 2.0, 1.28);
        assert!(large > small, "more evidence should raise LCB: {small} vs {large}");
    }
}
