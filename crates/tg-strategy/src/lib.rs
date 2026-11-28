//! Professional multi-strategy scalp brain — continuous scoring; best-of-best selects one.

mod causal_echo;
mod common;
mod fx_pair_sync;
mod heartbeat;
mod impulse;
mod liquidity_poke;
mod mean_revert;
mod metal_pulse;
mod micro_break;
mod mid_book;
mod multi_horizon;
mod momentum_burst;
mod pairs_spread;
mod range_fade;
mod session_drift;
mod spread_compress;
mod twin_tick;
mod vol_squeeze;

pub use causal_echo::CausalEchoStrategy;
pub use fx_pair_sync::FxPairSync;
pub use heartbeat::Heartbeat;
pub use impulse::ImpulseM1;
pub use liquidity_poke::LiquidityPoke;
pub use mean_revert::MeanRevertScalp;
pub use metal_pulse::MetalPulse;
pub use micro_break::MicroBreakout;
pub use momentum_burst::MomentumBurst;
pub use multi_horizon::{MicroHorizonMesh, DEFAULT_MICRO_HORIZONS_SECS};
pub use pairs_spread::PairsSpreadMr;
pub use range_fade::RangeFade;
pub use session_drift::SessionDrift;
pub use spread_compress::SpreadCompress;
pub use twin_tick::TwinTick;
pub use vol_squeeze::VolSqueeze;

use tg_core::{DeskConfig, Strategy};

/// Canonical roster names (order = display order on the desk).
pub const STRATEGY_ROSTER: &[&str] = &[
    "impulse-m1",
    "mean-revert-scalp",
    "micro-breakout",
    "spread-compress",
    "range-fade",
    "momentum-burst",
    "vol-squeeze",
    "twin-tick",
    "liquidity-poke",
    "session-drift",
    "metal-pulse",
    "fx-pair-sync",
    "pairs-spread-mr",
    "heartbeat",
    "causal-echo",
];

/// Build the full professional strategy set for the locked watchlist.
pub fn default_strategies(cfg: &DeskConfig) -> Vec<Box<dyn Strategy>> {
    let symbols = cfg.watchlist_symbols();
    vec![
        Box::new(ImpulseM1::new(symbols.clone(), cfg)),
        Box::new(MeanRevertScalp::new(symbols.clone(), cfg)),
        Box::new(MicroBreakout::new(symbols.clone(), cfg)),
        Box::new(SpreadCompress::new(symbols.clone(), cfg)),
        Box::new(RangeFade::new(symbols.clone(), cfg)),
        Box::new(MomentumBurst::new(symbols.clone(), cfg)),
        Box::new(VolSqueeze::new(symbols.clone(), cfg)),
        Box::new(TwinTick::new(symbols.clone(), cfg)),
        Box::new(LiquidityPoke::new(symbols.clone(), cfg)),
        Box::new(SessionDrift::new(symbols.clone(), cfg)),
        Box::new(MetalPulse::new(symbols.clone(), cfg)),
        Box::new(FxPairSync::new(symbols.clone(), cfg)),
        Box::new(PairsSpreadMr::new(symbols.clone(), cfg)),
        Box::new(Heartbeat::new(symbols.clone(), cfg)),
        Box::new(CausalEchoStrategy::new(symbols, cfg)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_matches_default_strategies() {
        let cfg = DeskConfig::default();
        let strats = default_strategies(&cfg);
        assert_eq!(strats.len(), STRATEGY_ROSTER.len());
        for (s, name) in strats.iter().zip(STRATEGY_ROSTER.iter()) {
            assert_eq!(s.name(), *name);
        }
    }
}
