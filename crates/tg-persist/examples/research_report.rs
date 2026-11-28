//! Daily research scorecard (F2 / B1 / I1 + P0 fill realism + P1 slices).
//!
//! ```text
//! cargo run -p tg-persist --example research_report -- <archive_dir>
//! ```

use std::collections::HashMap;
use std::env;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use chrono::Timelike;
use tg_core::{Side, ShadowTrade};
use tg_persist::{
    expected_calibration_error, join_signal_outcomes, CompactArchive, TapeMid, UnpackedSignal,
};

fn trade_net(t: &ShadowTrade) -> f64 {
    if t.net_pnl_usd.abs() > 1e-12 || t.costs_usd > 0.0 {
        t.net_pnl_usd
    } else {
        t.pnl_usd
    }
}

fn trade_gross(t: &ShadowTrade) -> f64 {
    if t.gross_pnl_usd.abs() > 1e-12 {
        t.gross_pnl_usd
    } else {
        t.pnl_usd
    }
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/runtime/archive"));
    let arch = CompactArchive::open(&root)?;
    let disk = arch.disk_stats()?;
    let trades = arch.load_trades(50_000)?;
    let mut signals = arch.load_signals(200_000)?;
    let mids = arch.load_mids(None, 200_000)?;

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    disk.signal_parts.hash(&mut hasher);
    disk.trade_parts.hash(&mut hasher);
    disk.tick_parts.hash(&mut hasher);
    disk.total_bytes().hash(&mut hasher);
    trades.len().hash(&mut hasher);
    signals.len().hash(&mut hasher);
    if let Ok(cfg) = std::fs::read_to_string("config/desk.toml") {
        cfg.hash(&mut hasher);
    }
    let manifest = format!("{:016x}", hasher.finish());

    println!("# Research report");
    println!();
    println!("archive=`{}`", root.display());
    println!("manifest_hash=`{manifest}`");
    println!(
        "manifest parts: signals={} trades={} ticks={} · bytes={:.1} KiB",
        disk.signal_parts,
        disk.trade_parts,
        disk.tick_parts,
        disk.total_bytes() as f64 / 1024.0
    );
    println!(
        "ticks_loaded={} signals_loaded={} trades_loaded={}",
        mids.len(),
        signals.len(),
        trades.len()
    );
    println!();

    // ---- P0: latency / gaps / spreads ----
    p0_latency_and_gaps(&mids);
    p0_spread_hist(&mids, &trades);
    p0_miss_tp(&trades);
    p0_adverse_selection(&mids, &trades);
    println!();
    market_state_at_opens(&mids, &trades);
    println!();

    let joined = join_signal_outcomes(&mut signals, &trades, 15_000);
    let with_outcome = signals.iter().filter(|s| s.outcome_pnl.is_some()).count();
    println!("## Signal→outcome join (B1)");
    println!("joined={joined} signals_with_outcome={with_outcome}");
    let ece = expected_calibration_error(&signals, 10);
    match ece {
        Some(e) => println!("ECE (hard joined, 10 bins)={e:.4}"),
        None => println!("ECE=na (need joined outcomes)"),
    }
    ece_by_family(&signals);
    println!();

    if trades.is_empty() {
        println!("## Pre-live gate: FAIL (no trades)");
        println!("Need ≥5 shadow net-EV trades before any live consideration.");
        return Ok(());
    }

    let mut ordered = trades.clone();
    ordered.sort_by_key(|t| t.closed_at);

    let (sum_gross, sum_net, wins, max_dd) = blotter_stats(&ordered);
    let n = ordered.len() as f64;
    let wr = wins as f64 / n;
    println!("## Blotter (hard fills)");
    println!(
        "n={} wr={:.1}% sum_gross={:.2} sum_net={:.2} avg_net={:.3} max_dd={:.2}",
        ordered.len(),
        wr * 100.0,
        sum_gross,
        sum_net,
        sum_net / n,
        max_dd
    );
    println!();

    println!("### By strategy");
    print_by_key(&ordered, |t| t.strategy_name.clone());
    println!();
    println!("### By symbol");
    print_by_key(&ordered, |t| t.symbol.as_str().to_string());
    println!();
    println!("### By session (UTC hour bucket)");
    print_by_key(&ordered, |t| {
        let h = t.opened_at.hour();
        if (7..12).contains(&h) {
            "london_am".into()
        } else if (12..17).contains(&h) {
            "ny_overlap".into()
        } else if (0..7).contains(&h) {
            "asia".into()
        } else {
            "off_hours".into()
        }
    });
    println!();

    // Mesh vs roster
    let roster: Vec<_> = ordered
        .iter()
        .filter(|t| !t.strategy_name.starts_with("mh-"))
        .cloned()
        .collect();
    let mesh: Vec<_> = ordered
        .iter()
        .filter(|t| t.strategy_name.starts_with("mh-"))
        .cloned()
        .collect();
    println!("## Mesh vs named roster");
    score_slice("roster", &roster);
    score_slice("mesh", &mesh);
    println!();

    println!("## Mesh by horizon");
    mesh_by_horizon(&mesh);
    println!();

    println!("## Exits & risk (hard fills)");
    exits_and_risk(&ordered);
    println!();

    println!("## Would-have / regret OPE (credit assignment)");
    would_have_ope(&ordered);
    println!();

    println!("## Planned vs realized G/L");
    planned_vs_realized(&ordered);
    println!();

    println!("## Hard-fill path / decision context (trade archive v3+)");
    hard_fill_path_context(&ordered);
    println!();

    // Bootstrap CI on net
    let nets: Vec<f64> = ordered.iter().map(trade_net).collect();
    if let Some((lo, hi)) = bootstrap_mean_ci(&nets, 400, 0.95) {
        println!("## Bootstrap mean net (block=1, 400 resamples, 95% CI)");
        println!("mean={:.4} CI=[{:.4}, {:.4}]", sum_net / n, lo, hi);
        println!();
    }

    // Sample size guidance
    println!("## Hard-fill sample guidance");
    let mut by_arm: HashMap<String, usize> = HashMap::new();
    for t in &ordered {
        *by_arm.entry(t.strategy_name.clone()).or_default() += 1;
    }
    let need = 12usize;
    let thin = by_arm.iter().filter(|(_, n)| **n < need).count();
    println!(
        "arms with n<{need}: {thin} (stay near-neutral in ranking until min_hard_trades_for_rank)"
    );
    println!();

    // Kill criteria suggestions
    println!("## Kill criteria (OOS-style on full sample — use walk_forward / offline_brain_wf for true OOS)");
    for (name, cnt) in by_arm.iter() {
        let arm_trades: Vec<_> = ordered
            .iter()
            .filter(|t| &t.strategy_name == name)
            .cloned()
            .collect();
        let net: f64 = arm_trades.iter().map(trade_net).sum();
        if *cnt >= 8 && net <= 0.0 {
            println!("- DEMOTE candidate `{name}` n={cnt} net={net:.2}");
        }
    }
    println!();

    // I1
    let mut fails = Vec::new();
    if ordered.len() < 5 {
        fails.push("need ≥5 closed shadow trades".into());
    }
    if sum_net <= 0.0 {
        fails.push(format!("sum_net={sum_net:.2} ≤ 0 (cost-aware)"));
    }
    if max_dd > 15.0 {
        fails.push(format!("max_dd={max_dd:.2} > $15 soft bound"));
    }
    if wr < 0.40 && ordered.len() >= 10 {
        fails.push(format!("wr={:.0}% < 40% with n≥10", wr * 100.0));
    }
    if let Some(e) = ece {
        if e > 0.25 && with_outcome >= 8 {
            fails.push(format!("ECE={e:.3} > 0.25 with ≥8 joined hard fills"));
        }
    }
    // Concentration
    let mut by_sym_net: HashMap<String, f64> = HashMap::new();
    for t in &ordered {
        *by_sym_net.entry(t.symbol.as_str().to_string()).or_default() += trade_net(t);
    }
    if sum_net.abs() > 1e-9 {
        if let Some((sym, sn)) = by_sym_net
            .iter()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap_or(std::cmp::Ordering::Equal))
        {
            let share = sn.abs() / sum_net.abs();
            if share > 0.70 && ordered.len() >= 8 {
                fails.push(format!(
                    "single symbol `{sym}` carries {:.0}% of |sum_net|",
                    share * 100.0
                ));
            }
        }
    }

    println!("## Pre-live gate (I1)");
    if fails.is_empty() {
        println!("PASS — shadow net EV positive with bounded DD + calibration (still NO live).");
    } else {
        println!("FAIL:");
        for f in fails {
            println!("- {f}");
        }
    }
    Ok(())
}

