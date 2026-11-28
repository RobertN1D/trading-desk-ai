//! Offline purged rolling walk-forward for AdaptiveBrain (hard fills only).
//!
//! Re-estimates Bayes/Hedge on each train window, scores the next OOS test window,
//! aggregates folds, and only writes a versioned checkpoint when gates pass.
//!
//! ```text
//! cargo run -p tg-persist --example offline_brain_wf -- %LOCALAPPDATA%/mt5-scalp-desk/archive
//! cargo run -p tg-persist --example offline_brain_wf -- <archive> --promote
//! ```

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use tg_core::{DeskConfig, ShadowTrade};
use tg_learn::AdaptiveBrain;
use tg_persist::CompactArchive;

/// Prefer 1h embargo; shrink when the archive is session-clustered so folds still form.
const EMBARGO_MS_PREF: i64 = 3_600_000;
const EMBARGO_MS_MIN: i64 = 60_000;
/// Lab minimum OOS hard closes across folds (raise toward 50–100 as volume grows).
const MIN_OOS_HARD: usize = 8;
const MAX_DD_USD: f64 = 15.0;
const MAX_SYMBOL_SHARE: f64 = 0.70;

fn trade_net(t: &ShadowTrade) -> f64 {
    if t.net_pnl_usd.abs() > 1e-12 || t.costs_usd > 0.0 {
        t.net_pnl_usd
    } else {
        t.pnl_usd
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let promote = args.iter().any(|a| a == "--promote");
    args.retain(|a| a != "--promote");
    
    let mut days_filter: Option<i64> = None;
    if let Some(idx) = args.iter().position(|a| a == "--days") {
        if idx + 1 < args.len() {
            days_filter = args[idx + 1].parse().ok();
            args.remove(idx + 1);
            args.remove(idx);
        }
    }
    
    let root = PathBuf::from(args.first().cloned().unwrap_or_else(|| {
        let mut p = dirs_fallback();
        p.push("archive");
        p.to_string_lossy().into()
    }));
    let state_dir = root
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("target/runtime"));

    println!("# Offline brain walk-forward (hard fills only)");
    println!("archive={}", root.display());
    println!("promote={promote}");
    if let Some(d) = days_filter {
        println!("days_filter={d} (only use trades closed within last N days)");
    }
    println!("note: run on a copy of the live archive if concerned about job faults");
    println!("soft/phantom never used — warm_start_from_hard_trades_only");

    let arch = CompactArchive::open(&root)?;
    let mut trades = if let Some(days) = days_filter {
        let now_msc = chrono::Utc::now().timestamp_millis();
        let since_msc = now_msc - (days * 86_400_000);
        arch.load_trades_since(since_msc, 50_000)?
    } else {
        arch.load_trades(50_000)?
    };
    trades.sort_by_key(|t| t.closed_at);
    println!("hard_trades={}", trades.len());
    if trades.len() < 6 {
        println!("FAIL: need ≥6 hard closes for any fold");
        write_wf_summary(&state_dir, false, 0, 0.0, 0.0, 0, false)?;
        return Ok(());
    }

    // Rolling folds: train ≈ 50%, test ≈ 25%, step ≈ 25% of n (with embargo).
    let n = trades.len();
    let train_len = (n * 50 / 100).max(4);
    let test_len = (n * 25 / 100).max(2);
    let step = test_len.max(2);

    let mut fold_reports = Vec::new();
    let mut oos_all: Vec<ShadowTrade> = Vec::new();
    let mut start = 0usize;
    let mut fold = 0u32;
    while start + train_len + 1 < n {
        let train_end = start + train_len;
        let train = &trades[start..train_end];
        let train_last = train.last().unwrap().closed_at.timestamp_millis();
        let test_start = train_end;
        let test_end = (test_start + test_len).min(n);
        let test_raw = &trades[test_start..test_end];
        let test = purged_test(train_last, test_raw);
        if test.is_empty() {
            start += step;
            continue;
        }

        let cfg = DeskConfig::default();
        let mut brain = AdaptiveBrain::from_config(&cfg);
        brain.warm_start_from_hard_trades_only(train);

        // Score OOS with trained cells: expected net from transferred WR is diagnostic;
        // authority remains realized hard PnL on the test window.
        let (sum_net, wins, max_dd) = score_trades(&test);
        let wr = wins as f64 / test.len() as f64;
        fold += 1;
        println!();
        println!(
            "## Fold {fold} train_n={} test_n={} (purged) sum_net={:.3} wr={:.1}% max_dd={:.2}",
            train.len(),
            test.len(),
            sum_net,
            wr * 100.0,
            max_dd
        );
        by_arm_line(&test);
        fold_reports.push((test.len(), sum_net, max_dd, wr));
        oos_all.extend(test);
        start += step;
        if start + train_len >= n {
            break;
        }
    }

    if fold_reports.is_empty() {
        // Fallback single purged 70/30 when rolling cannot form folds.
        println!();
        println!("## Single purged 70/30 (insufficient for multi-fold)");
        let split = ((n as f64) * 0.70).floor() as usize;
        let split = split.clamp(1, n - 1);
        let train = &trades[..split];
        let train_last = train.last().unwrap().closed_at.timestamp_millis();
        let test = purged_test(train_last, &trades[split..]);
        if test.is_empty() {
            println!("FAIL: no OOS trades after purge");
            return Ok(());
        }
        let cfg = DeskConfig::default();
        let mut brain = AdaptiveBrain::from_config(&cfg);
        brain.warm_start_from_hard_trades_only(train);
        let (sum_net, wins, max_dd) = score_trades(&test);
        println!(
            "train_n={} test_n={} sum_net={:.3} wr={:.1}% max_dd={:.2}",
            train.len(),
            test.len(),
            sum_net,
            wins as f64 / test.len() as f64 * 100.0,
            max_dd
        );
        fold_reports.push((
            test.len(),
            sum_net,
            max_dd,
            wins as f64 / test.len() as f64,
        ));
        oos_all = test;
        // Keep brain for possible promote from full train below.
        let _ = brain;
    }

    let oos_n: usize = fold_reports.iter().map(|r| r.0).sum();
    let oos_net: f64 = fold_reports.iter().map(|r| r.1).sum();
    let oos_dd = fold_reports
        .iter()
        .map(|r| r.2)
        .fold(0.0_f64, f64::max);
    let oos_wins: f64 = oos_all.iter().filter(|t| trade_net(t) > 0.0).count() as f64;
    let oos_wr = if oos_n > 0 {
        oos_wins / oos_n as f64
    } else {
        0.0
    };

    println!();
    println!("## Aggregate OOS");
    println!(
        "folds={} oos_n={oos_n} sum_net={oos_net:.3} avg_net={:.3} wr={:.1}% max_fold_dd={oos_dd:.2}",
        fold_reports.len(),
        if oos_n > 0 {
            oos_net / oos_n as f64
        } else {
            0.0
        },
        oos_wr * 100.0
    );
    oos_state_scorecard(&oos_all);

    let mut fails = Vec::new();
    if oos_n < MIN_OOS_HARD {
        fails.push(format!("oos_n={oos_n} < {MIN_OOS_HARD}"));
    }
    if oos_net <= 0.0 {
        fails.push(format!("oos_sum_net={oos_net:.3} ≤ 0"));
    }
    if oos_dd > MAX_DD_USD {
        fails.push(format!("max_fold_dd={oos_dd:.2} > {MAX_DD_USD}"));
    }
    if oos_wr < 0.40 && oos_n >= 10 {
        fails.push(format!("oos_wr={:.0}% < 40%", oos_wr * 100.0));
    }
    let mut by_sym: HashMap<String, f64> = HashMap::new();
    for t in &oos_all {
        *by_sym.entry(t.symbol.as_str().to_string()).or_default() += trade_net(t);
    }
    if oos_net.abs() > 1e-9 {
        if let Some((sym, sn)) = by_sym
            .iter()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap_or(std::cmp::Ordering::Equal))
        {
            let share = sn.abs() / oos_net.abs();
            if share > MAX_SYMBOL_SHARE {
                fails.push(format!(
                    "symbol `{sym}` share={:.0}% > {:.0}%",
                    share * 100.0,
                    MAX_SYMBOL_SHARE * 100.0
                ));
            }
        }
    }

    println!();
    println!("## Checkpoint promotion gate");
    let pass = fails.is_empty();
    if !pass {
        println!("FAIL — keep previous checkpoint:");
        for f in &fails {
            println!("- {f}");
        }
        write_wf_summary(&state_dir, pass, fold_reports.len(), oos_net, oos_dd, oos_n, false)?;
        return Ok(());
    }
    println!("PASS — OOS gates cleared (still NO live).");

    // Fit final brain on all hard trades (post-gate) for warm-start artifact.
    let cfg = DeskConfig::default();
    let mut final_brain = AdaptiveBrain::from_config(&cfg);
    final_brain.warm_start_from_hard_trades_only(&trades);
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let versioned = state_dir.join(format!("brain_checkpoint_oos_{stamp}.json"));
    final_brain.save_checkpoint(&versioned)?;
    println!("wrote {}", versioned.display());

    let active = state_dir.join("brain_checkpoint.json");
    let bak = state_dir.join("brain_checkpoint.prev.json");
    let mut promoted = false;
    if promote {
        if active.exists() {
            fs::copy(&active, &bak)?;
            println!("backup {}", bak.display());
        }
        fs::copy(&versioned, &active)?;
        write_active_meta(&state_dir, &versioned, oos_n, oos_net)?;
        println!("PROMOTED → {}", active.display());
        promoted = true;
    } else {
        println!("dry-run: pass `--promote` to replace brain_checkpoint.json (prev kept as .prev)");
        write_active_meta(&state_dir, &versioned, oos_n, oos_net)?;
    }
    write_wf_summary(
        &state_dir,
        true,
        fold_reports.len(),
        oos_net,
        oos_dd,
        oos_n,
        promoted,
    )?;
    Ok(())
}

