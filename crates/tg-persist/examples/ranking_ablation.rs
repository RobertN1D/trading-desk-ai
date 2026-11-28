//! P2 ranking ablation on joined hard fills (archive only — no live).
//!
//! Compares three scorers on signals that joined to real closes:
//!   full proxy (calibrated_p × R), confidence-only, raw EV from confidence.
//!
//! ```text
//! cargo run -p tg-persist --example ranking_ablation -- %LOCALAPPDATA%/mt5-scalp-desk/archive
//! ```

use std::env;
use std::path::PathBuf;

use tg_persist::{join_signal_outcomes, CompactArchive, UnpackedSignal};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(env::args().nth(1).unwrap_or_else(|| {
        let mut p = dirs_fallback();
        p.push("archive");
        p.to_string_lossy().into()
    }));
    let arch = CompactArchive::open(&root)?;
    let trades = arch.load_trades(50_000)?;
    let mut signals = arch.load_signals(200_000)?;
    let joined = join_signal_outcomes(&mut signals, &trades, 15_000);
    let labeled: Vec<_> = signals
        .into_iter()
        .filter(|s| s.outcome_pnl.is_some())
        .collect();
    println!("# Ranking ablation (joined hard fills)");
    println!("archive={} joined={joined} labeled={}", root.display(), labeled.len());
    if labeled.len() < 4 {
        println!("need ≥4 joined outcomes");
        return Ok(());
    }

    score("confidence_only", &labeled, |s| s.confidence as f64);
    score("calibrated_p_or_conf", &labeled, |s| {
        if s.calibrated_p > 1e-6 {
            s.calibrated_p as f64
        } else {
            s.confidence as f64
        }
    });
    score("raw_ev_from_p", &labeled, |s| {
        let p = if s.calibrated_p > 1e-6 {
            s.calibrated_p as f64
        } else {
            s.confidence as f64
        };
        p * s.target_profit_usd as f64 - (1.0 - p) * s.max_loss_usd as f64
    });
    score("selected_flag_first", &labeled, |s| {
        if s.selected {
            1e6 + s.confidence as f64
        } else {
            s.confidence as f64
        }
    });
    // State-aware proxies (archive v4+; older rows → near-neutral defaults).
    score("p_hat_plus_cross_agree", &labeled, |s| {
        let p = if s.calibrated_p > 1e-6 {
            s.calibrated_p as f64
        } else {
            s.confidence as f64
        };
        p + 0.08 * (s.cross_agree as f64 - 0.5)
    });
    score("prefer_non_explore", &labeled, |s| {
        let p = if s.calibrated_p > 1e-6 {
            s.calibrated_p as f64
        } else {
            s.confidence as f64
        };
        if s.explore_kind == 0 {
            p + 0.05
        } else {
            p - 0.05
        }
    });
    Ok(())
}

fn score(name: &str, rows: &[UnpackedSignal], f: impl Fn(&UnpackedSignal) -> f64) {
    // Pick top-1 per ~cycle bucket (1s) as a cheap desk proxy.
    let mut by_bucket: std::collections::HashMap<i64, &UnpackedSignal> =
        std::collections::HashMap::new();
    for s in rows {
        let b = s.ts_msc / 1000;
        let e = by_bucket.entry(b).or_insert(s);
        if f(s) > f(e) {
            *e = s;
        }
    }
    let picks: Vec<_> = by_bucket.values().copied().collect();
    let n = picks.len() as f64;
    let net: f64 = picks.iter().map(|s| s.outcome_pnl.unwrap_or(0.0)).sum();
    let wins = picks
        .iter()
        .filter(|s| s.outcome_pnl.unwrap_or(0.0) > 0.0)
        .count() as f64;
    println!(
        "{name}: picks={} wr={:.1}% sum_net={:.3} avg_net={:.3}",
        picks.len(),
        if n > 0.0 { wins / n * 100.0 } else { 0.0 },
        net,
        if n > 0.0 { net / n } else { 0.0 }
    );
}

fn dirs_fallback() -> PathBuf {
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(p).join("mt5-scalp-desk");
    }
    PathBuf::from("target/runtime")
}