fn blotter_stats(rows: &[ShadowTrade]) -> (f64, f64, u64, f64) {
    let mut equity = 0.0_f64;
    let mut peak = 0.0_f64;
    let mut max_dd = 0.0_f64;
    let mut sum_gross = 0.0;
    let mut sum_net = 0.0;
    let mut wins = 0u64;
    for t in rows {
        let g = trade_gross(t);
        let n = trade_net(t);
        sum_gross += g;
        sum_net += n;
        if n > 0.0 {
            wins += 1;
        }
        equity += n;
        peak = peak.max(equity);
        max_dd = max_dd.max(peak - equity);
    }
    (sum_gross, sum_net, wins, max_dd)
}

fn score_slice(label: &str, rows: &[ShadowTrade]) {
    if rows.is_empty() {
        println!("{label}: n=0");
        return;
    }
    let (g, n, w, dd) = blotter_stats(rows);
    let cnt = rows.len() as f64;
    println!(
        "{label}: n={} wr={:.1}% sum_net={:.2} avg_net={:.3} max_dd={:.2} gross={:.2}",
        rows.len(),
        w as f64 / cnt * 100.0,
        n,
        n / cnt,
        dd,
        g
    );
}

fn print_by_key(rows: &[ShadowTrade], key: impl Fn(&ShadowTrade) -> String) {
    let mut map: HashMap<String, (u64, f64, f64)> = HashMap::new();
    for t in rows {
        let e = map.entry(key(t)).or_insert((0, 0.0, 0.0));
        e.0 += 1;
        e.1 += trade_gross(t);
        e.2 += trade_net(t);
    }
    let mut v: Vec<_> = map.into_iter().collect();
    v.sort_by(|a, b| b.1 .2.partial_cmp(&a.1 .2).unwrap_or(std::cmp::Ordering::Equal));
    for (name, (cnt, g, net)) in v.iter().take(20) {
        println!("- `{name}` n={cnt} gross={g:.2} net={net:.2}");
    }
}

