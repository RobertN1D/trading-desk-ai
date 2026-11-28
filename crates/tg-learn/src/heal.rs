//! Self-heal / self-improve loop — hard-fill evidence only.
//!
//! Detects stuck states (meta-label freeze, calib rot, symbol death spirals,
//! exit-regime mismatch) and applies bounded corrections the organism can
//! survive without a human restart.

use serde::{Deserialize, Serialize};

/// Live exit knobs the exec layer reads each cycle (brain-owned, hard-tuned).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExitPolicyHints {
    pub stale_floor_secs: u64,
    pub stale_survive_max: f64,
    pub metal_cut_wait: u64,
    pub metal_noise_floor: f64,
    pub fx_cut_wait: u64,
    pub fx_noise_floor: f64,
}

impl Default for ExitPolicyHints {
    fn default() -> Self {
        Self {
            stale_floor_secs: 180,
            stale_survive_max: 0.42,
            metal_cut_wait: 22,
            metal_noise_floor: 0.85,
            fx_cut_wait: 12,
            fx_noise_floor: 0.65,
        }
    }
}

/// Compact hard close for rolling heal stats.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardCloseFact {
    pub strategy: String,
    pub symbol: String,
    pub pnl: f64,
    pub exit_reason: String,
    pub hold_secs: u64,
    pub regret_usd: f64,
    pub cycle: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealEvent {
    pub cycle: u64,
    pub action: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HealState {
    /// Keys: `pair:{strat}|{sym}`, `sym:XAGUSD`, or config-disabled arm name.
    /// Value = cycle when quarantine ends. Do not store bare strategy names for heal cooloff.
    pub quarantine_until: std::collections::HashMap<String, u64>,
    pub exit_hints: ExitPolicyHints,
    pub heal_count: u64,
    pub last_heal_cycle: u64,
    pub meta_refuse_streak: u64,
    pub recent: Vec<HardCloseFact>,
    pub last_events: Vec<HealEvent>,
}

impl HealState {
    pub const MAX_RECENT: usize = 40;
    pub const MAX_EVENTS: usize = 24;
    pub const HEAL_COOLDOWN: u64 = 120;
    pub const META_REFUSE_TRIGGER: u64 = 60;

    pub fn push_close(&mut self, fact: HardCloseFact) {
        self.recent.push(fact);
        if self.recent.len() > Self::MAX_RECENT {
            let drop_n = self.recent.len() - Self::MAX_RECENT;
            self.recent.drain(0..drop_n);
        }
    }

    pub fn push_event(&mut self, cycle: u64, action: impl Into<String>, detail: impl Into<String>) {
        self.heal_count = self.heal_count.saturating_add(1);
        self.last_heal_cycle = cycle;
        self.last_events.push(HealEvent {
            cycle,
            action: action.into(),
            detail: detail.into(),
        });
        if self.last_events.len() > Self::MAX_EVENTS {
            let drop_n = self.last_events.len() - Self::MAX_EVENTS;
            self.last_events.drain(0..drop_n);
        }
    }

    pub fn is_quarantined(&self, key: &str, cycle: u64) -> bool {
        self.quarantine_until
            .get(key)
            .copied()
            .map(|until| until > cycle)
            .unwrap_or(false)
    }

    pub fn quarantine(&mut self, key: String, until_cycle: u64) {
        self.quarantine_until.insert(key, until_cycle);
    }

    /// Drop expired quarantines.
    pub fn sweep(&mut self, cycle: u64) {
        self.quarantine_until.retain(|_, until| *until > cycle);
    }

    /// Cap how far ahead quarantines can lock the book (warm-start used to restore
    /// `until=2980` at cycle~500 and freeze every FX symbol for hours).
    pub fn clamp_quarantine_horizon(&mut self, cycle: u64, max_ahead: u64) {
        let cap = cycle.saturating_add(max_ahead.max(1));
        for until in self.quarantine_until.values_mut() {
            if *until > cap {
                *until = cap;
            }
        }
    }

    /// Active `sym:*` quarantine count (for book-wide lock safety).
    pub fn active_symbol_quarantines(&self, cycle: u64) -> usize {
        self.quarantine_until
            .iter()
            .filter(|(k, until)| k.starts_with("sym:") && **until > cycle)
            .count()
    }
}
