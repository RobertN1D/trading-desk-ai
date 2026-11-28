//! tg-engine — shadow-first scalp desk.
//!
//! Default: watch ticks → scan → multi-strategy → best-of-best → shadow blotter.
//! **Never** places MT5 orders. Live mode is hard-gated.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Timelike;
use tg_allocator::EdgeAllocator;
use tg_api::{
    blotter_from, new_shared, open_from, opens_from, scores_to_view, ticks_to_view, winner_from,
    SharedDesk,
};
use tg_core::{
    Allocator, DeskConfig, MarketFeed, Portfolio, Position, RiskDecision, RiskManager, ScoredSignal,
    StratCtx, TradingMode, UniverseSnapshot,
};
use tg_exec::{ShadowExecution, WouldHaveTrack};
use tg_feed::{ReplayFeed, SidecarFeed, StubFeed};
use tg_exec::ShadowFillModel;
use tg_learn::{cross_symbol_agreement, tape_mom, AdaptiveBrain};
use tg_persist::{
    runtime_paths, state_dir_from_sqlite, CompactArchive, DeskRuntimeState, SignalEnrich, Store,
    WouldHaveState,
};
use tg_risk::DeskRisk;
use tg_scanner::ConfidenceScanner;
use tg_strategy::{default_strategies, MicroHorizonMesh, STRATEGY_ROSTER};

enum Feed {
    Stub(StubFeed),
    Sidecar(SidecarFeed),
    Replay(ReplayFeed),
}

impl MarketFeed for Feed {
    fn subscribe(&mut self, symbols: &[tg_core::Symbol]) -> tg_core::TgResult<()> {
        match self {
            Feed::Stub(f) => f.subscribe(symbols),
            Feed::Sidecar(f) => f.subscribe(symbols),
            Feed::Replay(f) => f.subscribe(symbols),
        }
    }

    fn poll_ticks(&mut self) -> tg_core::TgResult<Vec<tg_core::Tick>> {
        match self {
            Feed::Stub(f) => f.poll_ticks(),
            Feed::Sidecar(f) => f.poll_ticks(),
            Feed::Replay(f) => f.poll_ticks(),
        }
    }

    fn poll_bars(&mut self, tf: tg_core::Timeframe) -> tg_core::TgResult<Vec<tg_core::Bar>> {
        match self {
            Feed::Stub(f) => f.poll_bars(tf),
            Feed::Sidecar(f) => f.poll_bars(tf),
            Feed::Replay(f) => f.poll_bars(tf),
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,tg_engine=debug".into()),
        )
        .init();

    let config_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config/desk.toml"));

    let mut cfg = DeskConfig::load_or_default(&config_path)
        .with_context(|| format!("load config {}", config_path.display()))?;
    cfg.assert_not_live_or_gated()
        .context("live trading is disabled")?;

    if let Ok(path) = std::env::var("TG_SQLITE") {
        if !path.trim().is_empty() {
            cfg.persist.sqlite_path = path;
        }
    }
    if let Ok(path) = std::env::var("TG_ARCHIVE") {
        if !path.trim().is_empty() {
            cfg.persist.archive_dir = path;
        }
    }

    // Optional fast shadow holds for stub smoke (still NO orders).
    if std::env::var("TG_SHADOW_FAST").ok().as_deref() == Some("1") {
        cfg.scalp.min_hold_seconds = 0;
        cfg.scalp.max_hold_seconds = 2;
        tracing::info!("TG_SHADOW_FAST=1 — min_hold=0 max_hold=2s (shadow only)");
    }

    let replay_env = std::env::var("TG_REPLAY").ok();
    let replay_days: Option<i64> = std::env::var("TG_REPLAY_DAYS")
        .ok()
        .and_then(|s| s.parse().ok());
    let feed_source = if let Some(ref r) = replay_env {
        if r == "1" || r.eq_ignore_ascii_case("stub") || r.eq_ignore_ascii_case("synthetic") {
            "replay-stub"
        } else {
            "replay-archive"
        }
    } else if cfg.bridge.enabled {
        "sidecar"
    } else {
        "stub"
    };

    tracing::info!(
        mode = ?cfg.mode.trading_mode,
        feed = feed_source,
        target_usd = cfg.scalp.target_profit_usd,
        max_loss_usd = cfg.scalp.max_loss_usd,
        min_rr = cfg.scalp.min_reward_risk,
        max_lot = cfg.scalp.max_lot_size,
        best_of_best = cfg.scalp.pick_best_of_best,
        hold = format!("{}-{}s", cfg.scalp.min_hold_seconds, cfg.scalp.max_hold_seconds),
        symbols = ?cfg.universe.symbols,
        sqlite = %cfg.persist.sqlite_path,
        archive = %cfg.persist.archive_dir,
        "desk loaded — SHADOW/NO ORDERS"
    );

    // A3: TG_EQUITY env > desk.toml starting_equity_usd > bridge.account_equity_usd > risk default.
    let base_equity = cfg.resolve_starting_equity();
    tracing::info!(
        base_equity,
        max_risk_per_trade_pct = cfg.risk.max_risk_per_trade_pct,
        "equity base for shadow book + risk gate"
    );

    let store = Store::open(&cfg.persist.sqlite_path).context("open sqlite")?;
    store
        .snapshot_equity(base_equity, base_equity)
        .context("equity snapshot")?;
    let mut archive =
        CompactArchive::open(&cfg.persist.archive_dir).context("open compact archive")?;

    let state_dir = state_dir_from_sqlite(&cfg.persist.sqlite_path);
    let (ckpt_path, runtime_path) = runtime_paths(&state_dir);
    tracing::info!(
        checkpoint = %ckpt_path.display(),
        runtime = %runtime_path.display(),
        "persistence paths"
    );

    let symbols = cfg.watchlist_symbols();
    let replay_loop = std::env::var("TG_REPLAY_LOOP")
        .ok()
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let mut feed = if let Some(ref r) = replay_env {
        if r == "1" || r.eq_ignore_ascii_case("stub") || r.eq_ignore_ascii_case("synthetic") {
            tracing::info!("TG_REPLAY={r} — synthetic StubFeed (moving tape; ignores sidecar)");
            Feed::Stub(StubFeed::new())
        } else {
            let path = if r == "archive" {
                cfg.persist.archive_dir.clone()
            } else {
                r.clone()
            };
            let mids = if let Some(days) = replay_days {
                let now_msc = chrono::Utc::now().timestamp_millis();
                let since_msc = now_msc - (days * 86_400_000);
                tracing::info!(days, since_msc, "loading ticks since last N days");
                CompactArchive::open(&path)
                    .ok()
                    .and_then(|a| a.load_mids_since(None, since_msc, 1_000_000).ok())
                    .unwrap_or_default()
            } else {
                CompactArchive::open(&path)
                    .ok()
                    .and_then(|a| a.load_mids(None, 100_000).ok())
                    .unwrap_or_default()
            };
            let ticks: Vec<tg_core::Tick> = mids
                .into_iter()
                .map(|m| {
                    let ts = chrono::TimeZone::timestamp_millis_opt(&chrono::Utc, m.ts_msc)
                        .single()
                        .unwrap_or_else(chrono::Utc::now);
                    tg_core::Tick {
                        symbol: tg_core::Symbol::new(m.symbol),
                        ts_exch: ts,
                        ts_local: ts,
                        bid: m.bid,
                        ask: m.ask,
                    }
                })
                .collect();
            tracing::info!(
                path = %path,
                ticks = ticks.len(),
                loop_replay = replay_loop,
                "TG_REPLAY archive — deterministic tick frames"
            );
            Feed::Replay(ReplayFeed::from_ticks(ticks, replay_loop))
        }
    } else if cfg.bridge.enabled {
        Feed::Sidecar(SidecarFeed::new(&cfg.bridge.sidecar_url))
    } else {
        Feed::Stub(StubFeed::new())
    };
    feed.subscribe(&symbols).context("subscribe")?;

    // Pull live MT5 account equity & contract specs (read-only) when sidecar is connected.
    let mut live_base_equity = base_equity;
    let mut synced_specs = false;
    let equity_env_set = std::env::var("TG_EQUITY")
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|v| v.is_finite() && v > 0.0)
        .unwrap_or(false);
    let mut broker_specs = Vec::new();
    if let Feed::Sidecar(ref s) = feed {
        if !equity_env_set {
            if let Some(acct) = s.poll_account() {
                live_base_equity = acct.equity;
                tracing::info!(
                    equity = acct.equity,
                    balance = acct.balance,
                    currency = %acct.currency,
                    "live MT5 account equity loaded (shadow risk scaling)"
                );
            }
        }
        broker_specs = s.poll_specs();
        if !broker_specs.is_empty() {
            synced_specs = true;
            tracing::info!(count = broker_specs.len(), "live MT5 symbol contract specs loaded");
        }
    }