fn p0_latency_and_gaps(mids: &[TapeMid]) {
    println!("## P0 Latency & tick gaps");
    let mut lags: Vec<f64> = mids
        .iter()
        .map(|m| m.lag_ms as f64)
        .filter(|l| *l >= 0.0 && *l < 3_600_000.0)
        .collect();
    lags.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if lags.is_empty() {
        println!("latency=na");
    } else {
        println!(
            "lag_ms p50={:.0} p90={:.0} p95={:.0} p99={:.0} n={}",
            percentile(&lags, 0.50),
            percentile(&lags, 0.90),
            percentile(&lags, 0.95),
            percentile(&lags, 0.99),
            lags.len()
        );
    }
    let mut by_sym: HashMap<String, Vec<&TapeMid>> = HashMap::new();
    for m in mids {
        by_sym.entry(m.symbol.clone()).or_default().push(m);
    }
    let mut gaps = 0u64;
    let mut polls = 0u64;
    for series in by_sym.values() {
        let mut s = series.clone();
        s.sort_by_key(|m| m.ts_msc);
        for w in s.windows(2) {
            polls += 1;
            let dt = w[1].ts_msc - w[0].ts_msc;
            // gap if > 2.5s between polls (desk ~500ms)
            if dt > 2_500 {
                gaps += 1;
            }
        }
    }
    let gap_rate = if polls > 0 {
        gaps as f64 / polls as f64
    } else {
        0.0
    };
    println!("tick_gap_rate(>2.5s)={gap_rate:.3} gaps={gaps} intervals={polls}");
}

fn p0_spread_hist(mids: &[TapeMid], trades: &[ShadowTrade]) {
    println!("## P0 Spread at hard opens (realized)");
    let mut spreads = Vec::new();
    for t in trades {
        if let Some(m) = nearest_mid(mids, t.symbol.as_str(), t.opened_at.timestamp_millis(), 3_000)
        {
            if m.mid > 0.0 {
                spreads.push(m.spread / m.mid);
            }
        }
    }
    spreads.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if spreads.is_empty() {
        println!("spread=na (need ticks near opens)");
    } else {
        println!(
            "rel_spread n={} p50={:.6} p90={:.6} p95={:.6}",
            spreads.len(),
            percentile(&spreads, 0.50),
            percentile(&spreads, 0.90),
            percentile(&spreads, 0.95)
        );
    }
}

