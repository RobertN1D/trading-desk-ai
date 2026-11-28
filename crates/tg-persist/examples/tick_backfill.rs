//! Synthetic multi-session tick backfill into `archive/ticks` (roadmap F1).
//!
//! Not broker history — generates walking mids so research/replay have >1 session-day
//! of tape when the live MT5 book is quiet. Real importer can replace this later.
//!
//! ```text
//! cargo run -p tg-persist --example tick_backfill -- <archive_dir> [days=5]
//! ```

use chrono::{Duration, TimeZone, Utc};
use std::env;
use std::path::PathBuf;
use tg_core::{Symbol, Tick};
use tg_persist::CompactArchive;

fn quote(sym: &str) -> (f64, f64) {
    match sym {
        ".DXA-" => (105.4, 0.02),
        "XAUUSD" => (2650.0, 0.30),
        "EURUSD" => (1.085, 0.00012),
        "GBPUSD" => (1.265, 0.00015),
        "XAGUSD" => (31.4, 0.025),
        "USDJPY" => (151.2, 0.012),
        "UKOIL.sp" => (72.5, 0.03),
        _ => (100.0, 0.02),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/runtime/archive"));
    let days: i64 = env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5)
        .clamp(1, 30);

    let symbols = [
        ".DXA-", "XAUUSD", "EURUSD", "GBPUSD", "XAGUSD", "USDJPY", "UKOIL.sp",
    ];
    let mut arch = CompactArchive::open(&root)?;
    let mut n = 0u64;
    let start = Utc::now() - Duration::days(days);
    // One poll every 2s over each UTC session window 12:00–20:00 for `days` days.
    for d in 0..days {
        let day0 = start + Duration::days(d);
        let sess = day0
            .date_naive()
            .and_hms_opt(12, 0, 0)
            .unwrap();
        let sess = Utc.from_utc_datetime(&sess);
        for step in 0..(8 * 3600 / 2) {
            let ts = sess + Duration::seconds(step * 2);
            let mut batch = Vec::with_capacity(symbols.len());
            for (i, sym) in symbols.iter().enumerate() {
                let (base, spread) = quote(sym);
                let phase = (step as f64) * (0.11 + i as f64 * 0.03) + d as f64;
                let mid = base * (1.0 + 0.0004 * phase.sin() + 0.0002 * (phase * 0.2).cos());
                batch.push(Tick {
                    symbol: Symbol::new(*sym),
                    ts_exch: ts,
                    ts_local: ts,
                    bid: mid - spread * 0.5,
                    ask: mid + spread * 0.5,
                });
            }
            arch.push_ticks(&batch)?;
            n += batch.len() as u64;
        }
        let _ = arch.flush();
        println!("day {} flushed (~{} ticks cumulative)", d + 1, n);
    }
    let _ = arch.flush();
    let disk = arch.disk_stats()?;
    println!(
        "backfill done archive={} ticks_written={} tick_parts={} tick_bytes={}",
        root.display(),
        n,
        disk.tick_parts,
        disk.tick_bytes
    );
    Ok(())
}
