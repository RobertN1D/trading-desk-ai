//! A1 offline mom-floor retune from archived ticks (anti-overfit).
//!
//! Reports |mom| percentiles and pass rates vs current family floors using
//! σ-adaptive clamps — does **not** recommend blindly lowering constants.
//!
//! ```text
//! cargo run -p tg-persist --example mom_floor_report -- %LOCALAPPDATA%/mt5-scalp-desk/archive
//! ```

use std::collections::HashMap;
use std::path::PathBuf;

use tg_persist::CompactArchive;

const WINDOWS: &[u32] = &[5, 8, 30, 60];
/// Symbol-scaled bases matching impulse / mean-revert / mesh impulse (pre-σ).
const BASE_FLOORS: &[(&str, f64)] = &[
    ("impulse-base", 1.2e-5),
    ("mean-revert-base", 2.5e-5),
    ("mh-impulse-base", 1e-5),
    ("mh-burst-base", 5e-5),
];
const MOM_Z: f64 = 1.5;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| {
        let mut p = dirs_fallback();
        p.push("archive");
        p.to_string_lossy().into()
    }));
    println!("# Mom floor report (A1 — anti-overfit)");
    println!("archive=`{}`", root.display());
    let arch = CompactArchive::open(&root)?;
    let mids = arch.load_mids(None, 400_000)?;
    println!("ticks_loaded={}", mids.len());
    if mids.len() < 50 {
        println!("need more ticks — run the shadow desk through a moving session");
        return Ok(());
    }

    let mut by_sym: HashMap<String, Vec<(i64, f64)>> = HashMap::new();
    for m in &mids {
        by_sym
            .entry(m.symbol.clone())
            .or_default()
            .push((m.ts_msc, m.mid));
    }

    for (sym, series) in &by_sym {
        if series.len() < 40 {
            continue;
        }
        let sigma = sigma_per_sec(series);
        println!();
        println!("## {sym} n={} sigma_per_sec={}", series.len(), fmt_opt(sigma));
        for &secs in WINDOWS {
            let mut abs_moms: Vec<f64> = Vec::new();
            for i in 0..series.len() {
                let now = series[i];
                let target = now.0.saturating_sub(secs as i64 * 1000);
                let mut prev = series[0].1;
                for j in (0..i).rev() {
                    if series[j].0 <= target {
                        prev = series[j].1;
                        break;
                    }
                    prev = series[j].1;
                }
                if prev > 0.0 {
                    abs_moms.push(((now.1 - prev) / prev).abs());
                }
            }
            abs_moms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            if abs_moms.is_empty() {
                continue;
            }
            let p50 = percentile(&abs_moms, 0.50);
            let p90 = percentile(&abs_moms, 0.90);
            let p95 = percentile(&abs_moms, 0.95);
            println!(
                "  window={secs:>3}s |mom| p50={p50:.2e} p90={p90:.2e} p95={p95:.2e}"
            );
            for (name, base) in BASE_FLOORS {
                let scale = symbol_scale(sym);
                let scaled = base * scale;
                let floor = match sigma {
                    Some(s) if s > 0.0 => {
                        (MOM_Z * s * (secs as f64).sqrt()).clamp(scaled * 0.6, scaled * 1.8)
                    }
                    _ => scaled,
                };
                let pass = abs_moms.iter().filter(|m| **m >= floor).count() as f64
                    / abs_moms.len() as f64;
                println!(
                    "    {name}: floor={floor:.2e} (base×scale={scaled:.2e}) pass={:.1}%",
                    pass * 100.0
                );
            }
        }
    }

    println!();
    println!("## Guidance (anti-overfit)");
    println!("- Do **not** lower BASE floors just to raise pass% on flat/weekend tape.");
    println!("- Prefer σ-adaptive clamp [0.6, 1.8]×base; require real |mom| ≥ floor.");
    println!("- Promote arms only when OOS net EV > 0 after costs (walk_forward / I1).");
    Ok(())
}

fn sigma_per_sec(series: &[(i64, f64)]) -> Option<f64> {
    let n = series.len();
    if n < 10 {
        return None;
    }
    let last_ts = series[n - 1].0;
    let cutoff = last_ts.saturating_sub(120_000);
    let mut sum_r2 = 0.0;
    let mut sum_dt = 0.0;
    let mut used = 0usize;
    for i in (1..n).rev() {
        if series[i - 1].0 < cutoff {
            break;
        }
        let dt = (series[i].0 - series[i - 1].0) as f64 / 1000.0;
        let prev = series[i - 1].1;
        if dt <= 0.0 || prev <= 0.0 {
            continue;
        }
        let r = (series[i].1 - prev) / prev;
        sum_r2 += r * r;
        sum_dt += dt;
        used += 1;
    }
    if used < 8 || sum_dt <= 0.0 {
        None
    } else {
        Some((sum_r2 / sum_dt).sqrt())
    }
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn symbol_scale(sym: &str) -> f64 {
    let s = sym.to_ascii_uppercase();
    if s.starts_with("XAU") {
        1.5
    } else if s.starts_with("XAG") {
        1.7
    } else if s.contains("OIL") || s.starts_with("XTI") || s.starts_with("XBR") {
        1.8
    } else if s.contains("DXA") {
        0.8
    } else {
        1.0
    }
}

fn fmt_opt(v: Option<f64>) -> String {
    match v {
        Some(x) => format!("{x:.3e}"),
        None => "na".into(),
    }
}

fn dirs_fallback() -> PathBuf {
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(p).join("mt5-scalp-desk");
    }
    PathBuf::from("target/runtime")
}