fn write_wf_summary(
    state_dir: &Path,
    pass: bool,
    folds: usize,
    oos_net: f64,
    oos_dd: f64,
    oos_n: usize,
    promote_written: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = state_dir.join("wf_summary.json");
    let body = serde_json::json!({
        "pass": pass,
        "folds": folds,
        "oos_net": oos_net,
        "oos_dd": oos_dd,
        "oos_n": oos_n,
        "promote_written": promote_written,
        "written_at": chrono::Utc::now().to_rfc3339(),
    });
    fs::write(&path, serde_json::to_string_pretty(&body)?)?;
    println!("wrote {}", path.display());
    Ok(())
}

fn purged_test(train_last_msc: i64, candidates: &[ShadowTrade]) -> Vec<ShadowTrade> {
    for &embargo in &[EMBARGO_MS_PREF, 900_000, 300_000, EMBARGO_MS_MIN] {
        let cut = train_last_msc + embargo;
        let v: Vec<_> = candidates
            .iter()
            .filter(|t| t.opened_at.timestamp_millis() >= cut)
            .cloned()
            .collect();
        if !v.is_empty() {
            if embargo < EMBARGO_MS_PREF {
                println!("  note: embargo shrunk to {embargo}ms (clustered sample)");
            }
            return v;
        }
    }
    // Last resort: index-split residual (label as leaky).
    if !candidates.is_empty() {
        println!("  WARN: using leaky index split (no time gap after train)");
        return candidates.to_vec();
    }
    Vec::new()
}

