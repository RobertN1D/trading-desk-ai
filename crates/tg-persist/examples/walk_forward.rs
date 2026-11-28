//! Walk-forward / OOS scorecard on the compact archive (roadmap B2 — anti-overfit).
//!
//! Time-ordered 70/30 with a **purge embargo** between train and test so the same
//! session does not leak. Arm promote/demote uses **test (OOS) net** only.
//!
//! ```text
//! cargo run -p tg-persist --example walk_forward -- %LOCALAPPDATA%/mt5-scalp-desk/archive
//! ```

use std::collections::HashMap;
use std::path::PathBuf;

use tg_persist::CompactArchive;

/// Embargo between last train close and first test open (ms) — ~1 trading hour default.
const EMBARGO_MS: i64 = 3_600_000;
const MIN_ARM_OOS: usize = 2;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| {
        let mut p = dirs_fallback();
        p.push("archive");
        p.to_string_lossy().into()
    }));
    println!("# Walk-forward (B2 — purged 70/30, OOS-only promote)");
    println!("archive={}", root.display());
    let arch = CompactArchive::open(&root)?;
    let trades = arch.load_trades(50_000)?;
    let mids = arch.load_mids(None, 200_000)?;
    println!("ticks_loaded={} trades_loaded={}", mids.len(), trades.len());

    if trades.is_empty() {
        println!("no trades yet — run the shadow desk until closes land in archive/trades");
        return Ok(());
    }

    let mut ordered = trades;
    ordered.sort_by_key(|t| t.closed_at);
    if ordered.len() < 4 {
        score("ALL (need ≥4 trades for purged split)", &ordered);
        println!("OOS promote/demote: SKIP (insufficient n)");
        return Ok(());
    }

    let split = ((ordered.len() as f64) * 0.70).floor() as usize;
    let split = split.clamp(1, ordered.len() - 1);
    let train_end_msc = ordered[split - 1].closed_at.timestamp_millis();
    let embargo_cut = train_end_msc + EMBARGO_MS;

    let train: Vec<_> = ordered[..split].to_vec();
    let test: Vec<_> = ordered[split..]
        .iter()
        .filter(|t| t.opened_at.timestamp_millis() >= embargo_cut)
        .cloned()
        .collect();
    let purged = ordered.len() - split - test.len();

    println!(
        "split_idx={split} embargo_ms={EMBARGO_MS} purged_from_test={purged}"
    );
    score("TRAIN 70%", &train);
    if test.is_empty() {
        println!("TEST  30%: n=0 after embargo — collect more session-separated trades");
        println!("OOS promote/demote: SKIP");
    } else {
        score("TEST  30% (OOS)", &test);
        println!();
        println!("## Arm promote / demote (OOS net only — never train)");
        let mut by_arm: HashMap<String, (usize, f64)> = HashMap::new();
        for t in &test {
            let net = trade_net(t);
            let e = by_arm.entry(t.strategy_name.clone()).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += net;
        }
        let mut arms: Vec<_> = by_arm.into_iter().collect();
        arms.sort_by(|a, b| b.1 .1.partial_cmp(&a.1 .1).unwrap_or(std::cmp::Ordering::Equal));
        for (name, (n, net)) in &arms {
            let verdict = if *n < MIN_ARM_OOS {
                "HOLD (n<2 OOS)"
            } else if *net > 0.0 {
                "PROMOTE"
            } else {
                "DEMOTE"
            };
            println!("- `{name}` oos_n={n} oos_net={net:.3} → {verdict}");
        }
    }

    let mut by_sym: HashMap<String, usize> = HashMap::new();
    for m in &mids {
        *by_sym.entry(m.symbol.clone()).or_default() += 1;
    }
    let mut top: Vec<_> = by_sym.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1));
    print!("top tick symbols: ");
    for (i, (s, n)) in top.into_iter().take(6).enumerate() {
        if i > 0 {
            print!(", ");
        }
        print!("{s}={n}");
    }
    println!();
    Ok(())
}

fn trade_net(t: &tg_core::ShadowTrade) -> f64 {
    if t.net_pnl_usd.abs() > 1e-12 || t.costs_usd > 0.0 {
        t.net_pnl_usd
    } else {
        t.pnl_usd
    }
}

fn score(label: &str, rows: &[tg_core::ShadowTrade]) {
    let n = rows.len() as f64;
    let wins = rows.iter().filter(|t| trade_net(t) > 0.0).count() as f64;
    let gross: f64 = rows.iter().map(|t| {
        if t.gross_pnl_usd.abs() > 1e-12 {
            t.gross_pnl_usd
        } else {
            t.pnl_usd
        }
    }).sum();
    let net: f64 = rows.iter().map(trade_net).sum();
    println!(
        "{label}: n={} wr={:.1}% sum_gross={:.2} sum_net={:.2} avg_net={:.3}",
        rows.len(),
        if n > 0.0 { wins / n * 100.0 } else { 0.0 },
        gross,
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
