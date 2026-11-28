//! Compact learning archive — keep **all** signals/trades, use far less disk.
//!
//! Design:
//! - High-volume rows (signals every poll) go to ZSTD-compressed parts with a
//!   per-part string dictionary (strategy/symbol). Columnar-friendly packing.
//! - Rare events stay in lean SQLite (no duplicated JSON payloads).
//! - Parts are append-only files under `archive_dir/signals/` and can be
//!   converted to Parquet later (`tools/parts_to_parquet.py`) for analytics.
//!
//! Why not write Parquet every flush? Arrow/Parquet deps are heavy for the hot
//! path; ZSTD+dictionary already gets ~20–50× vs SQLite+JSON for this data.
//! Parquet export is offline / batch.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tg_core::{ShadowTrade, Side, Signal, Tick, TgError, TgResult};

/// Signal parts: v2 mid/mom/rel_spread/selected; v3 +calibrated_p; v4 +market-state (dual-read older).
const SIGNAL_ARCHIVE_VERSION: u32 = 4;
/// Trade parts: v1 legacy pnl-only; v2 +gross/costs/net; v3 +path/decision context.
const TRADE_ARCHIVE_VERSION: u32 = 3;
/// Tick parts stay layout-stable; version stamp for manifests.
const TICK_ARCHIVE_VERSION: u32 = 1;
const DEFAULT_FLUSH_ROWS: usize = 4_000;
const DEFAULT_TICK_FLUSH_ROWS: usize = 2_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackedSignal {
    pub id: [u8; 16],
    pub strategy_idx: u16,
    pub symbol_idx: u16,
    pub side: u8, // 0=Buy 1=Sell
    pub confidence: f32,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub reward_risk: f32,
    pub target_profit_usd: f32,
    pub max_loss_usd: f32,
    pub est_secs_to_target: f32,
    pub ts_msc: i64,
    /// Opportunity mid at signal time (defaults to `entry` when not enriched).
    pub mid: f32,
    /// Fractional mid change vs prior poll (0 when not enriched).
    pub mom: f32,
    /// Ask-bid / mid (0 when not enriched).
    pub rel_spread: f32,
    /// 1 if this signal was the one the desk opened this cycle, else 0.
    pub selected: u8,
    /// Brain calibrated p̂ at emit time (0 when unknown / pre-v3 parts).
    pub calibrated_p: f32,
    /// Short-horizon realized vol (frac / √s proxy) at emit; 0 = unknown.
    pub rvol: f32,
    /// Relative-spread percentile vs recent history on that symbol (0–1).
    pub spread_pctile: f32,
    /// Session bucket: 0=asia 1=london_am 2=ny_overlap 3=off_hours.
    pub session: u8,
    /// Position in recent micro-range [0,1]; 0.5 = mid / unknown.
    pub range_pos: f32,
    /// Arm win/loss streak at emit (signed; 0 = flat / unknown).
    pub arm_streak: f32,
    /// Fraction of watchlist opps agreeing with this signal's mom sign (0–1).
    pub cross_agree: f32,
    /// 0=greedy 1=ucb_pull 2=challenger_force.
    pub explore_kind: u8,
}

/// v1 on-disk row (no mid/mom/rel_spread/selected/calibrated_p).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackedSignalV1 {
    pub id: [u8; 16],
    pub strategy_idx: u16,
    pub symbol_idx: u16,
    pub side: u8,
    pub confidence: f32,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub reward_risk: f32,
    pub target_profit_usd: f32,
    pub max_loss_usd: f32,
    pub est_secs_to_target: f32,
    pub ts_msc: i64,
}

/// v2 on-disk row (no calibrated_p) — kept only for dual-read of older parts.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackedSignalV2 {
    pub id: [u8; 16],
    pub strategy_idx: u16,
    pub symbol_idx: u16,
    pub side: u8,
    pub confidence: f32,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub reward_risk: f32,
    pub target_profit_usd: f32,
    pub max_loss_usd: f32,
    pub est_secs_to_target: f32,
    pub ts_msc: i64,
    pub mid: f32,
    pub mom: f32,
    pub rel_spread: f32,
    pub selected: u8,
}

/// v3 on-disk row (no market-state) — dual-read only.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackedSignalV3 {
    pub id: [u8; 16],
    pub strategy_idx: u16,
    pub symbol_idx: u16,
    pub side: u8,
    pub confidence: f32,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub reward_risk: f32,
    pub target_profit_usd: f32,
    pub max_loss_usd: f32,
    pub est_secs_to_target: f32,
    pub ts_msc: i64,
    pub mid: f32,
    pub mom: f32,
    pub rel_spread: f32,
    pub selected: u8,
    pub calibrated_p: f32,
}

fn packed_state_defaults() -> (f32, f32, u8, f32, f32, f32, u8) {
    (0.0, 0.0, 3, 0.5, 0.0, 0.5, 0)
}

impl From<PackedSignalV1> for PackedSignal {
    fn from(r: PackedSignalV1) -> Self {
        let (rvol, spread_pctile, session, range_pos, arm_streak, cross_agree, explore_kind) =
            packed_state_defaults();
        Self {
            id: r.id,
            strategy_idx: r.strategy_idx,
            symbol_idx: r.symbol_idx,
            side: r.side,
            confidence: r.confidence,
            entry: r.entry,
            stop_loss: r.stop_loss,
            take_profit: r.take_profit,
            reward_risk: r.reward_risk,
            target_profit_usd: r.target_profit_usd,
            max_loss_usd: r.max_loss_usd,
            est_secs_to_target: r.est_secs_to_target,
            ts_msc: r.ts_msc,
            mid: r.entry as f32,
            mom: 0.0,
            rel_spread: 0.0,
            selected: 0,
            calibrated_p: 0.0,
            rvol,
            spread_pctile,
            session,
            range_pos,
            arm_streak,
            cross_agree,
            explore_kind,
        }
    }
}

impl From<PackedSignalV2> for PackedSignal {
    fn from(r: PackedSignalV2) -> Self {
        let (rvol, spread_pctile, session, range_pos, arm_streak, cross_agree, explore_kind) =
            packed_state_defaults();
        Self {
            id: r.id,
            strategy_idx: r.strategy_idx,
            symbol_idx: r.symbol_idx,
            side: r.side,
            confidence: r.confidence,
            entry: r.entry,
            stop_loss: r.stop_loss,
            take_profit: r.take_profit,
            reward_risk: r.reward_risk,
            target_profit_usd: r.target_profit_usd,
            max_loss_usd: r.max_loss_usd,
            est_secs_to_target: r.est_secs_to_target,
            ts_msc: r.ts_msc,
            mid: r.mid,
            mom: r.mom,
            rel_spread: r.rel_spread,
            selected: r.selected,
            calibrated_p: 0.0,
            rvol,
            spread_pctile,
            session,
            range_pos,
            arm_streak,
            cross_agree,
            explore_kind,
        }
    }
}