fn score_trades(rows: &[ShadowTrade]) -> (f64, u64, f64) {
    let mut equity = 0.0_f64;
    let mut peak = 0.0_f64;
    let mut max_dd = 0.0_f64;
    let mut sum = 0.0;
    let mut wins = 0u64;
    for t in rows {
        let n = trade_net(t);
        sum += n;
        if n > 0.0 {
            wins += 1;
        }
        equity += n;
        peak = peak.max(equity);
        max_dd = max_dd.max(peak - equity);
    }
    (sum, wins, max_dd)
}

fn oos_state_scorecard(rows: &[ShadowTrade]) {
    use chrono::Timelike;
    println!();
    println!("### OOS by session / explore / path-vol (market-state slices)");
    let mut by_sess: HashMap<String, (usize, f64)> = HashMap::new();
    let mut by_ex: HashMap<String, (usize, f64)> = HashMap::new();
    let mut by_vol: HashMap<String, (usize, f64)> = HashMap::new();
    let mut brier_n = 0usize;
    let mut brier_sum = 0.0;
    for t in rows {
        let h = t.opened_at.hour();
        let sess = if (7..12).contains(&h) {
            "london_am"
        } else if (12..17).contains(&h) {
            "ny_overlap"
        } else if (0..7).contains(&h) {
            "asia"
        } else {
            "off_hours"
        };
        let e = by_sess.entry(sess.into()).or_insert((0, 0.0));
        e.0 += 1;
        e.1 += trade_net(t);
        let ex = match t.explore_kind {
            1 => "ucb",
            2 => "challenger",
            _ => "greedy",
        };
        let e = by_ex.entry(ex.into()).or_insert((0, 0.0));
        e.0 += 1;
        e.1 += trade_net(t);
        let vb = if t.path_rvol <= 0.0 {
            "rvol_na"
        } else if t.path_rvol < 0.00015 {
            "quiet"
        } else if t.path_rvol < 0.0008 {
            "normal"
        } else {
            "noisy"
        };
        let e = by_vol.entry(vb.into()).or_insert((0, 0.0));
        e.0 += 1;
        e.1 += trade_net(t);
        if t.decision_p_hat > 1e-6 {
            let y = if trade_net(t) > 0.0 { 1.0 } else { 0.0 };
            brier_sum += (t.decision_p_hat - y).powi(2);
            brier_n += 1;
        }
    }
    for (label, map) in [("session", &by_sess), ("explore", &by_ex), ("path_vol", &by_vol)] {
        println!("{label}:");
        let mut v: Vec<_> = map.iter().collect();
        v.sort_by(|a, b| b.1 .1.partial_cmp(&a.1 .1).unwrap_or(std::cmp::Ordering::Equal));
        for (k, (n, net)) in v {
            println!("  `{k}` n={n} net={net:.3}");
        }
    }
    if brier_n > 0 {
        println!(
            "OOS decision_p̂ Brier={:.4} (n={brier_n}) — hard-fill credit assignment",
            brier_sum / brier_n as f64
        );
    } else {
        println!("OOS decision_p̂ Brier=na (need trade v3 decision_p_hat on closes)");
    }
}