fn p0_miss_tp(trades: &[ShadowTrade]) {
    println!("## P0 Miss-TP / exit vs original TP");
    let mut misses = 0u64;
    let mut hitish = 0u64;
    let mut miss_abs = Vec::new();
    for t in trades {
        let tp = t.original_take_profit;
        if tp == 0.0 {
            continue;
        }
        let d = (t.exit - tp).abs();
        let scale = t.entry.abs().max(1e-9);
        let rel = d / scale;
        // "near TP" if within 2e-4 relative (FX) or tiny
        if rel < 2e-4 {
            hitish += 1;
        } else if t.exit_reason.contains("tp") || t.pnl_usd > 0.0 {
            misses += 1;
            miss_abs.push(d);
        }
    }
    let avg_miss = if miss_abs.is_empty() {
        0.0
    } else {
        miss_abs.iter().sum::<f64>() / miss_abs.len() as f64
    };
    println!("near_tp≈{hitish} missish={misses} avg_abs_miss={avg_miss:.6}");
}

fn p0_adverse_selection(mids: &[TapeMid], trades: &[ShadowTrade]) {
    println!("## P0 Adverse selection (next 3–5 mids after open)");
    let mut against = 0u64;
    let mut scored = 0u64;
    for t in trades {
        let open_ts = t.opened_at.timestamp_millis();
        let path: Vec<_> = mids
            .iter()
            .filter(|m| m.symbol == t.symbol.as_str() && m.ts_msc >= open_ts)
            .take(6)
            .collect();
        if path.len() < 4 {
            continue;
        }
        let entry_mid = path[0].mid;
        let later = path[3.min(path.len() - 1)].mid;
        let delta = later - entry_mid;
        let adverse = match t.side {
            Side::Buy => delta < 0.0,
            Side::Sell => delta > 0.0,
        };
        scored += 1;
        if adverse {
            against += 1;
        }
    }
    if scored == 0 {
        println!("adverse=na");
    } else {
        println!(
            "against_entry={against}/{scored} ({:.1}%)",
            against as f64 / scored as f64 * 100.0
        );
    }
}

fn nearest_mid<'a>(
    mids: &'a [TapeMid],
    symbol: &str,
    ts_msc: i64,
    window_ms: i64,
) -> Option<&'a TapeMid> {
    mids.iter()
        .filter(|m| m.symbol == symbol)
        .filter(|m| (m.ts_msc - ts_msc).abs() <= window_ms)
        .min_by_key(|m| (m.ts_msc - ts_msc).abs())
}

fn ece_by_family(signals: &[UnpackedSignal]) {
    let mut fams: HashMap<String, Vec<UnpackedSignal>> = HashMap::new();
    for s in signals.iter().filter(|s| s.outcome_pnl.is_some()) {
        let fam = if s.strategy.starts_with("mh-") {
            s.strategy
                .split('@')
                .next()
                .unwrap_or("mh")
                .to_string()
        } else {
            s.strategy.clone()
        };
        fams.entry(fam).or_default().push(s.clone());
    }
    println!("### ECE by family (joined)");
    for (fam, rows) in fams {
        match expected_calibration_error(&rows, 5) {
            Some(e) => println!("- `{fam}` n={} ECE={e:.3}", rows.len()),
            None => println!("- `{fam}` n={} ECE=na", rows.len()),
        }
    }
}