    let mut scanner = ConfidenceScanner::from_config(&cfg);
    let mut strategies = default_strategies(&cfg);
    let mut micro_mesh = MicroHorizonMesh::from_config(&cfg);
    tracing::info!(
        micro_horizons = micro_mesh.horizon_count(),
        families = micro_mesh.family_count(),
        arms_per_symbol = micro_mesh.arms_per_symbol(),
        "micro-horizon mesh online (short TFs only; Rust scores all arms each poll)"
    );
    let mut risk = DeskRisk::from_config(&cfg, live_base_equity);
    let allocator = EdgeAllocator::from_config(&cfg);
    let mut brain = AdaptiveBrain::from_config(&cfg);
    let mut shadow = ShadowExecution::with_costs(cfg.costs.clone());
    if !broker_specs.is_empty() {
        shadow.set_symbol_specs(broker_specs);
    } else if replay_env.is_some() {
        // Cost-honest replay: apply default_symbol_specs for tick economics
        // shadow already uses default specs by default; log that replay uses them
        tracing::info!("replay using default SymbolSpec tick economics + desk.toml costs");
    }
    shadow.set_fill_model(ShadowFillModel {
        enabled: cfg.fill_model.enabled,
        tp_miss_ticks: cfg.fill_model.tp_miss_ticks,
        widen_reject_mult: cfg.fill_model.widen_reject_mult,
        open_reject_prob: cfg.fill_model.open_reject_prob,
    });
    shadow.set_adaptive_edge(cfg.adaptive_edge.clone());
    tracing::info!(
        adaptive = cfg.adaptive_edge.enabled,
        max_reward = cfg.adaptive_edge.max_reward_usd,
        max_risk = cfg.adaptive_edge.max_risk_usd,
        r_base = cfg.adaptive_edge.reward_risk_base,
        "adaptive edge budget online (replaces fixed $2 G/L)"
    );
    let latency_max_ms = cfg.latency.max_lag_ms;
    let disk0 = archive.disk_stats().unwrap_or_default();
    tracing::info!(
        signal_parts = disk0.signal_parts,
        trade_parts = disk0.trade_parts,
        tick_parts = disk0.tick_parts,
        bytes = disk0.total_bytes(),
        "archive disk health (F4)"
    );

    // --- Must-have 1+2: brain checkpoint OR archive/SQLite trade replay ---
    if ckpt_path.exists() {
        match AdaptiveBrain::load_checkpoint(&ckpt_path) {
            Ok(ckpt) => {
                let cells = ckpt.pairs.len();
                let fills = ckpt.global.trades;
                let eqs = ckpt.equations_learned;
                brain.restore_checkpoint(ckpt);
                let active_meta = state_dir.join("brain_checkpoint_active.txt");
                let active_ver = std::fs::read_to_string(&active_meta)
                    .ok()
                    .map(|s| s.lines().next().unwrap_or("").to_string())
                    .unwrap_or_else(|| format!("file={}", ckpt_path.display()));
                tracing::info!(
                    cells,
                    fills,
                    eqs,
                    phantoms = brain.snapshot().active_phantoms,
                    checkpoint = %active_ver,
                    "WARM-START · brain checkpoint restored"
                );
            }
            Err(e) => tracing::warn!(error = %e, "brain checkpoint unreadable — trying trade replay"),
        }
    }
    if !brain.is_warm() {
        let mut trades = archive.load_trades(2_000).unwrap_or_default();
        if trades.is_empty() {
            trades = store.load_shadow_trades(2_000).unwrap_or_default();
        }
        if !trades.is_empty() {
            let n = trades.len();
            brain.warm_start_from_trades(&trades);
            tracing::info!(replayed = n, "WARM-START · trade replay into brain");
        } else {
            tracing::info!("cold start — no checkpoint or closed trades yet");
        }
    }

    // --- Must-have 4: resume open + would-have (phantoms ride in checkpoint) ---
    if runtime_path.exists() {
        match DeskRuntimeState::load(&runtime_path) {
            Ok(mut rt) => {
                rt.migrate_legacy(); // Migrate old single-open to Vec
                let open_count = rt.opens.len();
                let open_syms: Vec<String> = rt.opens.iter().map(|p| p.intent.symbol.as_str().to_string()).collect();
                let wh_n = rt.would_haves.len();
                let closed_n = rt.closed.len();
                let would = rt
                    .would_haves
                    .into_iter()
                    .map(|w| WouldHaveTrack {
                        id: w.id,
                        side: w.side,
                        symbol: w.symbol,
                        entry: w.entry,
                        original_sl: w.original_sl,
                        original_tp: w.original_tp,
                        target_profit_usd: w.target_profit_usd,
                        max_loss_usd: w.max_loss_usd,
                        max_hold_seconds: w.max_hold_seconds,
                        opened_at: w.opened_at,
                        closed_pnl: w.closed_pnl,
                        qty: w.qty,
                    })
                    .collect();
                shadow.restore_runtime(rt.opens, rt.closed, rt.realized_pnl_usd, would);
                tracing::info!(
                    open_count,
                    open_syms = ?open_syms,
                    would_haves = wh_n,
                    closed = closed_n,
                    "RESUME · shadow runtime restored (multi-open)"
                );
                // Self-heal from blotter: quarantine death spirals + unstick meta-label.
                brain.seed_hard_closes_from_trades(&shadow.book().closed);
                let hs = brain.snapshot();
                if hs.heal_count > 0 {
                    tracing::warn!(
                        heal = hs.heal_count,
                        note = %hs.last_heal_note,
                        quarantined = ?hs.quarantined,
                        stale_floor = hs.exit_hints.stale_floor_secs,
                        "HEAL · warm-start self-improve applied"
                    );
                }
            }
            Err(e) => tracing::warn!(error = %e, "runtime state unreadable — starting flat"),
        }
    }