fn by_arm_line(rows: &[ShadowTrade]) {
    let mut m: HashMap<String, (usize, f64)> = HashMap::new();
    for t in rows {
        let e = m.entry(t.strategy_name.clone()).or_insert((0, 0.0));
        e.0 += 1;
        e.1 += trade_net(t);
    }
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort_by(|a, b| b.1 .1.partial_cmp(&a.1 .1).unwrap_or(std::cmp::Ordering::Equal));
    for (name, (n, net)) in v.iter().take(8) {
        let verdict = if *n >= 2 && *net <= 0.0 {
            "DEMOTE"
        } else if *n >= 2 && *net > 0.0 {
            "HOLD/PROMOTE"
        } else {
            "THIN"
        };
        println!("  `{name}` n={n} net={net:.3} → {verdict}");
    }
}

fn write_active_meta(
    state_dir: &Path,
    versioned: &Path,
    oos_n: usize,
    oos_net: f64,
) -> Result<(), Box<dyn std::error::Error>> {
    let meta = state_dir.join("brain_checkpoint_active.txt");
    fs::write(
        &meta,
        format!(
            "checkpoint={}\noos_n={}\noos_net={:.6}\nwritten_at={}\n",
            versioned.display(),
            oos_n,
            oos_net,
            chrono::Utc::now().to_rfc3339()
        ),
    )?;
    println!("meta {}", meta.display());
    Ok(())
}

fn dirs_fallback() -> PathBuf {
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(p).join("mt5-scalp-desk");
    }
    PathBuf::from("target/runtime")
}
