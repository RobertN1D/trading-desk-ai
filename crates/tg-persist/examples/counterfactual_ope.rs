//! Nightly-style counterfactual: compare actual blotter vs “always bank at soft_tp frac”
//! on archived trades (roadmap G3 foundation). Path-complete OPE needs tick join — this
//! scores closed trades with would-have regret as a cheap θ vs θ' diff.
//!
//! ```text
//! cargo run -p tg-persist --example counterfactual_ope -- <archive_dir>
//! cargo run -p tg-persist --example counterfactual_ope -- <archive_dir> --days 14
//! ```

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let mut days_filter: Option<i64> = None;
    if let Some(idx) = args.iter().position(|a| a == "--days") {
        if idx + 1 < args.len() {
            days_filter = args[idx + 1].parse().ok();
            args.remove(idx + 1);
            args.remove(idx);
        }
    }
    let root = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/runtime/archive"));
    let arch = tg_persist::CompactArchive::open(&root)?;
    let mut trades = arch.load_trades(20_000)?;
    if let Some(days) = days_filter {
        let cut = chrono::Utc::now() - chrono::Duration::days(days);
        let before = trades.len();
        trades.retain(|t| t.closed_at >= cut);
        println!("days_filter={days} retained {}/{}", trades.len(), before);
    }
    println!("archive={} trades={}", root.display(), trades.len());
    if trades.is_empty() {
        println!("No trades — nothing to counterfactual.");
        return Ok(());
    }

    let mut actual_net = 0.0;
    let mut would_net = 0.0;
    let mut n_would = 0u64;
    for t in &trades {
        let net = if t.net_pnl_usd.abs() > 1e-12 || t.costs_usd > 0.0 {
            t.net_pnl_usd
        } else {
            t.pnl_usd
        };
        actual_net += net;
        if let Some(w) = t.would_have_pnl {
            would_net += w;
            n_would += 1;
        } else {
            would_net += net;
        }
    }
    let delta = would_net - actual_net;
    println!("policy θ  (actual exits):   sum_net={actual_net:.3}");
    println!("policy θ' (would-have/TP):  sum_net={would_net:.3} (n_would={n_would})");
    println!("Δ (θ' − θ) = {delta:.3}  — positive ⇒ early exits left money on table");

    let state = root
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let summary = state.join("counterfactual_summary.json");
    let body = serde_json::json!({
        "trades": trades.len(),
        "actual_net": actual_net,
        "would_net": would_net,
        "n_would": n_would,
        "delta_would_minus_actual": delta,
        "days_filter": days_filter,
        "written_at": chrono::Utc::now().to_rfc3339(),
    });
    fs::write(&summary, serde_json::to_string_pretty(&body)?)?;
    println!("wrote {}", summary.display());
    Ok(())
}