    // Lifetime book PnL still marks equity; *daily* counters start at 0 each process boot
    // so resume cannot trip daily-loss / defense on prior-session drawdown (#1).
    let mut portfolio = Portfolio {
        equity: live_base_equity + shadow.book().realized_pnl_usd + shadow.book().floating_pnl(),
        balance: live_base_equity + shadow.book().realized_pnl_usd,
        open_positions: Vec::new(),
        realized_pnl_today: 0.0,
    };

    let desk: SharedDesk = new_shared();
    {
        let mut g = desk.lock().unwrap();
        g.trading_mode = format!("{:?}", cfg.mode.trading_mode).to_lowercase();
        g.feed_source = feed_source.into();
        g.watchlist = cfg.universe.symbols.clone();
        g.strategies = STRATEGY_ROSTER.iter().map(|s| (*s).to_string()).collect();
        // Base roster + micro-horizon arms (families × short horizons) compete in best-of-best.
        g.strategy_count = STRATEGY_ROSTER.len() + micro_mesh.arms_per_symbol();
        g.target_profit_usd = cfg.scalp.target_profit_usd;
        g.max_lot_size = cfg.scalp.max_lot_size;
        g.pick_best_of_best = cfg.scalp.pick_best_of_best;
        g.max_open_positions = cfg.scalp.max_open_positions;
        g.live_orders = false;
    }

    // H: bind the dashboard port BEFORE the loop. Busy port (Windows 10048) = fatal startup error
    // so we never run a "headless" desk by accident. TG_API_OPTIONAL=1 → warn + api_ok=false.
    let api_bind = cfg.api.bind.clone();
    let api_optional = std::env::var("TG_API_OPTIONAL").ok().as_deref() == Some("1");
    match tg_api::bind(&api_bind).await {
        Ok(listener) => {
            let api_desk = desk.clone();
            tokio::spawn(async move {
                if let Err(e) = tg_api::serve_listener(listener, api_desk.clone()).await {
                    tracing::error!(error = %e, "api server stopped");
                    if let Ok(mut g) = api_desk.lock() {
                        g.api_ok = false;
                    }
                }
            });
        }
        Err(e) => {
            let busy = e.kind() == std::io::ErrorKind::AddrInUse || e.raw_os_error() == Some(10048);
            tracing::error!(
                bind = %api_bind,
                error = %e,
                port_in_use = busy,
                "API bind failed — dashboard unavailable"
            );
            if !api_optional {
                anyhow::bail!(
                    "api bind {api_bind} failed ({e}){} — stop the other engine or set TG_API_OPTIONAL=1",
                    if busy { " [port in use / 10048]" } else { "" }
                );
            }
            if let Ok(mut g) = desk.lock() {
                g.api_ok = false;
            }
        }
    }