/// Compact offline market-state vector at hard opens (feeds future online features).
fn market_state_at_opens(mids: &[TapeMid], trades: &[ShadowTrade]) {
    println!("## Market state at hard opens (compact vector)");
    println!("fields: rvol_30s | spread_pctile | session | micro_range_pos");
    let mut shown = 0usize;
    for t in trades.iter().take(12) {
        let open_ts = t.opened_at.timestamp_millis();
        let series: Vec<_> = mids
            .iter()
            .filter(|m| m.symbol == t.symbol.as_str() && m.ts_msc <= open_ts)
            .collect();
        if series.len() < 10 {
            continue;
        }
        let window: Vec<_> = series
            .iter()
            .rev()
            .take(60)
            .copied()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let rvol = {
            let mut sum = 0.0;
            let mut n = 0usize;
            for w in window.windows(2) {
                let dt = (w[1].ts_msc - w[0].ts_msc) as f64 / 1000.0;
                if dt <= 0.0 || w[0].mid <= 0.0 {
                    continue;
                }
                let r = (w[1].mid - w[0].mid) / w[0].mid;
                sum += r * r / dt;
                n += 1;
            }
            if n >= 4 {
                (sum / n as f64).sqrt()
            } else {
                0.0
            }
        };
        let last = window.last().unwrap();
        let rel_sp = if last.mid > 0.0 {
            last.spread / last.mid
        } else {
            0.0
        };
        let mut hist: Vec<f64> = window
            .iter()
            .map(|m| if m.mid > 0.0 { m.spread / m.mid } else { 0.0 })
            .collect();
        hist.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let pct = hist
            .iter()
            .position(|x| *x >= rel_sp)
            .map(|i| i as f64 / hist.len().max(1) as f64)
            .unwrap_or(0.5);
        let hi = window.iter().map(|m| m.mid).fold(f64::MIN, f64::max);
        let lo = window.iter().map(|m| m.mid).fold(f64::MAX, f64::min);
        let range_pos = if hi > lo {
            (last.mid - lo) / (hi - lo)
        } else {
            0.5
        };
        let h = t.opened_at.hour();
        let session = if (7..12).contains(&h) {
            "london_am"
        } else if (12..17).contains(&h) {
            "ny_overlap"
        } else if (0..7).contains(&h) {
            "asia"
        } else {
            "off_hours"
        };
        println!(
            "- {} {} rvol={:.3e} spr_pct={:.2} sess={} range_pos={:.2} net={:.2}",
            t.strategy_name,
            t.symbol,
            rvol,
            pct,
            session,
            range_pos,
            trade_net(t)
        );
        shown += 1;
    }
    if shown == 0 {
        println!("(no opens with enough prior ticks)");
    }
}

fn mesh_by_horizon(mesh: &[ShadowTrade]) {
    let mut by: HashMap<String, Vec<ShadowTrade>> = HashMap::new();
    for t in mesh {
        let hz = t
            .strategy_name
            .rsplit_once('@')
            .map(|(_, h)| h.to_string())
            .unwrap_or_else(|| "na".into());
        by.entry(hz).or_default().push(t.clone());
    }
    let mut keys: Vec<_> = by.keys().cloned().collect();
    keys.sort();
    for k in keys {
        score_slice(&format!("hz@{k}"), &by[&k]);
    }
}

fn exits_and_risk(trades: &[ShadowTrade]) {
    println!("### By exit_reason");
    print_by_key(trades, |t| t.exit_reason.clone());
    let soft_bank: Vec<_> = trades
        .iter()
        .filter(|t| t.exit_reason.contains("soft") || t.exit_reason.contains("scale"))
        .cloned()
        .collect();
    let hard_sl_tp: Vec<_> = trades
        .iter()
        .filter(|t| {
            t.exit_reason == "tp"
                || t.exit_reason == "sl"
                || t.exit_reason.contains("take")
                || t.exit_reason.contains("stop")
        })
        .cloned()
        .collect();
    let time_exits: Vec<_> = trades
        .iter()
        .filter(|t| t.exit_reason.contains("time") || t.exit_reason.contains("max_hold"))
        .cloned()
        .collect();
    score_slice("soft_bank_or_scale", &soft_bank);
    score_slice("hard_sl_tp", &hard_sl_tp);
    score_slice("time_exits", &time_exits);
    // Rough hold-time risk: avg hold secs vs max_hold
    let mut holds = Vec::new();
    for t in trades {
        let secs = (t.closed_at - t.opened_at).num_seconds().max(0) as f64;
        holds.push(secs);
    }
    holds.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if !holds.is_empty() {
        println!(
            "hold_secs p50={:.0} p90={:.0} (risk: longer holds → more path / swap exposure)",
            percentile(&holds, 0.50),
            percentile(&holds, 0.90)
        );
    }
}

