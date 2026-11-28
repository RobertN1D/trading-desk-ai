//! Allocator — continuous multi-strategy rank → **best-of-best only**; lot ≤ 0.01.

use tg_core::{
    Allocator, CapitalState, DeskConfig, OrderIntent, ScoredSignal, Signal, StrategyLedger,
};

pub struct EdgeAllocator {
    min_confidence: f64,
    min_hold_seconds: u64,
    max_hold_seconds: u64,
    min_reward_risk: f64,
    max_lot_size: f64,
    pick_best_of_best: bool,
}

impl EdgeAllocator {
    pub fn from_config(cfg: &DeskConfig) -> Self {
        Self {
            min_confidence: cfg.scalp.min_confidence,
            min_hold_seconds: cfg.scalp.min_hold_seconds,
            max_hold_seconds: cfg.scalp.max_hold_seconds.max(cfg.scalp.min_hold_seconds),
            min_reward_risk: cfg.scalp.min_reward_risk,
            max_lot_size: cfg.scalp.max_lot_size.min(0.01).max(0.0),
            pick_best_of_best: cfg.scalp.pick_best_of_best,
        }
    }
}

impl Allocator for EdgeAllocator {
    /// **Demoted (H1b):** engine ranking is owned by `AdaptiveBrain::rank_signals`.
    /// This path remains for trait compatibility / tests only — do not use it to
    /// open shadow slots in the live engine loop.
    fn score(&self, signals: &[Signal], perf: &StrategyLedger) -> Vec<ScoredSignal> {
        let wr = perf.win_rate();
        let exp = perf.expectancy;
        let mut scored: Vec<ScoredSignal> = signals
            .iter()
            .filter(|s| s.confidence >= self.min_confidence)
            .filter(|s| s.reward_risk >= self.min_reward_risk)
            .map(|s| {
                // Highest confidence + fastest path to ~$2 (speed factor).
                let speed = if s.est_secs_to_target <= 0.0 {
                    0.0
                } else {
                    (1.0 / (1.0 + s.est_secs_to_target / 60.0)).clamp(0.0, 1.0)
                };
                let score = s.confidence * 0.55
                    + speed * 0.30
                    + wr * 0.10
                    + exp.max(0.0).min(1.0) * 0.05;
                ScoredSignal {
                    signal: s.clone(),
                    score,
                }
            })
            .collect();
        scored.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        if self.pick_best_of_best {
            // Global winner only — skip everything else (no spray-and-pray).
            scored.truncate(1);
        } else {
            // Fallback: one net intent per symbol.
            let mut seen = std::collections::HashSet::new();
            scored.retain(|s| seen.insert(s.signal.symbol.as_str().to_string()));
        }
        scored
    }

    fn allocate(&self, scored: &[ScoredSignal], capital: CapitalState) -> Vec<OrderIntent> {
        let mut intents = Vec::new();
        let lot = self.max_lot_size; // hard-capped at construction
        // Fill free slots from the ranked list (pick_best_of_best only affects score()).
        let limit = capital.free_slots;
        for (i, s) in scored.iter().enumerate() {
            if i >= limit {
                break;
            }
            intents.push(OrderIntent {
                signal_id: s.signal.id,
                strategy_id: s.signal.strategy_id,
                symbol: s.signal.symbol.clone(),
                side: s.signal.side,
                qty: lot,
                entry: s.signal.entry,
                stop_loss: s.signal.stop_loss,
                take_profit: s.signal.take_profit,
                min_hold_seconds: self.min_hold_seconds,
                max_hold_seconds: self.max_hold_seconds,
                confidence: s.signal.confidence,
                reward_risk: s.signal.reward_risk,
                target_profit_usd: s.signal.target_profit_usd,
                max_loss_usd: s.signal.max_loss_usd,
            });
        }
        tracing::debug!(
            n = intents.len(),
            lot,
            best_of_best = self.pick_best_of_best,
            "allocated intents"
        );
        intents
    }
}