    // TG_CYCLES=0 → run forever. Default forever when sidecar is on; 5 for CI/stub smoke.
    // When TG_REPLAY is set without TG_CYCLES, run until replay frames done (finite).
    let cycles: u64 = std::env::var("TG_CYCLES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(if replay_env.is_some() && !replay_loop {
            u64::MAX // Run until replay frames exhausted
        } else if cfg.bridge.enabled {
            0 // Forever for live sidecar
        } else {
            5 // 5 cycles for stub smoke
        });
    let forever = cycles == 0 || (replay_env.is_some() && !replay_loop && cycles == u64::MAX);
    // TG_FAST_REPLAY=1 → no inter-cycle sleep (archive backtests / ablations).
    let fast_replay = std::env::var("TG_FAST_REPLAY")
        .ok()
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let poll_ms: u64 = if fast_replay {
        0
    } else {
        std::env::var("TG_POLL_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(500)
    };
    if fast_replay {
        tracing::info!("TG_FAST_REPLAY=1 — zero poll sleep");
    }

    let mut perr = PersistErrors::default();
    let mut cycle: u64 = 0;
    let mut quiet_streak: u64 = 0;
    let mut flatten_drill_done = false;
    let alert_url = cfg.alerts.webhook_url.trim().to_string();
    let quiet_alert_n = cfg.alerts.quiet_signal_cycles.max(1);
    let alerts_log = state_dir.join("alerts.log");
    // B6: synthetic M1 bars from tick mids (engine-local; not a broker chart).
    let mut m1_builders: HashMap<String, (i64, f64, f64, f64, f64)> = HashMap::new();
    let mut m1_bars: Vec<tg_core::Bar> = Vec::new();
    // Rolling relative-spread history per symbol for market-state percentile.
    let mut spread_hist: HashMap<String, VecDeque<f64>> = HashMap::new();
    // Recent mids per symbol for micro-range position.
    let mut mid_hist: HashMap<String, VecDeque<f64>> = HashMap::new();
    // Replay summary tracking
    let replay_started_at = chrono::Utc::now();
    let mut max_open_seen: usize = 0;
    let mut total_ticks: usize = 0;
    let mut total_frames: u64 = 0;
    loop {
        cycle += 1;
        if !forever && cycle > cycles {
            break;
        }
        if risk.is_halted() {
            tracing::warn!("halted — shadow loop stopping");
            break;
        }

        let ticks = match feed.poll_ticks() {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "poll_ticks failed — retrying");
                if let Ok(mut g) = desk.lock() {
                    g.feed_note = Some(e.to_string());
                }
                tokio::time::sleep(Duration::from_millis(poll_ms)).await;
                continue;
            }
        };

        // Replay tracking
        if ticks.is_empty() && matches!(feed, Feed::Replay(_)) && !replay_loop {
            tracing::info!("replay frames exhausted (loop=false) — stopping");
            break;
        }
        total_ticks += ticks.len();
        if !ticks.is_empty() {
            total_frames += 1;
        }
        max_open_seen = max_open_seen.max(shadow.open_count());

        // D4: one-shot flatten drill (shadow only) — set TG_FLATTEN_DRILL=1.
        if !flatten_drill_done && std::env::var("TG_FLATTEN_DRILL").ok().as_deref() == Some("1")
        {
            flatten_drill_done = true;
            let trades = shadow.force_close(&ticks, "flatten_drill");
            if trades.is_empty() {
                desk_alert(
                    &alerts_log,
                    &alert_url,
                    "flatten_drill",
                    "flat — nothing to flatten (drill logged)",
                );
            } else {
                for trade in trades {
                    brain.observe_close(&trade);
                    risk.record_realized_pnl(trade.pnl_usd);
                    let _ = store.insert_shadow_trade(&trade);
                    let _ = archive.push_trade(&trade);
                    desk_alert(
                        &alerts_log,
                        &alert_url,
                        "flatten_drill",
                        &format!("closed {} pnl={:.2}", trade.symbol, trade.pnl_usd),
                    );
                }
            }
            tracing::warn!("D4 flatten drill complete (NO MT5 orders)");
        }

        brain.tick_cycle(cycle);
        shadow.set_exit_hints(brain.exit_hints().clone());
        brain.record_tape(&ticks);
        // E2: per-symbol freshness — one lagged symbol (e.g. .DXA- ~20m behind)
        // must NOT wipe FX/metal opps for the whole cycle. Ignore hour+ skew
        // (broker clock wrong ≠ stale tape). Negative lag (exch ahead) = fine.
        const CLOCK_SKEW_IGNORE_MS: i64 = 3_600_000; // 1h
        let tick_lag_ms = |t: &tg_core::Tick| -> i64 {
            (t.ts_local - t.ts_exch).num_milliseconds().max(0)
        };
        let tick_is_fresh = |t: &tg_core::Tick| -> bool {
            if latency_max_ms <= 0 {
                return true;
            }
            let lag = tick_lag_ms(t);
            lag <= latency_max_ms || lag >= CLOCK_SKEW_IGNORE_MS
        };
        let max_lag_ms = ticks.iter().map(tick_lag_ms).max().unwrap_or(0);
        let fresh_ticks: Vec<_> = ticks.iter().filter(|t| tick_is_fresh(t)).cloned().collect();
        let dropped_stale = ticks.len().saturating_sub(fresh_ticks.len());
        if dropped_stale > 0 {
            tracing::debug!(
                dropped_stale,
                kept = fresh_ticks.len(),
                max_lag_ms,
                "dropped stale-lagged symbols; scanning fresh only"
            );
        }
        // Whole-feed stale only if *every* tick failed freshness (nothing to trade).
        let stale_feed = !ticks.is_empty() && fresh_ticks.is_empty();
        // Durable mid tape — offline phantom grading + mom-floor evidence.
        perr.track("archive.push_ticks", archive.push_ticks(&ticks));
        // Learn from skipped proposals' what-if paths against real tick history.
        brain.resolve_phantoms(&ticks);
        // After early closes: keep tracking original SL/TP — blotter + learn regret.
        for trade in shadow.resolve_would_haves(&ticks) {
            brain.observe_would_have(&trade);
            let _ = store.insert_shadow_trade(&trade);
            let _ = archive.push_trade(&trade);
        }

        // Always mark open shadow vs ticks (adapt SL/TP + exits) before new entries.
        let closed_trades = shadow.on_ticks(&ticks);
        for trade in &closed_trades {
            brain.observe_close(trade);
            portfolio.realized_pnl_today += trade.pnl_usd;
            risk.record_realized_pnl(trade.pnl_usd);
            let _ = store.insert_shadow_trade(trade);
            let _ = archive.push_trade(trade);
        }
        
        // Rebuild portfolio from ALL shadow opens every cycle
        portfolio.equity =
            live_base_equity + portfolio.realized_pnl_today + shadow.book().floating_pnl();
        portfolio.open_positions = shadow
            .book()
            .opens
            .iter()
            .map(|p| Position {
                symbol: p.intent.symbol.clone(),
                qty: p.intent.qty,
                avg_px: p.intent.entry,
                side: p.intent.side,
                strategy_id: tg_core::StrategyId::from_name(&p.intent.strategy_name),
                opened_at: p.intent.opened_at,
            })
            .collect();

        let ctx = StratCtx {
            portfolio: portfolio.clone(),
            now: None,
        };

        // Feed tick history into stateful strategies + micro-horizon mesh.
        for tick in &ticks {
            micro_mesh.on_tick(tick);
            for strat in strategies.iter_mut() {
                let _ = strat.on_tick(tick, &ctx);
            }
        }

        for t in &ticks {
            let mid = t.mid();
            if mid <= 0.0 {
                continue;
            }
            let minute = t.ts_exch.timestamp() / 60;
            let key = t.symbol.as_str().to_string();
            match m1_builders.get_mut(&key) {
                Some((m, o, h, l, c)) if *m == minute => {
                    *h = h.max(mid);
                    *l = l.min(mid);
                    *c = mid;
                }
                Some((m, o, h, l, c)) => {
                    let closed = tg_core::Bar {
                        symbol: t.symbol.clone(),
                        timeframe: tg_core::Timeframe::M1,
                        open: *o,
                        high: *h,
                        low: *l,
                        close: *c,
                        volume: 0.0,
                        ts: chrono::TimeZone::timestamp_opt(&chrono::Utc, *m * 60, 0)
                            .single()
                            .unwrap_or(t.ts_exch),
                    };
                    // Feed closed M1 into strategies so they can maintain ATR/EMA/VWAP state.
                    for strat in strategies.iter_mut() {
                        let _ = strat.on_bar(&closed, &ctx);
                    }
                    m1_bars.push(closed);
                    if m1_bars.len() > 2_000 {
                        let drain = m1_bars.len() - 2_000;
                        m1_bars.drain(0..drain);
                    }
                    *m = minute;
                    *o = mid;
                    *h = mid;
                    *l = mid;
                    *c = mid;
                }
                None => {
                    m1_builders.insert(key, (minute, mid, mid, mid, mid));
                }
            }
        }
        let snapshot = UniverseSnapshot {
            ticks: if stale_feed {
                Vec::new()
            } else {
                fresh_ticks.clone()
            },
            bars: m1_bars.clone(),
        };
        let opps = if stale_feed {
            brain.note_idle_skip(&format!(
                "stale_feed all symbols lagged (max_lag_ms={max_lag_ms} > max={latency_max_ms})"
            ));
            Vec::new()
        } else {
            scanner.scan_stateful(&snapshot)
        };

        let mut signals = Vec::new();
        let mut strategy_emits: u64 = 0;
        let mut mesh_emits: u64 = 0;
        for opp in &opps {
            for strat in strategies.iter_mut() {
                if !strat.symbols().iter().any(|s| s == &opp.symbol) {
                    continue;
                }
                if let Some(sig) = strat.on_opportunity(opp, &ctx) {
                    strategy_emits += 1;
                    signals.push(sig);
                }
            }
            // Fan-out: same symbol across many SHORT horizons (5s…3m) — cheap in Rust.
            for sig in micro_mesh.propose_with_equity(opp, portfolio.equity) {
                mesh_emits += 1;
                signals.push(sig);
            }
        }
        // Adaptive best-of-best: organism re-ranks with tape momentum + learned cells.
        let ranked = brain.rank_signals(&signals, &opps);
        let learned_scores: std::collections::HashMap<uuid::Uuid, f64> = ranked
            .iter()
            .map(|(s, score)| (s.id, *score))
            .collect();
        let scored: Vec<ScoredSignal> = ranked
            .into_iter()
            .map(|(signal, score)| ScoredSignal { signal, score })
            .collect();

        let mut selected_id = None;
        let mut pick = scored.clone();
        // Challenger explore may reorder before truncate; keep a short ladder.
        if pick.len() > 8 {
            pick.truncate(8);
        }
        let explore_kind = brain.maybe_force_challenger(&mut pick);
        // Keep a short ladder (#1..#8). Gate failures on #1 must not idle the desk
        // when #2+ would clear approve_entry — truncate happens after the gate loop.

        // Update market-state rings from this cycle's opportunities / ticks.
        for opp in &opps {
            let key = opp.symbol.as_str().to_string();
            let sh = spread_hist.entry(key.clone()).or_default();
            sh.push_back(opp.relative_spread);
            while sh.len() > 120 {
                sh.pop_front();
            }
            let mh = mid_hist.entry(key).or_default();
            mh.push_back(opp.mid);
            while mh.len() > 60 {
                mh.pop_front();
            }
        }

        // Exceptional switch: when at capacity AND challenger is near-certain exceptional upgrade.
        // With multi-open, prefer filling free slots first; switch only when full.
        let at_capacity = shadow.open_count() >= cfg.scalp.max_open_positions;
        if at_capacity && shadow.has_open() {
            if let (Some(challenger), Some(oldest_open)) = (pick.first(), shadow.book().opens.first().cloned()) {
                let opp = opps.iter().find(|o| o.symbol == challenger.signal.symbol);
                if brain.should_exceptional_switch(&cfg, challenger, &oldest_open, opp) {
                    let from = format!(
                        "{} {} {}",
                        oldest_open.intent.strategy_name,
                        format!("{:?}", oldest_open.intent.side).to_uppercase(),
                        oldest_open.intent.symbol
                    );
                    // Close just the oldest position to make room
                    if let Some(trade) = shadow.force_close_symbol(&ticks, "exceptional_switch", oldest_open.intent.symbol.as_str()) {
                        brain.observe_close(&trade);
                        portfolio.realized_pnl_today += trade.pnl_usd;
                        risk.record_realized_pnl(trade.pnl_usd);
                        let _ = store.insert_shadow_trade(&trade);
                        let _ = archive.push_trade(&trade);
                    }
                    let to = format!(
                        "{} {} {}",
                        challenger.signal.strategy_name,
                        format!("{:?}", challenger.signal.side).to_uppercase(),
                        challenger.signal.symbol
                    );
                    brain.note_switch(&from, &to);
                    tracing::info!(%from, %to, "exceptional switch (still NO MT5 orders)");
                }
            }
        }

        // Open when free slots available AND near-sure. Idle is default — learn from proposals/phantoms
        // without forcing a trade. Best-of-best must clear brain.approve_entry gates.
        // With multi-open: fill as many free slots as the ranked ladder allows.
        let free_slots = cfg
            .scalp
            .max_open_positions
            .saturating_sub(portfolio.open_positions.len());
        if free_slots > 0 {
            let mut intents_to_open = Vec::new();
            let mut last_why = String::new();
            // Ranked ladder fills every free slot (cap walk at pick size / free slots).
            let ladder_n = pick.len().min(free_slots.max(8));
            
            // Per-symbol / family / mesh / side clone tracking for diversity gates.
            let mut symbol_counts: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            let mut family_side_counts: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            let mut symbol_side_counts: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            let mut symbol_sides: std::collections::HashMap<String, tg_core::Side> =
                std::collections::HashMap::new();
            let mut mesh_sym_counts: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            // Provisional exposure counts — risk.approve sees stale portfolio during
            // ladder build; without this, N metal/FX intents can all clear max_metals=1
            // before the open loop updates portfolio.
            let mut prov_metals = 0usize;
            let mut prov_fx_eu = 0usize;
            let family_of = |name: &str| name.split('@').next().unwrap_or(name).to_string();
            for pos in shadow.book().opens.iter() {
                let sym = pos.intent.symbol.as_str().to_string();
                *symbol_counts.entry(sym.clone()).or_insert(0) += 1;
                let fam = family_of(&pos.intent.strategy_name);
                let fs_key = format!("{}|{}|{:?}", fam, sym, pos.intent.side);
                *family_side_counts.entry(fs_key).or_insert(0) += 1;
                let ss_key = format!("{}|{:?}", sym, pos.intent.side);
                *symbol_side_counts.entry(ss_key).or_insert(0) += 1;
                symbol_sides.insert(sym.clone(), pos.intent.side);
                match tg_risk::exposure_group(sym.as_str()) {
                    "metals" => prov_metals += 1,
                    "fx_eu" => prov_fx_eu += 1,
                    _ => {}
                }
                if pos.intent.strategy_name.starts_with("mh-") {
                    *mesh_sym_counts.entry(sym).or_insert(0) += 1;
                }
            }

            // Keep the highest-ranked skip reason (don't let #8 overwrite #1).
            let mut best_skip_rank = usize::MAX;
            let mut note_skip = |rank: usize, why: String, last_why: &mut String| {
                if rank < best_skip_rank {
                    best_skip_rank = rank;
                    *last_why = why;
                }
            };

            for i in 0..ladder_n {
                if intents_to_open.len() >= free_slots {
                    break;
                }
                let cand = &pick[i];
                let rank = i + 1;
                
                // Skip if max_per_symbol reached
                let sym_count = symbol_counts.get(cand.signal.symbol.as_str()).copied().unwrap_or(0);
                if sym_count >= cfg.scalp.max_per_symbol {
                    note_skip(
                        rank,
                        format!(
                            "#{} max_per_symbol={} reached for {}",
                            rank, cfg.scalp.max_per_symbol, cand.signal.symbol
                        ),
                        &mut last_why,
                    );
                    continue;
                }
                // Block self-hedge on the same symbol (Buy+Sell = double costs, zero thesis).
                if cfg.scalp.block_opposite_side_same_symbol {
                    if let Some(open_side) = symbol_sides.get(cand.signal.symbol.as_str()) {
                        if *open_side != cand.signal.side {
                            note_skip(
                                rank,
                                format!("#{} opposite-side block on {}", rank, cand.signal.symbol),
                                &mut last_why,
                            );
                            continue;
                        }
                    }
                }
                // Cross-family clone: same symbol+side counts as one bet regardless of arm name.
                let ss_key = format!("{}|{:?}", cand.signal.symbol.as_str(), cand.signal.side);
                let ss_n = symbol_side_counts.get(&ss_key).copied().unwrap_or(0);
                if ss_n >= cfg.scalp.max_same_symbol_side_per_symbol.max(1) {
                    note_skip(
                        rank,
                        format!("#{} symbol+side cap on {}", rank, cand.signal.symbol),
                        &mut last_why,
                    );
                    continue;
                }
                // Anti-clone: one open per family+side+symbol (blocks @60/@90/@120 stack).
                let fam = family_of(&cand.signal.strategy_name);
                let fs_key = format!(
                    "{}|{}|{:?}",
                    fam,
                    cand.signal.symbol.as_str(),
                    cand.signal.side
                );
                let fs_n = family_side_counts.get(&fs_key).copied().unwrap_or(0);
                if fs_n >= cfg.scalp.max_same_family_side_per_symbol.max(1) {
                    note_skip(
                        rank,
                        format!("#{} clone family+side cap ({fam})", rank),
                        &mut last_why,
                    );
                    continue;
                }
                if cand.signal.strategy_name.starts_with("mh-") {
                    let mesh_n = mesh_sym_counts
                        .get(cand.signal.symbol.as_str())
                        .copied()
                        .unwrap_or(0);
                    if mesh_n >= cfg.scalp.max_mesh_opens_per_symbol.max(1) {
                        note_skip(
                            rank,
                            format!(
                                "#{} mesh-per-symbol cap {}",
                                rank, cfg.scalp.max_mesh_opens_per_symbol
                            ),
                            &mut last_why,
                        );
                        continue;
                    }
                }
                
                let opp = opps.iter().find(|o| o.symbol == cand.signal.symbol);
                match brain.approve_entry(cand, opp) {
                    Ok(()) => {
                        // Provisional allocate single candidate for risk check.
                        let one = vec![cand.clone()];
                        let trial = allocator.allocate(
                            &one,
                            tg_core::CapitalState {
                                equity: portfolio.equity,
                                free_slots: 1,
                            },
                        );
                        if let Some(intent) = trial.first() {
                            let verdict = risk.approve(intent, &portfolio);
                            if verdict.decision == RiskDecision::Reject {
                                note_skip(
                                    rank,
                                    format!("#{} risk: {}", rank, verdict.reason),
                                    &mut last_why,
                                );
                                continue;
                            }
                            // Ladder-local exposure — portfolio not yet updated.
                            let eg = tg_risk::exposure_group(intent.symbol.as_str());
                            if eg == "metals" && prov_metals >= cfg.exposure.max_metals.max(1) {
                                note_skip(
                                    rank,
                                    format!(
                                        "#{} exposure: metals already {prov_metals} ≥ max {}",
                                        rank, cfg.exposure.max_metals
                                    ),
                                    &mut last_why,
                                );
                                continue;
                            }
                            if eg == "fx_eu"
                                && prov_fx_eu >= cfg.exposure.max_fx_correlated.max(1)
                            {
                                note_skip(
                                    rank,
                                    format!(
                                        "#{} exposure: fx_eu already {prov_fx_eu} ≥ max {}",
                                        rank, cfg.exposure.max_fx_correlated
                                    ),
                                    &mut last_why,
                                );
                                continue;
                            }
                            intents_to_open.push(intent.clone());
                            let sym = intent.symbol.as_str().to_string();
                            *symbol_counts.entry(sym.clone()).or_insert(0) += 1;
                            *family_side_counts.entry(fs_key.clone()).or_insert(0) += 1;
                            *symbol_side_counts.entry(ss_key.clone()).or_insert(0) += 1;
                            symbol_sides.insert(sym.clone(), cand.signal.side);
                            if cand.signal.strategy_name.starts_with("mh-") {
                                *mesh_sym_counts.entry(sym).or_insert(0) += 1;
                            }
                            match eg {
                                "metals" => prov_metals += 1,
                                "fx_eu" => prov_fx_eu += 1,
                                _ => {}
                            }
                            if i > 0 {
                                tracing::info!(
                                    rank = rank,
                                    strategy = %cand.signal.strategy_name,
                                    symbol = %cand.signal.symbol,
                                    "ladder slot filled"
                                );
                            }
                        }
                    }
                    Err(why) => {
                        note_skip(rank, format!("#{} {}", rank, why), &mut last_why);
                    }
                }
            }
            
            if intents_to_open.is_empty() && !last_why.is_empty() {
                brain.note_idle_skip(&last_why);
                tracing::debug!(%last_why, "IDLE — ladder exhausted");
            }
            
            // Don't overwrite real gate reasons (EV/conf/caps) with a generic idle.
            let intents = if !intents_to_open.is_empty() {
                intents_to_open
            } else if pick.is_empty() {
                if opps.is_empty() {
                    brain.note_idle_skip("no scanner opportunities");
                } else if signals.is_empty() {
                    brain.note_idle_skip("quiet tape — opps without strategy/mesh emits (mom floor)");
                } else {
                    brain.note_idle_skip("signals present but none ranked/eligible");
                }
                Vec::new()
            } else {
                Vec::new()
            };
            for mut intent in intents {
                // Kelly modulates size but never goes microscopic — watchable lot on desk.
                let size_mult = brain.size_mult_for(intent.signal_id).max(0.50);
                intent.qty = (cfg.scalp.max_lot_size * size_mult).min(0.01);
                if intent.qty < 0.005 {
                    continue;
                }
                let verdict = risk.approve(&intent, &portfolio);
                if verdict.decision == RiskDecision::Approve {
                    let spr = ticks
                        .iter()
                        .find(|t| t.symbol == intent.symbol)
                        .map(|t| t.spread())
                        .unwrap_or(0.0);
                    if let Err(why) = shadow.accept_open(intent.symbol.as_str(), spr) {
                        brain.note_idle_skip(&why);
                        tracing::debug!(%why, "fill model rejected open");
                        continue;
                    }
                    let _ = store.insert_intent(&intent);
                    selected_id = Some(intent.signal_id);
                    let scored = pick
                        .iter()
                        .find(|s| s.signal.id == intent.signal_id)
                        .or_else(|| pick.first());
                    let strat_name = scored
                        .map(|s| s.signal.strategy_name.clone())
                        .unwrap_or_else(|| "unknown".into());
                    if let Some(s) = scored {
                        shadow.set_pending_score(s.score);
                        let opp = opps.iter().find(|o| o.symbol == s.signal.symbol);
                        let lag = ticks
                            .iter()
                            .find(|t| t.symbol == s.signal.symbol)
                            .map(|t| (t.ts_local - t.ts_exch).num_milliseconds())
                            .unwrap_or(0);
                        let p_hat = brain.calibrated_p_for(&s.signal, opp);
                        shadow.set_pending_decision_ctx(
                            opp.map(|o| o.relative_spread).unwrap_or(0.0),
                            lag,
                            p_hat,
                            explore_kind,
                        );
                    }
                    // Shadow only — never MT5. Pass tick so side_fills enter at ask/bid.
                    let tick = ticks.iter().find(|t| t.symbol == intent.symbol);
                    let opened = shadow.open_shadow_at(intent.clone(), strat_name, tick);
                    portfolio.open_positions.push(Position {
                        symbol: opened.symbol.clone(),
                        qty: opened.qty,
                        avg_px: opened.entry,
                        side: opened.side,
                        strategy_id: intent.strategy_id,
                        opened_at: opened.opened_at,
                    });
                } else {
                    tracing::debug!(reason = %verdict.reason, "risk rejected");
                    if verdict.reason.contains("exposure") {
                        brain.note_idle_skip(&verdict.reason);
                    }
                }
            }
        }

        // Archive ALL signals after selection is known (B1: selected flag must be truthful).
        // Compact market-state vector logged every emit for online + offline learning.
        let session = session_bucket_utc(chrono::Utc::now().hour());
        for sig in &signals {
            let opp = opps.iter().find(|o| o.symbol == sig.symbol);
            let key = sig.symbol.as_str();
            let mom = tape_mom(opp);
            let rel = opp.map(|o| o.relative_spread).unwrap_or(0.0);
            let rvol = opp
                .and_then(|o| o.sigma_per_sec)
                .unwrap_or(0.0) as f32;
            let spread_pctile = spread_percentile(spread_hist.get(key), rel) as f32;
            let range_pos = micro_range_pos(mid_hist.get(key), opp.map(|o| o.mid).unwrap_or(sig.entry))
                as f32;
            let arm_streak = brain.arm_streak(sig.strategy_name.as_str(), key) as f32;
            let cross_agree = cross_symbol_agreement(&opps, mom) as f32;
            let enrich = SignalEnrich {
                mid: opp.map(|o| o.mid as f32).unwrap_or(sig.entry as f32),
                mom: mom as f32,
                rel_spread: rel as f32,
                selected: selected_id == Some(sig.id),
                calibrated_p: brain.calibrated_p_for(sig, opp) as f32,
                rvol,
                spread_pctile,
                session,
                range_pos,
                arm_streak,
                cross_agree,
                explore_kind: if selected_id == Some(sig.id) {
                    explore_kind
                } else {
                    0
                },
            };
            perr.track(
                "archive.push_signal",
                archive.push_signal_enriched(sig, enrich),
            );
        }

        // Mathematical notes for EVERY proposal (selected + skipped phantoms).
        brain.journal_proposals(
            &signals,
            &learned_scores,
            &opps,
            selected_id,
            cfg.scalp.max_hold_seconds,
        );
        // Parallel batch learn from ALL proposal equations this cycle (soft marks).
        brain.batch_parallel_learn(&signals, &opps);

        // H3: quiet-tape pager — opps without signals for N cycles.
        if !opps.is_empty() && signals.is_empty() && !shadow.has_open() {
            quiet_streak = quiet_streak.saturating_add(1);
            if quiet_streak == quiet_alert_n {
                desk_alert(
                    &alerts_log,
                    &alert_url,
                    "quiet_tape",
                    &format!("opps>0 signals=0 for {quiet_streak} cycles"),
                );
            }
        } else {
            quiet_streak = 0;
        }
        if perr.count > 0 && cycle % 60 == 1 {
            desk_alert(
                &alerts_log,
                &alert_url,
                "persist_fail",
                &perr.last,
            );
        }

        // Keep top race on dashboard — ladder fills free slots under diversity caps.
        let mut desk_scores = scored.clone();
        desk_scores.truncate(15);

        let (mt5_connected, feed_note) = match &feed {
            Feed::Sidecar(s) => (s.mt5_connected, s.last_note.clone()),
            Feed::Stub(_) => (
                false,
                Some(if feed_source.starts_with("replay") {
                    "TG_REPLAY synthetic StubFeed (moving tape)".into()
                } else {
                    "stub feed (set bridge.enabled=true for MT5 ticks)".into()
                }),
            ),
            Feed::Replay(r) => (
                false,
                Some(format!("TG_REPLAY archive frames={}", r.frame_count())),
            ),
        };

        // Refresh live MT5 equity & specs every 120 cycles (or once specs sync after MT5 opens).
        if cycle % 120 == 0 {
            if let Feed::Sidecar(ref s) = feed {
                if !synced_specs {
                    let sp = s.poll_specs();
                    if !sp.is_empty() {
                        shadow.set_symbol_specs(sp);
                        synced_specs = true;
                        tracing::info!("late MT5 symbol contract specs synced");
                    }
                }
                if !equity_env_set {
                    if let Some(acct) = s.poll_account() {
                        if acct.equity > 0.0 {
                            live_base_equity = acct.equity;
                        }
                    }
                }
            }
        }

        portfolio.equity =
            live_base_equity + portfolio.realized_pnl_today + shadow.book().floating_pnl();
        risk.on_equity(portfolio.equity);
        brain.set_defense_score_bump(risk.defense_score_bump());

        let learn_snap = brain.snapshot();
        let open_n = shadow.open_count();
        let max_open = cfg.scalp.max_open_positions;
        let free_now = max_open.saturating_sub(open_n);
        let idle_why = if free_now == 0 {
            format!("at capacity {open_n}/{max_open}")
        } else if !learn_snap.last_idle_reason.is_empty() {
            // Still surface gate reasons while slots remain (don't hide behind "has open").
            learn_snap.last_idle_reason.clone()
        } else {
            String::new()
        };
        let arch = archive.stats();
        let disk = archive.disk_stats().unwrap_or(disk0);

        if let Ok(mut g) = desk.lock() {
            g.cycle = cycle;
            g.ticks = ticks_to_view(&ticks);
            g.scores = scores_to_view(&desk_scores);
            g.winner = winner_from(&desk_scores);
            g.shadow = shadow.book().clone();
            g.open_view = open_from(shadow.book());
            g.opens = opens_from(shadow.book());
            g.open_count = open_n;
            g.max_open_positions = max_open;
            g.blotter = blotter_from(shadow.book());
            g.last_closed = closed_trades.last().cloned();
            g.realized_pnl_usd = shadow.book().realized_pnl_usd;
            g.floating_pnl_usd = shadow.book().floating_pnl();
            g.total_pnl_usd = shadow.book().total_pnl();
            g.mt5_connected = mt5_connected;
            g.feed_note = feed_note;
            g.halted = risk.is_halted();
            g.live_orders = false;
            g.funnel_opps = opps.len() as u64;
            g.funnel_signals = signals.len() as u64;
            g.funnel_strategy_signals = strategy_emits;
            g.funnel_mesh_signals = mesh_emits;
            g.funnel_ranked = scored.len() as u64;
            g.funnel_idle_reason = idle_why.clone();
            g.account_equity = portfolio.equity;
            g.persist_errors = perr.count;
            g.persist_last_error = perr.last.clone();
            g.archive_signals = arch.signals_flushed;
            g.archive_trades = arch.trades_flushed;
            g.archive_ticks = arch.ticks_flushed;
            g.archive_parts = arch.parts_written;
            g.archive_pending = arch.pending as u64;
            g.archive_disk_parts = disk.total_parts();
            g.archive_disk_bytes = disk.total_bytes();
            g.latency_max_ms = max_lag_ms;
            g.defense_state = risk.defense_state().as_str().into();
            g.fill_rejects = shadow.fill_rejects;
            g.learn = Some(learn_snap);
        }

        let winner = scored.first().map(|s| {
            format!(
                "{}@{} conf={:.2} score={:.3}",
                s.signal.strategy_name, s.signal.symbol, s.signal.confidence, s.score
            )
        });

        if cycle % 60 == 0 {
            let _ = archive.flush();
            persist_desk_state(&brain, &shadow, &ckpt_path, &runtime_path);
        }
        if cycle == 1 || cycle % 20 == 0 || forever && cycle <= 3 {
            let arch = archive.stats();
            tracing::info!(
                cycle,
                opps = opps.len(),
                signals = signals.len(),
                scored = scored.len(),
                open = open_n,
                max_open,
                free = free_now,
                pnl = shadow.book().total_pnl(),
                closed = shadow.book().closed.len(),
                warm = brain.is_warm(),
                idle = idle_why.as_str(),
                winner = winner.as_deref().unwrap_or("none"),
                archive_signals = arch.signals_flushed,
                archive_trades = arch.trades_flushed,
                archive_ticks = arch.ticks_flushed,
                archive_parts = arch.parts_written,
                archive_pending = arch.pending,
                "shadow cycle (NO ORDERS)"
            );
        }

        tokio::time::sleep(Duration::from_millis(poll_ms)).await;
    }

    let _ = archive.flush();
    persist_desk_state(&brain, &shadow, &ckpt_path, &runtime_path);
    let arch = archive.stats();
    let _ = TradingMode::Shadow;
    
    // Write replay summary when in replay mode
    if replay_env.is_some() && replay_env.as_deref() != Some("1") {
        write_replay_summary(
            &state_dir,
            replay_days,
            total_ticks,
            total_frames,
            shadow.book().closed.len(),
            shadow.book().realized_pnl_usd,
            shadow.book().total_pnl(),
            max_open_seen,
            shadow.open_count(),
            live_base_equity,
            portfolio.equity,
            replay_started_at,
            cfg.scalp.max_open_positions,
            cfg.scalp.max_per_symbol,
        );
    }
    
    tracing::info!(
        pnl = shadow.book().total_pnl(),
        closed = shadow.book().closed.len(),
        warm = brain.is_warm(),
        archive_signals = arch.signals_flushed,
        archive_trades = arch.trades_flushed,
        archive_ticks = arch.ticks_flushed,
        archive_parts = arch.parts_written,
        "engine stop — zero MT5 orders placed"
    );
    Ok(())
}