fn would_have_ope(trades: &[ShadowTrade]) {
    let mut with = 0u64;
    let mut regret_sum = 0.0;
    let mut would_better = 0u64;
    let mut early_cut_cost = 0.0;
    for t in trades {
        let Some(would) = t.would_have_pnl else {
            continue;
        };
        with += 1;
        let actual = trade_net(t);
        let regret = t.regret_usd.unwrap_or(would - actual);
        regret_sum += regret;
        if would > actual + 1e-9 {
            would_better += 1;
            early_cut_cost += would - actual;
        }
        println!(
            "- {} {} status={} actual={:.2} would={:.2} regret={:.2}",
            t.strategy_name,
            t.symbol,
            t.would_have_status,
            actual,
            would,
            regret
        );
    }
    if with == 0 {
        println!("(no would-have tracks resolved yet — credit assignment waits on early exits)");
    } else {
        println!(
            "resolved={with} mean_regret={:.3} would_better={would_better} early_cut_cost={:.2}",
            regret_sum / with as f64,
            early_cut_cost
        );
        println!(
            "note: use would-have as offline OPE labels; do not let soft regret drive live ranking"
        );
    }
}

fn hard_fill_path_context(trades: &[ShadowTrade]) {
    let with_path = trades.iter().filter(|t| !t.path_mids.is_empty()).count();
    let with_p = trades.iter().filter(|t| t.decision_p_hat > 1e-6).count();
    println!(
        "trades_with_path_mids={with_path}/{} with_decision_p={with_p}",
        trades.len()
    );
    let mut shown = 0usize;
    for t in trades.iter().rev() {
        if shown >= 8 {
            break;
        }
        if t.path_mids.is_empty() && t.decision_p_hat <= 1e-6 {
            continue;
        }
        println!(
            "- {} {} path_n={} rvol={:.3e} mom={:.3e} adv3={:.2} spr={:.5} lag_ms={} p̂={:.2} explore={} net={:.2}",
            t.strategy_name,
            t.symbol,
            t.path_mids.len(),
            t.path_rvol,
            t.path_mom,
            t.adverse_3,
            t.open_rel_spread,
            t.open_lag_ms,
            t.decision_p_hat,
            t.explore_kind,
            trade_net(t)
        );
        shown += 1;
    }
    if shown == 0 {
        println!("(no v3 path/decision fields yet — new hard closes will populate)");
    }
}

fn planned_vs_realized(trades: &[ShadowTrade]) {
    let mut g_plan = 0.0;
    let mut l_plan = 0.0;
    let mut g_hit = 0u64;
    let mut l_hit = 0u64;
    for t in trades {
        g_plan += t.target_profit_usd;
        l_plan += t.max_loss_usd;
        let n = trade_net(t);
        if n > 0.0 {
            g_hit += 1;
        } else {
            l_hit += 1;
        }
    }
    let n = trades.len() as f64;
    if n < 1.0 {
        println!("(no trades)");
        return;
    }
    println!(
        "avg_planned_G={:.2} avg_planned_L={:.2} win_n={g_hit} loss_n={l_hit}",
        g_plan / n,
        l_plan / n
    );
    let avg_win: f64 = trades
        .iter()
        .map(trade_net)
        .filter(|x| *x > 0.0)
        .sum::<f64>()
        / g_hit.max(1) as f64;
    let avg_loss: f64 = trades
        .iter()
        .map(trade_net)
        .filter(|x| *x <= 0.0)
        .sum::<f64>()
        / l_hit.max(1) as f64;
    println!("avg_realized_win={avg_win:.3} avg_realized_loss={avg_loss:.3}");
}

fn bootstrap_mean_ci(xs: &[f64], resamples: usize, level: f64) -> Option<(f64, f64)> {
    if xs.len() < 3 {
        return None;
    }
    let mut means = Vec::with_capacity(resamples);
    let mut state = 0xC0FFEE_u64;
    for _ in 0..resamples {
        let mut s = 0.0;
        for _ in 0..xs.len() {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1);
            let idx = (state >> 33) as usize % xs.len();
            s += xs[idx];
        }
        means.push(s / xs.len() as f64);
    }
    means.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let alpha = (1.0 - level) / 2.0;
    let lo = percentile(&means, alpha);
    let hi = percentile(&means, 1.0 - alpha);
    Some((lo, hi))
}
