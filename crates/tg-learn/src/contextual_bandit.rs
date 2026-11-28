//! Online L2-regularized logistic contextual predictor for hard fills.
//!
//! Features: [bias, survive_vol, mom_z, spread_pctile, range_pos, cross_agree,
//!            session_hour_sin, session_hour_cos, arm_bayes_wr].
//! Shrinks toward hierarchical Bayes prior when n is small.

use serde::{Deserialize, Serialize};

const L2_LAMBDA: f64 = 0.01;
const LEARNING_RATE: f64 = 0.08;
const MIN_SAMPLES_FOR_PREDICT: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextualPredictor {
    /// Weights: [bias, survive_vol, mom_z, spread_pctile, range_pos, cross_agree, sin_hour, cos_hour, arm_bayes]
    weights: Vec<f64>,
    n_samples: usize,
}

impl Default for ContextualPredictor {
    fn default() -> Self {
        Self::new()
    }
}

impl ContextualPredictor {
    pub fn new() -> Self {
        Self {
            weights: vec![0.0; 9], // 9 features
            n_samples: 0,
        }
    }

    pub fn n_samples(&self) -> usize {
        self.n_samples
    }

    /// Extract feature vector from context.
    fn extract_features(ctx: &PredictorContext) -> Vec<f64> {
        vec![
            1.0,                    // bias
            ctx.survive_vol,
            ctx.mom_z,
            ctx.spread_pctile,
            ctx.range_pos,
            ctx.cross_agree,
            ctx.session_hour_sin,
            ctx.session_hour_cos,
            ctx.arm_bayes_wr,
        ]
    }

    /// Predict probability using logistic function.
    pub fn predict(&self, ctx: &PredictorContext, hierarchical_prior: f64) -> f64 {
        if self.n_samples < MIN_SAMPLES_FOR_PREDICT {
            // Shrink heavily to hierarchical prior when samples are insufficient
            return hierarchical_prior;
        }
        
        let features = Self::extract_features(ctx);
        let logit: f64 = self.weights.iter()
            .zip(features.iter())
            .map(|(w, x)| w * x)
            .sum();
        
        let p_model = 1.0 / (1.0 + (-logit).exp());
        
        // Shrink toward prior based on sample size
        let shrinkage = (self.n_samples as f64 / (self.n_samples as f64 + 10.0)).clamp(0.0, 1.0);
        (shrinkage * p_model + (1.0 - shrinkage) * hierarchical_prior).clamp(0.02, 0.98)
    }

    /// Update weights with one hard fill outcome (1 = win, 0 = loss).
    pub fn update(&mut self, ctx: &PredictorContext, outcome: f64) {
        let features = Self::extract_features(ctx);
        let logit: f64 = self.weights.iter()
            .zip(features.iter())
            .map(|(w, x)| w * x)
            .sum();
        
        let p_pred = 1.0 / (1.0 + (-logit).exp());
        let error = outcome - p_pred;
        
        // Gradient descent with L2 regularization
        for i in 0..self.weights.len() {
            let gradient = error * features[i] - L2_LAMBDA * self.weights[i];
            self.weights[i] += LEARNING_RATE * gradient;
        }
        
        self.n_samples += 1;
    }
}

/// Context for contextual predictor.
#[derive(Debug, Clone)]
pub struct PredictorContext {
    pub survive_vol: f64,
    pub mom_z: f64,
    pub spread_pctile: f64,
    pub range_pos: f64,
    pub cross_agree: f64,
    pub session_hour_sin: f64,
    pub session_hour_cos: f64,
    pub arm_bayes_wr: f64,
}

impl Default for PredictorContext {
    fn default() -> Self {
        Self {
            survive_vol: 0.5,
            mom_z: 0.0,
            spread_pctile: 0.5,
            range_pos: 0.5,
            cross_agree: 0.5,
            session_hour_sin: 0.0,
            session_hour_cos: 1.0,
            arm_bayes_wr: 0.48,
        }
    }
}
