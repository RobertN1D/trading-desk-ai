//! Persistence — lean SQLite for rare events + compact ZSTD archive for the firehose.
//!
//! Signals (millions/day) never go into SQLite JSON blobs. They land in
//! dictionary-packed `.part.zst` files under `archive_dir` so we keep **all**
//! learning data at a fraction of the old disk cost. Convert to Parquet offline
//! with `tools/parts_to_parquet.py` when needed.

mod archive;
mod runtime;

pub use archive::{
    expected_calibration_error, join_signal_outcomes, read_signal_part, read_tick_part,
    read_trade_part, unpack_signal_part, unpack_tick_part, unpack_trade_part, ArchiveDiskStats,
    ArchiveStats, CompactArchive, PackedSignal, PackedTick, PackedTrade, SignalEnrich, SignalPart,
    TapeMid, TickPart, TradePart, UnpackedSignal,
};
pub use runtime::{
    runtime_paths, state_dir_from_sqlite, DeskRuntimeState, WouldHaveState,
};

use rusqlite::{params, Connection};
use std::path::Path;
use tg_core::{OrderIntent, ShadowTrade, Side, Symbol, TgError, TgResult};

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> TgResult<Self> {
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| TgError::Persist(format!("mkdir: {e}")))?;
            }
        }
        let path = path.as_ref();
        let conn = Connection::open(path)
            .map_err(|e| TgError::Persist(format!("open sqlite {}: {e}", path.display())))?;
        // Lean + durable enough for rare rows. DELETE journal stays Desktop-sync friendly.
        conn.execute_batch(
            "PRAGMA journal_mode=DELETE; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY;",
        )
        .map_err(|e| TgError::Persist(format!("pragma: {e}")))?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    pub fn migrate(&self) -> TgResult<()> {
        self.conn
            .execute_batch(
                r#"
                -- Rare / small tables only. High-volume signals live in the ZSTD archive.
                CREATE TABLE IF NOT EXISTS order_intents (
                    signal_id TEXT NOT NULL,
                    symbol TEXT NOT NULL,
                    side TEXT NOT NULL,
                    qty REAL NOT NULL,
                    confidence REAL NOT NULL,
                    reward_risk REAL NOT NULL,
                    entry REAL,
                    stop_loss REAL,
                    take_profit REAL,
                    created_at TEXT NOT NULL DEFAULT (datetime('now'))
                );
                CREATE TABLE IF NOT EXISTS equity_snapshots (
                    ts TEXT NOT NULL,
                    equity REAL NOT NULL,
                    balance REAL NOT NULL,
                    floating REAL NOT NULL DEFAULT 0
                );
                CREATE TABLE IF NOT EXISTS kill_events (
                    ts TEXT NOT NULL,
                    reason TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS shadow_trades (
                    id TEXT PRIMARY KEY,
                    strategy TEXT NOT NULL,
                    symbol TEXT NOT NULL,
                    side TEXT NOT NULL,
                    qty REAL NOT NULL,
                    entry REAL NOT NULL,
                    exit REAL NOT NULL,
                    pnl_usd REAL NOT NULL,
                    exit_reason TEXT NOT NULL,
                    opened_at TEXT NOT NULL,
                    closed_at TEXT NOT NULL,
                    would_have_status TEXT,
                    would_have_pnl REAL,
                    regret_usd REAL
                );
                "#,
            )
            .map_err(|e| TgError::Persist(format!("migrate: {e}")))?;
        Ok(())
    }

    pub fn insert_intent(&self, intent: &OrderIntent) -> TgResult<()> {
        self.conn
            .execute(
                r#"INSERT INTO order_intents
                   (signal_id, symbol, side, qty, confidence, reward_risk, entry, stop_loss, take_profit)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"#,
                params![
                    intent.signal_id.to_string(),
                    intent.symbol.as_str(),
                    format!("{:?}", intent.side),
                    intent.qty,
                    intent.confidence,
                    intent.reward_risk,
                    intent.entry,
                    intent.stop_loss,
                    intent.take_profit,
                ],
            )
            .map_err(|e| TgError::Persist(format!("insert intent: {e}")))?;
        Ok(())
    }

    pub fn record_kill(&self, reason: &str) -> TgResult<()> {
        self.conn
            .execute(
                "INSERT INTO kill_events (ts, reason) VALUES (datetime('now'), ?1)",
                params![reason],
            )
            .map_err(|e| TgError::Persist(format!("kill event: {e}")))?;
        Ok(())
    }

    pub fn snapshot_equity(&self, equity: f64, balance: f64) -> TgResult<()> {
        self.conn
            .execute(
                "INSERT INTO equity_snapshots (ts, equity, balance) VALUES (datetime('now'), ?1, ?2)",
                params![equity, balance],
            )
            .map_err(|e| TgError::Persist(format!("equity: {e}")))?;
        Ok(())
    }

    /// Lean shadow-trade row (typed columns only — full history also in ZSTD archive).
    pub fn insert_shadow_trade(&self, trade: &ShadowTrade) -> TgResult<()> {
        self.conn
            .execute(
                r#"INSERT OR REPLACE INTO shadow_trades
                   (id, strategy, symbol, side, qty, entry, exit, pnl_usd, exit_reason,
                    opened_at, closed_at, would_have_status, would_have_pnl, regret_usd)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"#,
                params![
                    trade.id.0.to_string(),
                    trade.strategy_name,
                    trade.symbol.as_str(),
                    format!("{:?}", trade.side),
                    trade.qty,
                    trade.entry,
                    trade.exit,
                    trade.pnl_usd,
                    trade.exit_reason,
                    trade.opened_at.to_rfc3339(),
                    trade.closed_at.to_rfc3339(),
                    trade.would_have_status,
                    trade.would_have_pnl,
                    trade.regret_usd,
                ],
            )
            .map_err(|e| TgError::Persist(format!("insert shadow trade: {e}")))?;
        Ok(())
    }

    /// Load closed shadow trades for brain warm-start (oldest first).
    pub fn load_shadow_trades(&self, limit: usize) -> TgResult<Vec<ShadowTrade>> {
        let lim = limit.max(1) as i64;
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, strategy, symbol, side, qty, entry, exit, pnl_usd, exit_reason,
                          opened_at, closed_at, would_have_status, would_have_pnl, regret_usd
                   FROM shadow_trades
                   ORDER BY closed_at ASC
                   LIMIT ?1"#,
            )
            .map_err(|e| TgError::Persist(format!("prepare shadow trades: {e}")))?;
        let rows = stmt
            .query_map(params![lim], |row| {
                let id_s: String = row.get(0)?;
                let side_s: String = row.get(3)?;
                let opened_s: String = row.get(9)?;
                let closed_s: String = row.get(10)?;
                Ok((
                    id_s,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    side_s,
                    row.get::<_, f64>(4)?,
                    row.get::<_, f64>(5)?,
                    row.get::<_, f64>(6)?,
                    row.get::<_, f64>(7)?,
                    row.get::<_, String>(8)?,
                    opened_s,
                    closed_s,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, Option<f64>>(12)?,
                    row.get::<_, Option<f64>>(13)?,
                ))
            })
            .map_err(|e| TgError::Persist(format!("query shadow trades: {e}")))?;

        let mut out = Vec::new();
        for row in rows {
            let (
                id_s,
                strategy,
                symbol,
                side_s,
                qty,
                entry,
                exit,
                pnl_usd,
                exit_reason,
                opened_s,
                closed_s,
                would_status,
                would_pnl,
                regret,
            ) = row.map_err(|e| TgError::Persist(format!("row shadow trade: {e}")))?;
            let id = uuid::Uuid::parse_str(&id_s)
                .map_err(|e| TgError::Persist(format!("bad trade id: {e}")))?;
            let side = if side_s.eq_ignore_ascii_case("sell") {
                Side::Sell
            } else {
                Side::Buy
            };
            let opened_at = chrono::DateTime::parse_from_rfc3339(&opened_s)
                .map(|t| t.with_timezone(&chrono::Utc))
                .or_else(|_| {
                    chrono::NaiveDateTime::parse_from_str(&opened_s, "%Y-%m-%d %H:%M:%S%.f")
                        .or_else(|_| {
                            chrono::NaiveDateTime::parse_from_str(&opened_s, "%Y-%m-%d %H:%M:%S")
                        })
                        .map(|n| n.and_utc())
                })
                .unwrap_or_else(|_| chrono::Utc::now());
            let closed_at = chrono::DateTime::parse_from_rfc3339(&closed_s)
                .map(|t| t.with_timezone(&chrono::Utc))
                .or_else(|_| {
                    chrono::NaiveDateTime::parse_from_str(&closed_s, "%Y-%m-%d %H:%M:%S%.f")
                        .or_else(|_| {
                            chrono::NaiveDateTime::parse_from_str(&closed_s, "%Y-%m-%d %H:%M:%S")
                        })
                        .map(|n| n.and_utc())
                })
                .unwrap_or_else(|_| chrono::Utc::now());
            out.push(ShadowTrade {
                id: tg_core::ClientOrderId(id),
                strategy_name: strategy,
                symbol: Symbol::new(&symbol),
                side,
                qty,
                entry,
                exit,
                pnl_usd,
                exit_reason,
                opened_at,
                closed_at,
                original_stop_loss: 0.0,
                original_take_profit: 0.0,
                target_profit_usd: 2.0,
                max_loss_usd: 2.0,
                max_hold_seconds: 300,
                would_have_status: would_status.unwrap_or_else(|| "n/a".into()),
                would_have_pnl: would_pnl,
                would_have_exit: None,
                regret_usd: regret,
                gross_pnl_usd: pnl_usd,
                costs_usd: 0.0,
                net_pnl_usd: pnl_usd,
                path_mids: Vec::new(),
                path_rvol: 0.0,
                path_mom: 0.0,
                adverse_3: 0.0,
                open_rel_spread: 0.0,
                open_lag_ms: 0,
                decision_p_hat: 0.0,
                explore_kind: 0,
            });
        }
        Ok(out)
    }
}