fn write_replay_summary(
    state_dir: &std::path::Path,
    days: Option<i64>,
    ticks: usize,
    frames: u64,
    closed_trades: usize,
    realized_pnl: f64,
    total_pnl: f64,
    max_open_seen: usize,
    open_count_end: usize,
    equity_start: f64,
    equity_end: f64,
    started_at: chrono::DateTime<chrono::Utc>,
    max_open_config: usize,
    max_per_symbol: usize,
) {
    use serde_json::json;
    
    let summary = json!({
        "days": days,
        "ticks": ticks,
        "frames": frames,
        "closed_trades": closed_trades,
        "realized_pnl": realized_pnl,
        "total_pnl": total_pnl,
        "max_open_seen": max_open_seen,
        "open_count_end": open_count_end,
        "equity_start": equity_start,
        "equity_end": equity_end,
        "started_at": started_at.to_rfc3339(),
        "finished_at": chrono::Utc::now().to_rfc3339(),
        "settings": {
            "max_open": max_open_config,
            "max_per_symbol": max_per_symbol,
            "equity": equity_start,
        }
    });
    
    let summary_path = state_dir.join("replay_summary.json");
    if let Err(e) = std::fs::write(&summary_path, serde_json::to_string_pretty(&summary).unwrap()) {
        tracing::warn!(error = %e, "failed to write replay_summary.json");
    } else {
        tracing::info!(
            path = %summary_path.display(),
            days = ?days,
            ticks,
            closed = closed_trades,
            pnl = total_pnl,
            "replay summary written"
        );
    }
}

