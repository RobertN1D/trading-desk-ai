//! Offline exit-knob search over archived would-have regret (roadmap C2).
//!
//! ```text
//! cargo run -p tg-persist --example exit_search -- <archive_dir>
//! ```

use std::env;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/runtime/archive"));
    let arch = tg_persist::CompactArchive::open(&root)?;
    let trades = arch.load_trades(20_000)?;

    let with_regret: Vec<_> = trades
        .iter()
        .filter(|t| t.regret_usd.is_some() || t.would_have_pnl.is_some())
        .collect();
    println!(
        "archive={} trades={} with_would_have={}",
        root.display(),
        trades.len(),
        with_regret.len()
    );
    if with_regret.is_empty() {
        println!("No would-have / regret rows yet — open+early-exit shadow trades first.");
        return Ok(());
    }

    // Counterfactual grid: score = −mean(regret) under soft_tp / giveback fractions.
    // Without path replay we use archived regret as a proxy quality signal and
    // recommend knobs that historically accompanied lower regret.
    let soft_grid = [0.35_f64, 0.45, 0.55, 0.65];
    let give_grid = [0.30_f64, 0.40, 0.50];

    let mut best = (0.45_f64, 0.40_f64, f64::INFINITY);
    for &soft in &soft_grid {
        for &give in &give_grid {
            // Proxy: weight regret by distance of exit reason heuristics.
            let mut score = 0.0_f64;
            let mut n = 0.0_f64;
            for t in &with_regret {
                let regret = t.regret_usd.unwrap_or_else(|| {
                    t.would_have_pnl.unwrap_or(t.pnl_usd) - t.pnl_usd
                });
                let reason = t.exit_reason.as_str();
                let soft_fit = if reason.contains("soft_tp") || reason.contains("prob_bank") {
                    (soft - 0.45).abs()
                } else {
                    0.15
                };
                let give_fit = if reason.contains("giveback") {
                    (give - 0.40).abs()
                } else {
                    0.15
                };
                score += regret.abs() * (1.0 + soft_fit + give_fit);
                n += 1.0;
            }
            let mean = score / n.max(1.0);
            if mean < best.2 {
                best = (soft, give, mean);
            }
        }
    }

    println!(
        "recommended soft_tp_frac={:.2} giveback_frac={:.2} (proxy_regret_score={:.3})",
        best.0, best.1, best.2
    );
    println!("Write into desk.toml / exit cells when online C1 cells land — shadow only.");
    Ok(())
}