impl From<PackedSignalV3> for PackedSignal {
    fn from(r: PackedSignalV3) -> Self {
        let (rvol, spread_pctile, session, range_pos, arm_streak, cross_agree, explore_kind) =
            packed_state_defaults();
        Self {
            id: r.id,
            strategy_idx: r.strategy_idx,
            symbol_idx: r.symbol_idx,
            side: r.side,
            confidence: r.confidence,
            entry: r.entry,
            stop_loss: r.stop_loss,
            take_profit: r.take_profit,
            reward_risk: r.reward_risk,
            target_profit_usd: r.target_profit_usd,
            max_loss_usd: r.max_loss_usd,
            est_secs_to_target: r.est_secs_to_target,
            ts_msc: r.ts_msc,
            mid: r.mid,
            mom: r.mom,
            rel_spread: r.rel_spread,
            selected: r.selected,
            calibrated_p: r.calibrated_p,
            rvol,
            spread_pctile,
            session,
            range_pos,
            arm_streak,
            cross_agree,
            explore_kind,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SignalPartV1 {
    pub version: u32,
    pub written_at: DateTime<Utc>,
    pub strategies: Vec<String>,
    pub symbols: Vec<String>,
    pub rows: Vec<PackedSignalV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SignalPartV2 {
    pub version: u32,
    pub written_at: DateTime<Utc>,
    pub strategies: Vec<String>,
    pub symbols: Vec<String>,
    pub rows: Vec<PackedSignalV2>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SignalPartV3 {
    pub version: u32,
    pub written_at: DateTime<Utc>,
    pub strategies: Vec<String>,
    pub symbols: Vec<String>,
    pub rows: Vec<PackedSignalV3>,
}

/// Decoded signal row with dictionary names expanded (offline join / ECE).
#[derive(Debug, Clone)]
pub struct UnpackedSignal {
    pub id: [u8; 16],
    pub strategy: String,
    pub symbol: String,
    pub side: u8,
    pub confidence: f32,
    pub calibrated_p: f32,
    pub entry: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub reward_risk: f32,
    pub target_profit_usd: f32,
    pub max_loss_usd: f32,
    pub est_secs_to_target: f32,
    pub ts_msc: i64,
    pub mid: f32,
    pub mom: f32,
    pub rel_spread: f32,
    pub selected: bool,
    pub rvol: f32,
    pub spread_pctile: f32,
    pub session: u8,
    pub range_pos: f32,
    pub arm_streak: f32,
    pub cross_agree: f32,
    pub explore_kind: u8,
    /// Filled by offline join to a closed trade (net PnL); None until joined.
    pub outcome_pnl: Option<f64>,
}

/// Optional per-signal context the engine can attach when archiving.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalEnrich {
    pub mid: f32,
    pub mom: f32,
    pub rel_spread: f32,
    pub selected: bool,
    pub calibrated_p: f32,
    pub rvol: f32,
    pub spread_pctile: f32,
    pub session: u8,
    pub range_pos: f32,
    pub arm_streak: f32,
    pub cross_agree: f32,
    pub explore_kind: u8,
}

impl SignalEnrich {
    /// Fallback when only a `Signal` is available: mid=entry, mom=0, rel_spread=0, selected=0.
    pub fn from_signal(signal: &Signal) -> Self {
        Self {
            mid: signal.entry as f32,
            mom: 0.0,
            rel_spread: 0.0,
            selected: false,
            calibrated_p: 0.0,
            rvol: 0.0,
            spread_pctile: 0.0,
            session: 3,
            range_pos: 0.5,
            arm_streak: 0.0,
            cross_agree: 0.5,
            explore_kind: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalPart {
    pub version: u32,
    pub written_at: DateTime<Utc>,
    pub strategies: Vec<String>,
    pub symbols: Vec<String>,
    pub rows: Vec<PackedSignal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackedTrade {
    pub id: [u8; 16],
    pub strategy_idx: u16,
    pub symbol_idx: u16,
    pub side: u8,
    pub qty: f32,
    pub entry: f64,
    pub exit: f64,
    pub pnl_usd: f32,
    pub exit_reason_idx: u16,
    pub opened_at_msc: i64,
    pub closed_at_msc: i64,
    pub original_sl: f64,
    pub original_tp: f64,
    pub target_profit_usd: f32,
    pub max_loss_usd: f32,
    pub max_hold_seconds: u32,
    pub would_status_idx: u16,
    pub would_have_pnl: Option<f32>,
    pub regret_usd: Option<f32>,
    /// Pre-cost gross (v2+). Legacy v1 unpack copies `pnl_usd`.
    pub gross_pnl_usd: f32,
    /// Round-trip costs charged at close (v2+).
    pub costs_usd: f32,
    /// Post-cost net (v2+). Legacy v1 unpack copies `pnl_usd`.
    pub net_pnl_usd: f32,
    /// Recent mid path during hold (v3+).
    pub path_mids: Vec<f32>,
    pub path_rvol: f32,
    pub path_mom: f32,
    pub adverse_3: f32,
    pub open_rel_spread: f32,
    pub open_lag_ms: i32,
    pub decision_p_hat: f32,
    pub explore_kind: u8,
}

/// Pre-cost trade row (no gross/costs/net) — dual-read only.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackedTradeV1 {
    pub id: [u8; 16],
    pub strategy_idx: u16,
    pub symbol_idx: u16,
    pub side: u8,
    pub qty: f32,
    pub entry: f64,
    pub exit: f64,
    pub pnl_usd: f32,
    pub exit_reason_idx: u16,
    pub opened_at_msc: i64,
    pub closed_at_msc: i64,
    pub original_sl: f64,
    pub original_tp: f64,
    pub target_profit_usd: f32,
    pub max_loss_usd: f32,
    pub max_hold_seconds: u32,
    pub would_status_idx: u16,
    pub would_have_pnl: Option<f32>,
    pub regret_usd: Option<f32>,
}

fn trade_path_defaults() -> (Vec<f32>, f32, f32, f32, f32, i32, f32, u8) {
    (Vec::new(), 0.0, 0.0, 0.0, 0.0, 0, 0.0, 0)
}

impl From<PackedTradeV1> for PackedTrade {
    fn from(r: PackedTradeV1) -> Self {
        let (path_mids, path_rvol, path_mom, adverse_3, open_rel_spread, open_lag_ms, decision_p_hat, explore_kind) =
            trade_path_defaults();
        Self {
            id: r.id,
            strategy_idx: r.strategy_idx,
            symbol_idx: r.symbol_idx,
            side: r.side,
            qty: r.qty,
            entry: r.entry,
            exit: r.exit,
            pnl_usd: r.pnl_usd,
            exit_reason_idx: r.exit_reason_idx,
            opened_at_msc: r.opened_at_msc,
            closed_at_msc: r.closed_at_msc,
            original_sl: r.original_sl,
            original_tp: r.original_tp,
            target_profit_usd: r.target_profit_usd,
            max_loss_usd: r.max_loss_usd,
            max_hold_seconds: r.max_hold_seconds,
            would_status_idx: r.would_status_idx,
            would_have_pnl: r.would_have_pnl,
            regret_usd: r.regret_usd,
            gross_pnl_usd: r.pnl_usd,
            costs_usd: 0.0,
            net_pnl_usd: r.pnl_usd,
            path_mids,
            path_rvol,
            path_mom,
            adverse_3,
            open_rel_spread,
            open_lag_ms,
            decision_p_hat,
            explore_kind,
        }
    }
}

/// v2 on-disk row (no path/decision context) — dual-read only.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackedTradeV2 {
    pub id: [u8; 16],
    pub strategy_idx: u16,
    pub symbol_idx: u16,
    pub side: u8,
    pub qty: f32,
    pub entry: f64,
    pub exit: f64,
    pub pnl_usd: f32,
    pub exit_reason_idx: u16,
    pub opened_at_msc: i64,
    pub closed_at_msc: i64,
    pub original_sl: f64,
    pub original_tp: f64,
    pub target_profit_usd: f32,
    pub max_loss_usd: f32,
    pub max_hold_seconds: u32,
    pub would_status_idx: u16,
    pub would_have_pnl: Option<f32>,
    pub regret_usd: Option<f32>,
    pub gross_pnl_usd: f32,
    pub costs_usd: f32,
    pub net_pnl_usd: f32,
}

impl From<PackedTradeV2> for PackedTrade {
    fn from(r: PackedTradeV2) -> Self {
        let (path_mids, path_rvol, path_mom, adverse_3, open_rel_spread, open_lag_ms, decision_p_hat, explore_kind) =
            trade_path_defaults();
        Self {
            id: r.id,
            strategy_idx: r.strategy_idx,
            symbol_idx: r.symbol_idx,
            side: r.side,
            qty: r.qty,
            entry: r.entry,
            exit: r.exit,
            pnl_usd: r.pnl_usd,
            exit_reason_idx: r.exit_reason_idx,
            opened_at_msc: r.opened_at_msc,
            closed_at_msc: r.closed_at_msc,
            original_sl: r.original_sl,
            original_tp: r.original_tp,
            target_profit_usd: r.target_profit_usd,
            max_loss_usd: r.max_loss_usd,
            max_hold_seconds: r.max_hold_seconds,
            would_status_idx: r.would_status_idx,
            would_have_pnl: r.would_have_pnl,
            regret_usd: r.regret_usd,
            gross_pnl_usd: r.gross_pnl_usd,
            costs_usd: r.costs_usd,
            net_pnl_usd: r.net_pnl_usd,
            path_mids,
            path_rvol,
            path_mom,
            adverse_3,
            open_rel_spread,
            open_lag_ms,
            decision_p_hat,
            explore_kind,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradePart {
    pub version: u32,
    pub written_at: DateTime<Utc>,
    pub strategies: Vec<String>,
    pub symbols: Vec<String>,
    pub exit_reasons: Vec<String>,
    pub would_statuses: Vec<String>,
    pub rows: Vec<PackedTrade>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TradePartV1 {
    pub version: u32,
    pub written_at: DateTime<Utc>,
    pub strategies: Vec<String>,
    pub symbols: Vec<String>,
    pub exit_reasons: Vec<String>,
    pub would_statuses: Vec<String>,
    pub rows: Vec<PackedTradeV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TradePartV2 {
    pub version: u32,
    pub written_at: DateTime<Utc>,
    pub strategies: Vec<String>,
    pub symbols: Vec<String>,
    pub exit_reasons: Vec<String>,
    pub would_statuses: Vec<String>,
    pub rows: Vec<PackedTradeV2>,
}

/// One poll tick — bid/ask so mid + spread are reconstructible offline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackedTick {
    pub symbol_idx: u16,
    pub ts_exch_msc: i64,
    pub ts_local_msc: i64,
    pub bid: f64,
    pub ask: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TickPart {
    pub version: u32,
    pub written_at: DateTime<Utc>,
    pub symbols: Vec<String>,
    pub rows: Vec<PackedTick>,
}

/// Unpacked mid for offline phantom grading / mom-floor evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TapeMid {
    pub symbol: String,
    /// Local receive time (ms).
    pub ts_msc: i64,
    /// Exchange tick time (ms) when available.
    pub ts_exch_msc: i64,
    /// max(0, ts_local − ts_exch) — exchange→local lag for latency reports.
    pub lag_ms: i64,
    pub mid: f64,
    pub spread: f64,
    pub bid: f64,
    pub ask: f64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ArchiveStats {
    pub signals_flushed: u64,
    pub trades_flushed: u64,
    pub ticks_flushed: u64,
    pub parts_written: u64,
    pub pending: usize,
}

/// Lifetime on-disk archive health (F4) — survives process restart.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ArchiveDiskStats {
    pub signal_parts: u64,
    pub trade_parts: u64,
    pub tick_parts: u64,
    pub signal_bytes: u64,
    pub trade_bytes: u64,
    pub tick_bytes: u64,
}

impl ArchiveDiskStats {
    pub fn total_parts(&self) -> u64 {
        self.signal_parts + self.trade_parts + self.tick_parts
    }

    pub fn total_bytes(&self) -> u64 {
        self.signal_bytes + self.trade_bytes + self.tick_bytes
    }
}

/// Buffered ZSTD archive for the mesh firehose + trade history + tick tape.
pub struct CompactArchive {
    root: PathBuf,
    signal_buf: Vec<(Signal, SignalEnrich)>,
    trade_buf: Vec<ShadowTrade>,
    tick_buf: Vec<Tick>,
    flush_rows: usize,
    tick_flush_rows: usize,
    signals_flushed: u64,
    trades_flushed: u64,
    ticks_flushed: u64,
    parts_written: u64,
}

impl CompactArchive {
    pub fn open(root: impl AsRef<Path>) -> TgResult<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("signals"))
            .map_err(|e| TgError::Persist(format!("mkdir archive/signals: {e}")))?;
        fs::create_dir_all(root.join("trades"))
            .map_err(|e| TgError::Persist(format!("mkdir archive/trades: {e}")))?;
        fs::create_dir_all(root.join("ticks"))
            .map_err(|e| TgError::Persist(format!("mkdir archive/ticks: {e}")))?;
        Ok(Self {
            root,
            signal_buf: Vec::with_capacity(DEFAULT_FLUSH_ROWS),
            trade_buf: Vec::with_capacity(256),
            tick_buf: Vec::with_capacity(DEFAULT_TICK_FLUSH_ROWS),
            flush_rows: DEFAULT_FLUSH_ROWS,
            tick_flush_rows: DEFAULT_TICK_FLUSH_ROWS,
            signals_flushed: 0,
            trades_flushed: 0,
            ticks_flushed: 0,
            parts_written: 0,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn stats(&self) -> ArchiveStats {
        ArchiveStats {
            signals_flushed: self.signals_flushed,
            trades_flushed: self.trades_flushed,
            ticks_flushed: self.ticks_flushed,
            parts_written: self.parts_written,
            pending: self.signal_buf.len() + self.trade_buf.len() + self.tick_buf.len(),
        }
    }

    /// Scan part counts/bytes on disk (F4). Session counters in [`stats`] reset on restart.
    pub fn disk_stats(&self) -> TgResult<ArchiveDiskStats> {
        fn scan(dir: &Path) -> TgResult<(u64, u64)> {
            if !dir.exists() {
                return Ok((0, 0));
            }
            let mut parts = 0u64;
            let mut bytes = 0u64;
            for e in fs::read_dir(dir)
                .map_err(|e| TgError::Persist(format!("read {}: {e}", dir.display())))?
            {
                let e = e.map_err(|e| TgError::Persist(format!("dirent: {e}")))?;
                let p = e.path();
                let name = p.file_name().and_then(|x| x.to_str()).unwrap_or("");
                if name.ends_with(".part.zst") {
                    parts += 1;
                    bytes += e
                        .metadata()
                        .map(|m| m.len())
                        .unwrap_or(0);
                }
            }
            Ok((parts, bytes))
        }
        let (signal_parts, signal_bytes) = scan(&self.root.join("signals"))?;
        let (trade_parts, trade_bytes) = scan(&self.root.join("trades"))?;
        let (tick_parts, tick_bytes) = scan(&self.root.join("ticks"))?;
        Ok(ArchiveDiskStats {
            signal_parts,
            trade_parts,
            tick_parts,
            signal_bytes,
            trade_bytes,
            tick_bytes,
        })
    }

    /// Load packed signals (oldest parts first) with strategy/symbol names expanded.
    /// Skips unreadable parts (corrupt / unknown version) so one bad file can't kill reports.
    pub fn load_signals(&self, limit: usize) -> TgResult<Vec<UnpackedSignal>> {
        let dir = self.root.join("signals");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|e| TgError::Persist(format!("read archive/signals: {e}")))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|x| x.to_str())
                    .map(|x| x.ends_with(".part.zst"))
                    .unwrap_or(false)
            })
            .collect();
        entries.sort();
        let mut out = Vec::new();
        let mut skipped = 0u32;
        for path in entries {
            match read_signal_part(&path) {
                Ok(part) => out.extend(unpack_signal_part(&part)),
                Err(e) => {
                    skipped += 1;
                    tracing::warn!(path = %path.display(), error = %e, "skip unreadable signal part");
                }
            }
            if out.len() >= limit {
                break;
            }
        }
        if skipped > 0 {
            tracing::warn!(skipped, loaded = out.len(), "signal parts skipped during load");
        }
        if out.len() > limit {
            let drain = out.len() - limit;
            out.drain(0..drain);
        }
        Ok(out)
    }

    /// Load closed trades from on-disk parts (oldest parts first), for brain replay.
    /// Skips unreadable parts so a single corrupt file cannot kill research / warm-start.
    pub fn load_trades(&self, limit: usize) -> TgResult<Vec<ShadowTrade>> {
        let dir = self.root.join("trades");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|e| TgError::Persist(format!("read archive/trades: {e}")))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|x| x.to_str())
                    .map(|x| x.ends_with(".part.zst"))
                    .unwrap_or(false)
            })
            .collect();
        entries.sort();
        let mut out = Vec::new();
        let mut skipped = 0u32;
        for path in entries {
            match read_trade_part(&path).and_then(|p| unpack_trade_part(&p)) {
                Ok(rows) => out.extend(rows),
                Err(e) => {
                    skipped += 1;
                    tracing::warn!(path = %path.display(), error = %e, "skip unreadable trade part");
                }
            }
            if out.len() >= limit {
                break;
            }
        }
        if skipped > 0 {
            tracing::warn!(skipped, loaded = out.len(), "trade parts skipped during load");
        }
        if out.len() > limit {
            let drain = out.len() - limit;
            out.drain(0..drain);
        }
        Ok(out)
    }

    /// Load mids from on-disk tick parts (oldest first). Optional symbol filter.
    pub fn load_mids(&self, symbol: Option<&str>, limit: usize) -> TgResult<Vec<TapeMid>> {
        let dir = self.root.join("ticks");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|e| TgError::Persist(format!("read archive/ticks: {e}")))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|x| x.to_str())
                    .map(|x| x.ends_with(".part.zst"))
                    .unwrap_or(false)
            })
            .collect();
        entries.sort();
        let mut out = Vec::new();
        for path in entries {
            let part = read_tick_part(&path)?;
            for mid in unpack_tick_part(&part) {
                if let Some(want) = symbol {
                    if mid.symbol != want {
                        continue;
                    }
                }
                out.push(mid);
                if out.len() >= limit {
                    return Ok(out);
                }
            }
        }
        Ok(out)
    }

    /// Load mids from on-disk tick parts filtering by time window (oldest first).
    /// Skips mids with ts_msc < since_msc. Reads newest parts first when limit is small
    /// relative to total rows to avoid scanning all old parts. Optional symbol filter.
    pub fn load_mids_since(&self, symbol: Option<&str>, since_msc: i64, limit: usize) -> TgResult<Vec<TapeMid>> {
        let dir = self.root.join("ticks");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|e| TgError::Persist(format!("read archive/ticks: {e}")))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|x| x.to_str())
                    .map(|x| x.ends_with(".part.zst"))
                    .unwrap_or(false)
            })
            .collect();
        
        // Sort newest-first for time filtering to skip old parts early
        entries.sort();
        entries.reverse();
        
        let mut out = Vec::new();
        for path in entries {
            let part = read_tick_part(&path)?;
            for mid in unpack_tick_part(&part) {
                if mid.ts_msc < since_msc {
                    continue;
                }
                if let Some(want) = symbol {
                    if mid.symbol != want {
                        continue;
                    }
                }
                out.push(mid);
                if out.len() >= limit {
                    break;
                }
            }
            if out.len() >= limit {
                break;
            }
        }
        
        // Sort back to chronological order
        out.sort_by_key(|m| m.ts_msc);
        Ok(out)
    }

    /// Load closed trades from on-disk parts filtering by closed_at time (oldest parts first).
    /// Skips trades with closed_at < since_msc. For brain replay and walk-forward.
    pub fn load_trades_since(&self, since_msc: i64, limit: usize) -> TgResult<Vec<ShadowTrade>> {
        let dir = self.root.join("trades");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|e| TgError::Persist(format!("read archive/trades: {e}")))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|x| x.to_str())
                    .map(|x| x.ends_with(".part.zst"))
                    .unwrap_or(false)
            })
            .collect();
        entries.sort();
        
        let mut out = Vec::new();
        let mut skipped = 0u32;
        for path in entries {
            match read_trade_part(&path).and_then(|p| unpack_trade_part(&p)) {
                Ok(rows) => {
                    for t in rows {
                        if t.closed_at.timestamp_millis() < since_msc {
                            continue;
                        }
                        out.push(t);
                        if out.len() >= limit {
                            return Ok(out);
                        }
                    }
                }
                Err(e) => {
                    skipped += 1;
                    tracing::warn!(path = %path.display(), error = %e, "skip unreadable trade part");
                }
            }
        }
        if skipped > 0 {
            tracing::warn!(skipped, loaded = out.len(), "trade parts skipped during load_trades_since");
        }
        Ok(out)
    }

    /// Backward-compatible push: enrichment defaults to mid=entry, mom=0, rel_spread=0, selected=0.
    pub fn push_signal(&mut self, signal: &Signal) -> TgResult<()> {
        self.push_signal_enriched(signal, SignalEnrich::from_signal(signal))
    }

    pub fn push_signal_enriched(&mut self, signal: &Signal, enrich: SignalEnrich) -> TgResult<()> {
        self.signal_buf.push((signal.clone(), enrich));
        if self.signal_buf.len() >= self.flush_rows {
            self.flush_signals()?;
        }
        Ok(())
    }

    pub fn push_signals(&mut self, signals: &[Signal]) -> TgResult<()> {
        for s in signals {
            self.push_signal(s)?;
        }
        Ok(())
    }

    pub fn push_trade(&mut self, trade: &ShadowTrade) -> TgResult<()> {
        self.trade_buf.push(trade.clone());
        if self.trade_buf.len() >= 64 {
            self.flush_trades()?;
        }
        Ok(())
    }

    pub fn push_tick(&mut self, tick: &Tick) -> TgResult<()> {
        self.tick_buf.push(tick.clone());
        if self.tick_buf.len() >= self.tick_flush_rows {
            self.flush_ticks()?;
        }
        Ok(())
    }

    pub fn push_ticks(&mut self, ticks: &[Tick]) -> TgResult<()> {
        for t in ticks {
            self.push_tick(t)?;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> TgResult<()> {
        self.flush_signals()?;
        self.flush_trades()?;
        self.flush_ticks()?;
        Ok(())
    }

    fn flush_signals(&mut self) -> TgResult<()> {
        if self.signal_buf.is_empty() {
            return Ok(());
        }
        let mut strategies: Vec<String> = Vec::new();
        let mut symbols: Vec<String> = Vec::new();
        let mut strat_i: HashMap<String, u16> = HashMap::new();
        let mut sym_i: HashMap<String, u16> = HashMap::new();

        let mut rows = Vec::with_capacity(self.signal_buf.len());
        for (s, e) in self.signal_buf.drain(..) {
            let si = dict_idx(&mut strategies, &mut strat_i, &s.strategy_name)?;
            let yi = dict_idx(&mut symbols, &mut sym_i, s.symbol.as_str())?;
            rows.push(PackedSignal {
                id: *s.id.as_bytes(),
                strategy_idx: si,
                symbol_idx: yi,
                side: side_u8(s.side),
                confidence: s.confidence as f32,
                entry: s.entry,
                stop_loss: s.stop_loss,
                take_profit: s.take_profit,
                reward_risk: s.reward_risk as f32,
                target_profit_usd: s.target_profit_usd as f32,
                max_loss_usd: s.max_loss_usd as f32,
                est_secs_to_target: s.est_secs_to_target as f32,
                ts_msc: s.ts.timestamp_millis(),
                mid: e.mid,
                mom: e.mom,
                rel_spread: e.rel_spread,
                selected: u8::from(e.selected),
                calibrated_p: e.calibrated_p,
                rvol: e.rvol,
                spread_pctile: e.spread_pctile,
                session: e.session,
                range_pos: e.range_pos,
                arm_streak: e.arm_streak,
                cross_agree: e.cross_agree,
                explore_kind: e.explore_kind,
            });
        }

        let n = rows.len() as u64;
        let part = SignalPart {
            version: SIGNAL_ARCHIVE_VERSION,
            written_at: Utc::now(),
            strategies,
            symbols,
            rows,
        };
        let path = self.next_part_path("signals", "signals")?;
        write_zst_bincode(&path, &part)?;
        self.signals_flushed += n;
        self.parts_written += 1;
        tracing::info!(
            path = %path.display(),
            rows = n,
            total = self.signals_flushed,
            "archive flushed signal part (zstd)"
        );
        Ok(())
    }

    fn flush_trades(&mut self) -> TgResult<()> {
        if self.trade_buf.is_empty() {
            return Ok(());
        }
        let mut strategies: Vec<String> = Vec::new();
        let mut symbols: Vec<String> = Vec::new();
        let mut exit_reasons: Vec<String> = Vec::new();
        let mut would_statuses: Vec<String> = Vec::new();
        let mut strat_i: HashMap<String, u16> = HashMap::new();
        let mut sym_i: HashMap<String, u16> = HashMap::new();
        let mut reason_i: HashMap<String, u16> = HashMap::new();
        let mut would_i: HashMap<String, u16> = HashMap::new();

        let mut rows = Vec::with_capacity(self.trade_buf.len());
        for t in self.trade_buf.drain(..) {
            let si = dict_idx(&mut strategies, &mut strat_i, &t.strategy_name)?;
            let yi = dict_idx(&mut symbols, &mut sym_i, t.symbol.as_str())?;
            let ri = dict_idx(&mut exit_reasons, &mut reason_i, &t.exit_reason)?;
            let wi = dict_idx(&mut would_statuses, &mut would_i, &t.would_have_status)?;
            rows.push(PackedTrade {
                id: *t.id.0.as_bytes(),
                strategy_idx: si,
                symbol_idx: yi,
                side: side_u8(t.side),
                qty: t.qty as f32,
                entry: t.entry,
                exit: t.exit,
                pnl_usd: t.pnl_usd as f32,
                exit_reason_idx: ri,
                opened_at_msc: t.opened_at.timestamp_millis(),
                closed_at_msc: t.closed_at.timestamp_millis(),
                original_sl: t.original_stop_loss,
                original_tp: t.original_take_profit,
                target_profit_usd: t.target_profit_usd as f32,
                max_loss_usd: t.max_loss_usd as f32,
                max_hold_seconds: t.max_hold_seconds as u32,
                would_status_idx: wi,
                would_have_pnl: t.would_have_pnl.map(|v| v as f32),
                regret_usd: t.regret_usd.map(|v| v as f32),
                gross_pnl_usd: t.gross_pnl_usd as f32,
                costs_usd: t.costs_usd as f32,
                net_pnl_usd: t.net_pnl_usd as f32,
                path_mids: t.path_mids.clone(),
                path_rvol: t.path_rvol as f32,
                path_mom: t.path_mom as f32,
                adverse_3: t.adverse_3 as f32,
                open_rel_spread: t.open_rel_spread as f32,
                open_lag_ms: t.open_lag_ms.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                decision_p_hat: t.decision_p_hat as f32,
                explore_kind: t.explore_kind,
            });
        }

        let n = rows.len() as u64;
        let part = TradePart {
            version: TRADE_ARCHIVE_VERSION,
            written_at: Utc::now(),
            strategies,
            symbols,
            exit_reasons,
            would_statuses,
            rows,
        };
        let path = self.next_part_path("trades", "trades")?;
        write_zst_bincode(&path, &part)?;
        self.trades_flushed += n;
        self.parts_written += 1;
        tracing::info!(
            path = %path.display(),
            rows = n,
            total = self.trades_flushed,
            "archive flushed trade part (zstd)"
        );
        Ok(())
    }

    fn flush_ticks(&mut self) -> TgResult<()> {
        if self.tick_buf.is_empty() {
            return Ok(());
        }
        let mut symbols: Vec<String> = Vec::new();
        let mut sym_i: HashMap<String, u16> = HashMap::new();
        let mut rows = Vec::with_capacity(self.tick_buf.len());
        for t in self.tick_buf.drain(..) {
            let yi = dict_idx(&mut symbols, &mut sym_i, t.symbol.as_str())?;
            rows.push(PackedTick {
                symbol_idx: yi,
                ts_exch_msc: t.ts_exch.timestamp_millis(),
                ts_local_msc: t.ts_local.timestamp_millis(),
                bid: t.bid,
                ask: t.ask,
            });
        }
        let n = rows.len() as u64;
        let part = TickPart {
            version: TICK_ARCHIVE_VERSION,
            written_at: Utc::now(),
            symbols,
            rows,
        };
        let path = self.next_part_path("ticks", "ticks")?;
        write_zst_bincode(&path, &part)?;
        self.ticks_flushed += n;
        self.parts_written += 1;
        tracing::info!(
            path = %path.display(),
            rows = n,
            total = self.ticks_flushed,
            "archive flushed tick part (zstd)"
        );
        Ok(())
    }

    fn next_part_path(&self, sub: &str, prefix: &str) -> TgResult<PathBuf> {
        let stamp = Utc::now().format("%Y%m%d-%H%M%S");
        let name = format!(
            "{prefix}-{stamp}-{:06}.part.zst",
            self.parts_written % 1_000_000
        );
        Ok(self.root.join(sub).join(name))
    }
}

impl Drop for CompactArchive {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

fn side_u8(side: Side) -> u8 {
    match side {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

fn dict_idx(
    list: &mut Vec<String>,
    map: &mut HashMap<String, u16>,
    key: &str,
) -> TgResult<u16> {
    if let Some(&i) = map.get(key) {
        return Ok(i);
    }
    if list.len() >= u16::MAX as usize {
        return Err(TgError::Persist("archive dictionary overflow".into()));
    }
    let i = list.len() as u16;
    list.push(key.to_string());
    map.insert(key.to_string(), i);
    Ok(i)
}

fn write_zst_bincode<T: Serialize>(path: &Path, value: &T) -> TgResult<()> {
    let raw = bincode::serialize(value)
        .map_err(|e| TgError::Persist(format!("bincode: {e}")))?;
    let mut enc = zstd::Encoder::new(Vec::new(), 6)
        .map_err(|e| TgError::Persist(format!("zstd encoder: {e}")))?;
    enc.write_all(&raw)
        .map_err(|e| TgError::Persist(format!("zstd write: {e}")))?;
    let compressed = enc
        .finish()
        .map_err(|e| TgError::Persist(format!("zstd finish: {e}")))?;
    let mut f = File::create(path).map_err(|e| TgError::Persist(format!("create {path:?}: {e}")))?;
    f.write_all(&compressed)
        .map_err(|e| TgError::Persist(format!("write {path:?}: {e}")))?;
    Ok(())
}

/// Read a signal part back (offline replay / learning / Parquet export).
/// Dual-reads v1 / v2 / v3 / v4 so mixed archives stay usable.
pub fn read_signal_part(path: impl AsRef<Path>) -> TgResult<SignalPart> {
    let bytes = fs::read(path.as_ref())
        .map_err(|e| TgError::Persist(format!("read part: {e}")))?;
    let raw = zstd::decode_all(bytes.as_slice())
        .map_err(|e| TgError::Persist(format!("zstd decode: {e}")))?;
    if let Ok(part) = bincode::deserialize::<SignalPart>(&raw) {
        return Ok(part);
    }
    if let Ok(v3) = bincode::deserialize::<SignalPartV3>(&raw) {
        return Ok(SignalPart {
            version: v3.version,
            written_at: v3.written_at,
            strategies: v3.strategies,
            symbols: v3.symbols,
            rows: v3.rows.into_iter().map(PackedSignal::from).collect(),
        });
    }
    if let Ok(v2) = bincode::deserialize::<SignalPartV2>(&raw) {
        return Ok(SignalPart {
            version: v2.version,
            written_at: v2.written_at,
            strategies: v2.strategies,
            symbols: v2.symbols,
            rows: v2.rows.into_iter().map(PackedSignal::from).collect(),
        });
    }
    let v1: SignalPartV1 = bincode::deserialize(&raw).map_err(|e| {
        TgError::Persist(format!(
            "bincode signal part (v1/v2/v3/v4 failed) {}: {e}",
            path.as_ref().display()
        ))
    })?;
    Ok(SignalPart {
        version: v1.version,
        written_at: v1.written_at,
        strategies: v1.strategies,
        symbols: v1.symbols,
        rows: v1.rows.into_iter().map(PackedSignal::from).collect(),
    })
}

/// Expand a signal part into named rows for offline join / ECE.
pub fn unpack_signal_part(part: &SignalPart) -> Vec<UnpackedSignal> {
    let mut out = Vec::with_capacity(part.rows.len());
    for r in &part.rows {
        let strategy = part
            .strategies
            .get(r.strategy_idx as usize)
            .cloned()
            .unwrap_or_else(|| "unknown".into());
        let symbol = part
            .symbols
            .get(r.symbol_idx as usize)
            .cloned()
            .unwrap_or_else(|| "UNKNOWN".into());
        out.push(UnpackedSignal {
            id: r.id,
            strategy,
            symbol,
            side: r.side,
            confidence: r.confidence,
            calibrated_p: r.calibrated_p,
            entry: r.entry,
            stop_loss: r.stop_loss,
            take_profit: r.take_profit,
            reward_risk: r.reward_risk,
            target_profit_usd: r.target_profit_usd,
            max_loss_usd: r.max_loss_usd,
            est_secs_to_target: r.est_secs_to_target,
            ts_msc: r.ts_msc,
            mid: r.mid,
            mom: r.mom,
            rel_spread: r.rel_spread,
            selected: r.selected != 0,
            rvol: r.rvol,
            spread_pctile: r.spread_pctile,
            session: r.session,
            range_pos: r.range_pos,
            arm_streak: r.arm_streak,
            cross_agree: r.cross_agree,
            explore_kind: r.explore_kind,
            outcome_pnl: None,
        });
    }
    out
}

/// Join closed trades → emitting signals (one signal per trade).
/// Prefer `selected` rows; legacy archives without selected flags require entry proximity
/// so we do **not** false-join every mesh proposal onto one fill (ECE poison).
pub fn join_signal_outcomes(
    signals: &mut [UnpackedSignal],
    trades: &[ShadowTrade],
    window_ms: i64,
) -> usize {
    let has_selected = signals.iter().any(|s| s.selected);
    let mut used_sig = vec![false; signals.len()];
    let mut joined = 0usize;
    for t in trades {
        let mut best: Option<(usize, i64)> = None;
        for (si, s) in signals.iter().enumerate() {
            if used_sig[si] {
                continue;
            }
            if has_selected && !s.selected {
                continue;
            }
            if t.strategy_name != s.strategy || t.symbol.as_str() != s.symbol {
                continue;
            }
            if !has_selected {
                let tol = (t.entry.abs() * 1e-4).max(1e-6);
                if (s.entry - t.entry).abs() > tol {
                    continue;
                }
            }
            let dt = (t.opened_at.timestamp_millis() - s.ts_msc).abs();
            if dt > window_ms {
                continue;
            }
            if best.map(|(_, d)| dt < d).unwrap_or(true) {
                best = Some((si, dt));
            }
        }
        if let Some((si, _)) = best {
            used_sig[si] = true;
            let net = if t.net_pnl_usd.abs() > 1e-12 || t.costs_usd > 0.0 {
                t.net_pnl_usd
            } else {
                t.pnl_usd
            };
            signals[si].outcome_pnl = Some(net);
            joined += 1;
        }
    }
    joined
}

/// Expected Calibration Error over `n_bins` using p̂ vs win (outcome_pnl > 0).
/// Uses `calibrated_p` when > 0, else `confidence`. Soft rows (no outcome) are skipped.
pub fn expected_calibration_error(signals: &[UnpackedSignal], n_bins: usize) -> Option<f64> {
    let bins = n_bins.max(2);
    let mut sums = vec![0.0f64; bins];
    let mut wins = vec![0.0f64; bins];
    let mut counts = vec![0u64; bins];
    for s in signals {
        let Some(pnl) = s.outcome_pnl else {
            continue;
        };
        let p = if s.calibrated_p > 1e-6 {
            s.calibrated_p as f64
        } else {
            s.confidence as f64
        }
        .clamp(0.0, 1.0);
        let idx = ((p * bins as f64) as usize).min(bins - 1);
        sums[idx] += p;
        wins[idx] += if pnl > 0.0 { 1.0 } else { 0.0 };
        counts[idx] += 1;
    }
    let n: u64 = counts.iter().sum();
    if n == 0 {
        return None;
    }
    let mut ece = 0.0;
    for i in 0..bins {
        if counts[i] == 0 {
            continue;
        }
        let c = counts[i] as f64;
        let avg_p = sums[i] / c;
        let freq = wins[i] / c;
        ece += (c / n as f64) * (avg_p - freq).abs();
    }
    Some(ece)
}

pub fn read_trade_part(path: impl AsRef<Path>) -> TgResult<TradePart> {
    let bytes = fs::read(path.as_ref())
        .map_err(|e| TgError::Persist(format!("read part: {e}")))?;
    let raw = zstd::decode_all(bytes.as_slice())
        .map_err(|e| TgError::Persist(format!("zstd decode: {e}")))?;
    if let Ok(part) = bincode::deserialize::<TradePart>(&raw) {
        return Ok(part);
    }
    if let Ok(v2) = bincode::deserialize::<TradePartV2>(&raw) {
        return Ok(TradePart {
            version: v2.version,
            written_at: v2.written_at,
            strategies: v2.strategies,
            symbols: v2.symbols,
            exit_reasons: v2.exit_reasons,
            would_statuses: v2.would_statuses,
            rows: v2.rows.into_iter().map(PackedTrade::from).collect(),
        });
    }
    let v1: TradePartV1 = bincode::deserialize(&raw).map_err(|e| {
        TgError::Persist(format!(
            "bincode trade part (v1/v2/v3 failed) {}: {e}",
            path.as_ref().display()
        ))
    })?;
    Ok(TradePart {
        version: v1.version,
        written_at: v1.written_at,
        strategies: v1.strategies,
        symbols: v1.symbols,
        exit_reasons: v1.exit_reasons,
        would_statuses: v1.would_statuses,
        rows: v1.rows.into_iter().map(PackedTrade::from).collect(),
    })
}

pub fn read_tick_part(path: impl AsRef<Path>) -> TgResult<TickPart> {
    let bytes = fs::read(path.as_ref())
        .map_err(|e| TgError::Persist(format!("read tick part: {e}")))?;
    let raw = zstd::decode_all(bytes.as_slice())
        .map_err(|e| TgError::Persist(format!("zstd decode: {e}")))?;
    bincode::deserialize(&raw).map_err(|e| TgError::Persist(format!("bincode: {e}")))
}

/// Expand a tick part into mid/spread rows for offline grading.
pub fn unpack_tick_part(part: &TickPart) -> Vec<TapeMid> {
    let mut out = Vec::with_capacity(part.rows.len());
    for r in &part.rows {
        let symbol = part
            .symbols
            .get(r.symbol_idx as usize)
            .cloned()
            .unwrap_or_else(|| "UNKNOWN".into());
        let mid = (r.bid + r.ask) * 0.5;
        let spread = (r.ask - r.bid).max(0.0);
        let lag_ms = (r.ts_local_msc - r.ts_exch_msc).max(0);
        out.push(TapeMid {
            symbol,
            ts_msc: r.ts_local_msc,
            ts_exch_msc: r.ts_exch_msc,
            lag_ms,
            mid,
            spread,
            bid: r.bid,
            ask: r.ask,
        });
    }
    out
}

/// Expand a packed trade part into domain `ShadowTrade` rows.
pub fn unpack_trade_part(part: &TradePart) -> TgResult<Vec<ShadowTrade>> {
    use chrono::{TimeZone, Utc};
    use tg_core::{ClientOrderId, Symbol};
    use uuid::Uuid;

    let mut out = Vec::with_capacity(part.rows.len());
    for r in &part.rows {
        let strategy = part
            .strategies
            .get(r.strategy_idx as usize)
            .cloned()
            .unwrap_or_else(|| "unknown".into());
        let symbol = part
            .symbols
            .get(r.symbol_idx as usize)
            .cloned()
            .unwrap_or_else(|| "UNKNOWN".into());
        let exit_reason = part
            .exit_reasons
            .get(r.exit_reason_idx as usize)
            .cloned()
            .unwrap_or_else(|| "unknown".into());
        let would_have_status = part
            .would_statuses
            .get(r.would_status_idx as usize)
            .cloned()
            .unwrap_or_else(|| "n/a".into());
        let side = if r.side == 1 { Side::Sell } else { Side::Buy };
        let opened_at = Utc
            .timestamp_millis_opt(r.opened_at_msc)
            .single()
            .unwrap_or_else(Utc::now);
        let closed_at = Utc
            .timestamp_millis_opt(r.closed_at_msc)
            .single()
            .unwrap_or_else(Utc::now);
        out.push(ShadowTrade {
            id: ClientOrderId(Uuid::from_bytes(r.id)),
            strategy_name: strategy,
            symbol: Symbol::new(&symbol),
            side,
            qty: r.qty as f64,
            entry: r.entry,
            exit: r.exit,
            pnl_usd: r.pnl_usd as f64,
            exit_reason,
            opened_at,
            closed_at,
            original_stop_loss: r.original_sl,
            original_take_profit: r.original_tp,
            target_profit_usd: r.target_profit_usd as f64,
            max_loss_usd: r.max_loss_usd as f64,
            max_hold_seconds: r.max_hold_seconds as u64,
            would_have_status,
            would_have_pnl: r.would_have_pnl.map(|v| v as f64),
            would_have_exit: None,
            regret_usd: r.regret_usd.map(|v| v as f64),
            gross_pnl_usd: r.gross_pnl_usd as f64,
            costs_usd: r.costs_usd as f64,
            net_pnl_usd: r.net_pnl_usd as f64,
            path_mids: r.path_mids.clone(),
            path_rvol: r.path_rvol as f64,
            path_mom: r.path_mom as f64,
            adverse_3: r.adverse_3 as f64,
            open_rel_spread: r.open_rel_spread as f64,
            open_lag_ms: r.open_lag_ms as i64,
            decision_p_hat: r.decision_p_hat as f64,
            explore_kind: r.explore_kind,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tg_core::{StrategyId, Symbol};
    use uuid::Uuid;

    #[test]
    fn roundtrip_signal_part_is_tiny() {
        let dir = std::env::temp_dir().join(format!("tg-arch-{}", Uuid::now_v7()));
        let mut arch = CompactArchive::open(&dir).unwrap();
        for i in 0..500 {
            let sig = Signal {
                id: Uuid::now_v7(),
                strategy_id: StrategyId::from_name("mh-fade@30s"),
                strategy_name: "mh-fade@30s".into(),
                symbol: Symbol::new(if i % 2 == 0 { "XAUUSD" } else { "EURUSD" }),
                side: Side::Buy,
                confidence: 0.91,
                entry: 1.1 + (i as f64) * 1e-6,
                stop_loss: 1.099,
                take_profit: 1.101,
                reward_risk: 1.0,
                target_profit_usd: 2.0,
                max_loss_usd: 2.0,
                est_secs_to_target: 60.0,
                ts: Utc::now(),
            };
            arch.push_signal(&sig).unwrap();
        }
        arch.flush().unwrap();
        let st = arch.stats();
        assert_eq!(st.signals_flushed, 500);
        assert_eq!(st.parts_written, 1);
        assert_eq!(st.pending, 0);

        let entries: Vec<_> = fs::read_dir(dir.join("signals"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(entries.len(), 1);
        let part = read_signal_part(&entries[0]).unwrap();
        assert_eq!(part.rows.len(), 500);
        assert!(part.strategies.contains(&"mh-fade@30s".to_string()));

        let zst_bytes = fs::metadata(&entries[0]).unwrap().len();
        // 500 JSON SQLite rows would be ~180KB+; packed zstd should be far smaller.
        assert!(
            zst_bytes < 40_000,
            "expected compact part, got {zst_bytes} bytes"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn signal_enrich_defaults_and_explicit_roundtrip() {
        let dir = std::env::temp_dir().join(format!("tg-enrich-{}", Uuid::now_v7()));
        let mut arch = CompactArchive::open(&dir).unwrap();
        let sig = Signal {
            id: Uuid::now_v7(),
            strategy_id: StrategyId::from_name("t"),
            strategy_name: "t".into(),
            symbol: Symbol::new("EURUSD"),
            side: Side::Sell,
            confidence: 0.8,
            entry: 1.0850,
            stop_loss: 1.0860,
            take_profit: 1.0840,
            reward_risk: 1.0,
            target_profit_usd: 2.0,
            max_loss_usd: 2.0,
            est_secs_to_target: 30.0,
            ts: Utc::now(),
        };
        arch.push_signal(&sig).unwrap(); // default enrich
        arch.push_signal_enriched(
            &sig,
            SignalEnrich {
                mid: 1.0851,
                mom: -0.0002,
                rel_spread: 0.00004,
                selected: true,
                calibrated_p: 0.61,
                rvol: 0.0002,
                spread_pctile: 0.72,
                session: 2,
                range_pos: 0.31,
                arm_streak: -1.0,
                cross_agree: 0.6,
                explore_kind: 2,
            },
        )
        .unwrap();
        arch.flush().unwrap();
        let entries: Vec<_> = fs::read_dir(dir.join("signals"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        let part = read_signal_part(&entries[0]).unwrap();
        assert_eq!(part.version, 4);
        assert_eq!(part.rows.len(), 2);
        assert!((part.rows[0].mid - 1.0850).abs() < 1e-6);
        assert_eq!(part.rows[0].mom, 0.0);
        assert_eq!(part.rows[0].rel_spread, 0.0);
        assert_eq!(part.rows[0].selected, 0);
        assert!((part.rows[1].mid - 1.0851).abs() < 1e-6);
        assert!(part.rows[1].mom < 0.0);
        assert_eq!(part.rows[1].selected, 1);
        assert!((part.rows[1].calibrated_p - 0.61).abs() < 1e-6);
        assert!((part.rows[1].rvol - 0.0002).abs() < 1e-6);
        assert_eq!(part.rows[1].explore_kind, 2);
        assert_eq!(part.rows[1].session, 2);
        let mut unpacked = unpack_signal_part(&part);
        assert!(unpacked[1].selected);
        // Synthetic trade join + ECE smoke.
        let trade = ShadowTrade {
            id: tg_core::ClientOrderId(Uuid::now_v7()),
            strategy_name: "t".into(),
            symbol: Symbol::new("EURUSD"),
            side: Side::Sell,
            qty: 0.01,
            entry: 1.085,
            exit: 1.084,
            pnl_usd: 0.4,
            exit_reason: "tp".into(),
            opened_at: sig.ts,
            closed_at: Utc::now(),
            original_stop_loss: 1.086,
            original_take_profit: 1.084,
            target_profit_usd: 2.0,
            max_loss_usd: 2.0,
            max_hold_seconds: 60,
            would_have_status: "n/a".into(),
            would_have_pnl: None,
            would_have_exit: None,
            regret_usd: None,
            gross_pnl_usd: 0.4,
            costs_usd: 0.05,
            net_pnl_usd: 0.35,
            path_mids: vec![1.085, 1.0848, 1.084],
            path_rvol: 0.0001,
            path_mom: -0.0009,
            adverse_3: 0.66,
            open_rel_spread: 0.00004,
            open_lag_ms: 12,
            decision_p_hat: 0.61,
            explore_kind: 0,
        };
        let n = join_signal_outcomes(&mut unpacked, &[trade], 60_000);
        assert_eq!(n, 1);
        assert!(expected_calibration_error(&unpacked, 5).is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn roundtrip_tick_part_loads_mids() {
        let dir = std::env::temp_dir().join(format!("tg-ticks-{}", Uuid::now_v7()));
        let mut arch = CompactArchive::open(&dir).unwrap();
        let now = Utc::now();
        for i in 0..400 {
            let sym = if i % 2 == 0 { "XAUUSD" } else { "EURUSD" };
            let px = if i % 2 == 0 {
                2650.0 + (i as f64) * 0.01
            } else {
                1.085 + (i as f64) * 1e-5
            };
            arch.push_tick(&Tick {
                symbol: Symbol::new(sym),
                ts_exch: now,
                ts_local: now,
                bid: px - 0.01,
                ask: px + 0.01,
            })
            .unwrap();
        }
        arch.flush().unwrap();
        let st = arch.stats();
        assert_eq!(st.ticks_flushed, 400);
        assert!(st.parts_written >= 1);

        let mids = arch.load_mids(Some("XAUUSD"), 10_000).unwrap();
        assert_eq!(mids.len(), 200);
        assert!(mids[0].mid > 2600.0);
        assert!(mids[0].spread > 0.0);

        let all = arch.load_mids(None, 10_000).unwrap();
        assert_eq!(all.len(), 400);

        let entries: Vec<_> = fs::read_dir(dir.join("ticks"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(entries.len(), 1);
        let part = read_tick_part(&entries[0]).unwrap();
        assert_eq!(part.rows.len(), 400);
        let zst_bytes = fs::metadata(&entries[0]).unwrap().len();
        assert!(
            zst_bytes < 25_000,
            "expected compact tick part, got {zst_bytes} bytes"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn trade_roundtrip_preserves_gross_costs_net() {
        let dir = std::env::temp_dir().join(format!("tg-trades-{}", Uuid::now_v7()));
        let mut arch = CompactArchive::open(&dir).unwrap();
        let now = Utc::now();
        let trade = ShadowTrade {
            id: tg_core::ClientOrderId(Uuid::now_v7()),
            strategy_name: "impulse-m1".into(),
            symbol: Symbol::new("XAUUSD"),
            side: Side::Buy,
            qty: 0.01,
            entry: 2650.0,
            exit: 2651.0,
            pnl_usd: 0.85,
            exit_reason: "tp".into(),
            opened_at: now,
            closed_at: now,
            original_stop_loss: 2649.0,
            original_take_profit: 2651.0,
            target_profit_usd: 1.2,
            max_loss_usd: 0.8,
            max_hold_seconds: 90,
            would_have_status: "n/a".into(),
            would_have_pnl: None,
            would_have_exit: None,
            regret_usd: None,
            gross_pnl_usd: 1.0,
            costs_usd: 0.15,
            net_pnl_usd: 0.85,
            path_mids: vec![2650.0, 2650.4, 2651.0],
            path_rvol: 0.0002,
            path_mom: 0.000377,
            adverse_3: 0.0,
            open_rel_spread: 0.0001,
            open_lag_ms: 8,
            decision_p_hat: 0.58,
            explore_kind: 2,
        };
        arch.push_trade(&trade).unwrap();
        arch.flush().unwrap();
        let loaded = arch.load_trades(10).unwrap();
        assert_eq!(loaded.len(), 1);
        assert!((loaded[0].gross_pnl_usd - 1.0).abs() < 1e-6);
        assert!((loaded[0].costs_usd - 0.15).abs() < 1e-6);
        assert!((loaded[0].net_pnl_usd - 0.85).abs() < 1e-6);
        assert_eq!(loaded[0].path_mids.len(), 3);
        assert_eq!(loaded[0].explore_kind, 2);
        assert!((loaded[0].decision_p_hat - 0.58).abs() < 1e-6);
        let _ = fs::remove_dir_all(dir);
    }
}
