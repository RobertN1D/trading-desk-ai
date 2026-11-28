//! Expand compact ZSTD parts → JSONL, then (optionally) Parquet via Python.
//!
//! ```text
//! cargo run -p tg-persist --example export_parquet -- %LOCALAPPDATA%/mt5-scalp-desk/archive
//! python tools/jsonl_to_parquet.py archive/export/signals.jsonl archive/parquet/signals.parquet
//! ```

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;

use tg_persist::{read_signal_part, read_tick_part, read_trade_part};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "target/runtime/archive".into()),
    );
    let out = root.join("export");
    fs::create_dir_all(&out)?;

    let mut sig_out = BufWriter::new(File::create(out.join("signals.jsonl"))?);
    let mut sig_n = 0u64;
    let sig_dir = root.join("signals");
    if sig_dir.is_dir() {
        let mut parts: Vec<_> = fs::read_dir(&sig_dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("zst"))
            .collect();
        parts.sort();
        for p in parts {
            // v1 signal parts (pre-enrichment) don't decode with the v2 layout — skip, don't abort.
            let part = match read_signal_part(&p) {
                Ok(part) => part,
                Err(e) => {
                    eprintln!("skip signal part {} (old layout?): {e}", p.display());
                    continue;
                }
            };
            for r in &part.rows {
                let strat = part
                    .strategies
                    .get(r.strategy_idx as usize)
                    .map(|s| s.as_str())
                    .unwrap_or("?");
                let sym = part
                    .symbols
                    .get(r.symbol_idx as usize)
                    .map(|s| s.as_str())
                    .unwrap_or("?");
                let side = if r.side == 0 { "BUY" } else { "SELL" };
                writeln!(
                    sig_out,
                    "{{\"ts_msc\":{},\"strategy\":\"{}\",\"symbol\":\"{}\",\"side\":\"{}\",\"confidence\":{},\"entry\":{},\"stop_loss\":{},\"take_profit\":{},\"reward_risk\":{},\"target_profit_usd\":{},\"max_loss_usd\":{},\"est_secs_to_target\":{},\"mid\":{},\"mom\":{},\"rel_spread\":{},\"selected\":{}}}",
                    r.ts_msc,
                    strat,
                    sym,
                    side,
                    r.confidence,
                    r.entry,
                    r.stop_loss,
                    r.take_profit,
                    r.reward_risk,
                    r.target_profit_usd,
                    r.max_loss_usd,
                    r.est_secs_to_target,
                    r.mid,
                    r.mom,
                    r.rel_spread,
                    r.selected
                )?;
                sig_n += 1;
            }
        }
    }
    sig_out.flush()?;

    let mut trade_out = BufWriter::new(File::create(out.join("trades.jsonl"))?);
    let mut trade_n = 0u64;
    let trade_dir = root.join("trades");
    if trade_dir.is_dir() {
        let mut parts: Vec<_> = fs::read_dir(&trade_dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("zst"))
            .collect();
        parts.sort();
        for p in parts {
            let part = read_trade_part(&p)?;
            for r in &part.rows {
                let strat = part
                    .strategies
                    .get(r.strategy_idx as usize)
                    .map(|s| s.as_str())
                    .unwrap_or("?");
                let sym = part
                    .symbols
                    .get(r.symbol_idx as usize)
                    .map(|s| s.as_str())
                    .unwrap_or("?");
                let reason = part
                    .exit_reasons
                    .get(r.exit_reason_idx as usize)
                    .map(|s| s.as_str())
                    .unwrap_or("?");
                let would = part
                    .would_statuses
                    .get(r.would_status_idx as usize)
                    .map(|s| s.as_str())
                    .unwrap_or("?");
                let side = if r.side == 0 { "BUY" } else { "SELL" };
                writeln!(
                    trade_out,
                    "{{\"opened_at_msc\":{},\"closed_at_msc\":{},\"strategy\":\"{}\",\"symbol\":\"{}\",\"side\":\"{}\",\"qty\":{},\"entry\":{},\"exit\":{},\"pnl_usd\":{},\"exit_reason\":\"{}\",\"would_have_status\":\"{}\",\"would_have_pnl\":{},\"regret_usd\":{}}}",
                    r.opened_at_msc,
                    r.closed_at_msc,
                    strat,
                    sym,
                    side,
                    r.qty,
                    r.entry,
                    r.exit,
                    r.pnl_usd,
                    reason,
                    would,
                    r.would_have_pnl.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
                    r.regret_usd.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
                )?;
                trade_n += 1;
            }
        }
    }
    trade_out.flush()?;

    let mut tick_out = BufWriter::new(File::create(out.join("ticks.jsonl"))?);
    let mut tick_n = 0u64;
    let tick_dir = root.join("ticks");
    if tick_dir.is_dir() {
        let mut parts: Vec<_> = fs::read_dir(&tick_dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("zst"))
            .collect();
        parts.sort();
        for p in parts {
            let part = read_tick_part(&p)?;
            for r in &part.rows {
                let sym = part
                    .symbols
                    .get(r.symbol_idx as usize)
                    .map(|s| s.as_str())
                    .unwrap_or("?");
                let mid = (r.bid + r.ask) * 0.5;
                let spread = (r.ask - r.bid).max(0.0);
                writeln!(
                    tick_out,
                    "{{\"ts_exch_msc\":{},\"ts_local_msc\":{},\"symbol\":\"{}\",\"bid\":{},\"ask\":{},\"mid\":{},\"spread\":{}}}",
                    r.ts_exch_msc, r.ts_local_msc, sym, r.bid, r.ask, mid, spread
                )?;
                tick_n += 1;
            }
        }
    }
    tick_out.flush()?;

    println!("wrote {sig_n} signals → {}", out.join("signals.jsonl").display());
    println!("wrote {trade_n} trades  → {}", out.join("trades.jsonl").display());
    println!("wrote {tick_n} ticks   → {}", out.join("ticks.jsonl").display());
    println!(
        "next: python tools/jsonl_to_parquet.py {} {}",
        out.join("signals.jsonl").display(),
        root.join("parquet").join("signals.parquet").display()
    );
    Ok(())
}