fn session_bucket_utc(hour: u32) -> u8 {
    if (0..7).contains(&hour) {
        0 // asia
    } else if (7..12).contains(&hour) {
        1 // london_am
    } else if (12..17).contains(&hour) {
        2 // ny_overlap
    } else {
        3 // off_hours
    }
}

fn spread_percentile(hist: Option<&VecDeque<f64>>, value: f64) -> f64 {
    let Some(h) = hist else {
        return 0.5;
    };
    if h.len() < 8 {
        return 0.5;
    }
    let below = h.iter().filter(|&&v| v <= value).count();
    below as f64 / h.len() as f64
}

fn micro_range_pos(hist: Option<&VecDeque<f64>>, mid: f64) -> f64 {
    let Some(h) = hist else {
        return 0.5;
    };
    if h.len() < 4 {
        return 0.5;
    }
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &m in h {
        lo = lo.min(m);
        hi = hi.max(m);
    }
    let span = hi - lo;
    if span < 1e-12 {
        0.5
    } else {
        ((mid - lo) / span).clamp(0.0, 1.0)
    }
}

#[derive(Default)]
struct PersistErrors {
    count: u64,
    last: String,
}

impl PersistErrors {
    fn track<T, E: std::fmt::Display>(&mut self, where_: &str, r: Result<T, E>) {
        if let Err(e) = r {
            self.count = self.count.saturating_add(1);
            self.last = format!("{where_}: {e}");
            tracing::warn!(error = %e, where = where_, "persist failed");
        }
    }
}

fn desk_alert(log_path: &std::path::Path, webhook: &str, event: &str, detail: &str) {
    let line = format!(
        "{} event={event} detail={detail}\n",
        chrono::Utc::now().to_rfc3339()
    );
    tracing::warn!(%event, %detail, "desk alert");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
    if !webhook.is_empty() {
        let url = webhook.to_string();
        let body = format!(r#"{{"event":"{event}","detail":{}}}"#, serde_json::to_string(detail).unwrap_or_else(|_| "\"\"".into()));
        std::thread::spawn(move || {
            let _ = ureq::post(&url)
                .set("Content-Type", "application/json")
                .send_string(&body);
        });
    }
}

fn persist_desk_state(
    brain: &AdaptiveBrain,
    shadow: &ShadowExecution,
    ckpt_path: &std::path::Path,
    runtime_path: &std::path::Path,
) {
    if let Err(e) = brain.save_checkpoint(ckpt_path) {
        tracing::warn!(error = %e, "brain checkpoint save failed");
    }
    let book = shadow.book();
    let rt = DeskRuntimeState {
        version: 1,
        saved_at: chrono::Utc::now(),
        opens: book.opens.clone(),
        open: None, // Legacy field no longer used
        closed: book.closed.clone(),
        realized_pnl_usd: book.realized_pnl_usd,
        would_haves: shadow
            .would_haves()
            .iter()
            .map(|w| WouldHaveState {
                id: w.id,
                side: w.side,
                symbol: w.symbol.clone(),
                entry: w.entry,
                original_sl: w.original_sl,
                original_tp: w.original_tp,
                target_profit_usd: w.target_profit_usd,
                max_loss_usd: w.max_loss_usd,
                max_hold_seconds: w.max_hold_seconds,
                opened_at: w.opened_at,
                closed_pnl: w.closed_pnl,
                qty: w.qty,
            })
            .collect(),
    };
    if let Err(e) = rt.save(runtime_path) {
        tracing::warn!(error = %e, "runtime state save failed");
    }
}
