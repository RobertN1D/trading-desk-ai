//! Market feed — stub for CI; HTTP sidecar client for Windows+MT5 ticks.

use chrono::{TimeZone, Utc};
use serde::Deserialize;
use tg_core::{AccountInfo, Bar, MarketFeed, Symbol, SymbolSpec, Tick, Timeframe, TgError, TgResult};

/// Rough demo mid / spread so stub mode looks like the real watchlist.
fn stub_quote(symbol: &str) -> (f64, f64) {
    match symbol {
        ".DXA-" => (105.40, 0.02),
        "XAUUSD" => (2_650.0, 0.30),
        "EURUSD" => (1.0850, 0.00012),
        "GBPUSD" => (1.2650, 0.00015),
        "XAGUSD" => (31.40, 0.025),
        "USDJPY" => (151.20, 0.012),
        "UKOIL.sp" => (72.50, 0.03),
        _ => (100.0, 0.02),
    }
}

/// In-memory stub feed. Emits synthetic ticks so the engine loop can run without MT5.
pub struct StubFeed {
    symbols: Vec<Symbol>,
    tick_n: u64,
}

impl StubFeed {
    pub fn new() -> Self {
        Self {
            symbols: Vec::new(),
            tick_n: 0,
        }
    }
}

impl Default for StubFeed {
    fn default() -> Self {
        Self::new()
    }
}

impl MarketFeed for StubFeed {
    fn subscribe(&mut self, symbols: &[Symbol]) -> TgResult<()> {
        self.symbols = symbols.to_vec();
        tracing::info!(count = self.symbols.len(), "stub feed subscribed");
        Ok(())
    }

    fn poll_ticks(&mut self) -> TgResult<Vec<Tick>> {
        self.tick_n += 1;
        let now = Utc::now();
        let n = self.tick_n as f64;
        let ticks = self
            .symbols
            .iter()
            .enumerate()
            .map(|(i, sym)| {
                let (base, spread) = stub_quote(sym.as_str());
                // Per-symbol phase so rankings rotate; amplitude ~ few relative bps.
                let phase = n * (0.21 + i as f64 * 0.07) + i as f64;
                let wobble = phase.sin() * base * 0.00025;
                // Slow drift so shadow TP/SL can fire within a short smoke run.
                let drift = (n * 0.015 + i as f64).sin() * base * 0.0004;
                let mid = (base + wobble + drift).max(spread * 2.0);
                Tick {
                    symbol: sym.clone(),
                    ts_exch: now,
                    ts_local: now,
                    bid: mid - spread * 0.5,
                    ask: mid + spread * 0.5,
                }
            })
            .collect();
        Ok(ticks)
    }

    fn poll_bars(&mut self, tf: Timeframe) -> TgResult<Vec<Bar>> {
        let _ = tf;
        Ok(Vec::new())
    }
}

#[derive(Debug, Deserialize)]
struct SidecarTickDto {
    symbol: String,
    bid: f64,
    ask: f64,
    #[serde(default)]
    time_msc: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct SidecarTicksResponse {
    #[serde(default)]
    ticks: Vec<SidecarTickDto>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    mt5_connected: Option<bool>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SidecarAccountResponse {
    #[serde(default)]
    mt5_connected: bool,
    #[serde(default)]
    balance: f64,
    #[serde(default)]
    equity: f64,
    #[serde(default)]
    margin_free: f64,
    #[serde(default)]
    currency: String,
}

#[derive(Debug, Deserialize)]
struct SidecarSpecsResponse {
    #[serde(default)]
    mt5_connected: bool,
    #[serde(default)]
    specs: Vec<SymbolSpec>,
}

/// HTTP client to the Python MetaTrader5 sidecar (`/subscribe`, `/ticks`, `/account`, `/specs`). No order calls.
pub struct SidecarFeed {
    pub url: String,
    symbols: Vec<Symbol>,
    agent: ureq::Agent,
    pub last_note: Option<String>,
    pub mt5_connected: bool,
}

impl SidecarFeed {
    pub fn new(url: impl Into<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(2))
            .timeout_read(std::time::Duration::from_secs(3))
            .build();
        Self {
            url: url.into().trim_end_matches('/').to_string(),
            symbols: Vec::new(),
            agent,
            last_note: None,
            mt5_connected: false,
        }
    }

    /// Read-only broker account info (equity, balance, free margin).
    pub fn poll_account(&self) -> Option<AccountInfo> {
        let url = format!("{}/account", self.url);
        let resp = self.agent.get(&url).call().ok()?;
        let parsed: SidecarAccountResponse = resp.into_json().ok()?;
        if !parsed.mt5_connected || parsed.equity <= 0.0 {
            return None;
        }
        Some(AccountInfo {
            balance: parsed.balance,
            equity: parsed.equity,
            margin_free: parsed.margin_free,
            currency: parsed.currency,
            mt5_connected: parsed.mt5_connected,
        })
    }

    /// Read-only MT5 symbol contract specs (tick_size, tick_value, contract_size, min_stop_distance).
    pub fn poll_specs(&self) -> Vec<SymbolSpec> {
        let url = format!("{}/specs", self.url);
        let Ok(resp) = self.agent.get(&url).call() else {
            return Vec::new();
        };
        let Ok(parsed) = resp.into_json::<SidecarSpecsResponse>() else {
            return Vec::new();
        };
        if !parsed.mt5_connected {
            return Vec::new();
        }
        parsed.specs
    }
}

impl MarketFeed for SidecarFeed {
    fn subscribe(&mut self, symbols: &[Symbol]) -> TgResult<()> {
        self.symbols = symbols.to_vec();
        let names: Vec<String> = symbols.iter().map(|s| s.as_str().to_string()).collect();
        let body = serde_json::json!({ "symbols": names });
        let url = format!("{}/subscribe", self.url);
        match self.agent.post(&url).send_json(body) {
            Ok(resp) => {
                tracing::info!(%url, status = resp.status(), "sidecar subscribe ok");
                Ok(())
            }
            Err(e) => Err(TgError::Feed(format!(
                "sidecar subscribe failed ({url}): {e} — is python sidecar.py running?"
            ))),
        }
    }

    fn poll_ticks(&mut self) -> TgResult<Vec<Tick>> {
        let url = format!("{}/ticks", self.url);
        let resp = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| TgError::Feed(format!("sidecar /ticks: {e}")))?;
        let parsed: SidecarTicksResponse = resp
            .into_json()
            .map_err(|e| TgError::Feed(format!("sidecar /ticks json: {e}")))?;
        self.last_note = parsed.note.clone().or(parsed.error.clone());
        self.mt5_connected = parsed.mt5_connected.unwrap_or(false);
        if let Some(err) = parsed.error.as_ref() {
            tracing::warn!(%err, "sidecar reported error (still no orders)");
        }
        let now = Utc::now();
        let ticks = parsed
            .ticks
            .into_iter()
            .map(|t| {
                let ts = t
                    .time_msc
                    .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
                    .unwrap_or(now);
                Tick {
                    symbol: Symbol::new(t.symbol),
                    ts_exch: ts,
                    ts_local: now,
                    bid: t.bid,
                    ask: t.ask,
                }
            })
            .collect();
        Ok(ticks)
    }

    fn poll_bars(&mut self, _tf: Timeframe) -> TgResult<Vec<Bar>> {
        Ok(Vec::new())
    }
}

/// Deterministic archive replay (H4) — engine loads ticks, groups by ts, plays frames.
pub struct ReplayFeed {
    symbols: Vec<Symbol>,
    frames: Vec<Vec<Tick>>,
    cursor: usize,
    loop_replay: bool,
}

impl ReplayFeed {
    pub fn from_ticks(ticks: Vec<Tick>, loop_replay: bool) -> Self {
        let mut by_ts: std::collections::BTreeMap<i64, Vec<Tick>> =
            std::collections::BTreeMap::new();
        for t in ticks {
            by_ts
                .entry(t.ts_exch.timestamp_millis())
                .or_default()
                .push(t);
        }
        let frames: Vec<Vec<Tick>> = by_ts.into_values().collect();
        Self {
            symbols: Vec::new(),
            frames,
            cursor: 0,
            loop_replay,
        }
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }
}

impl MarketFeed for ReplayFeed {
    fn subscribe(&mut self, symbols: &[Symbol]) -> TgResult<()> {
        self.symbols = symbols.to_vec();
        tracing::info!(
            frames = self.frames.len(),
            symbols = self.symbols.len(),
            "replay feed subscribed"
        );
        Ok(())
    }

    fn poll_ticks(&mut self) -> TgResult<Vec<Tick>> {
        if self.frames.is_empty() {
            return Ok(Vec::new());
        }
        if self.cursor >= self.frames.len() {
            if self.loop_replay {
                self.cursor = 0;
            } else {
                return Ok(Vec::new());
            }
        }
        let mut frame = self.frames[self.cursor].clone();
        self.cursor += 1;
        if !self.symbols.is_empty() {
            frame.retain(|t| self.symbols.iter().any(|s| s == &t.symbol));
        }
        // Stamp local now so latency gate sees replay as fresh unless intentionally stale.
        let now = Utc::now();
        for t in &mut frame {
            t.ts_local = now;
        }
        Ok(frame)
    }

    fn poll_bars(&mut self, _tf: Timeframe) -> TgResult<Vec<Bar>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_quotes_are_symbol_aware() {
        let mut feed = StubFeed::new();
        feed.subscribe(&[
            Symbol::new("XAUUSD"),
            Symbol::new("EURUSD"),
            Symbol::new("USDJPY"),
        ])
        .unwrap();
        let ticks = feed.poll_ticks().unwrap();
        assert_eq!(ticks.len(), 3);
        let xau = ticks.iter().find(|t| t.symbol.as_str() == "XAUUSD").unwrap();
        assert!(xau.mid() > 1_000.0, "XAU stub mid should be metal-scale, got {}", xau.mid());
        let eur = ticks.iter().find(|t| t.symbol.as_str() == "EURUSD").unwrap();
        assert!(eur.mid() > 0.5 && eur.mid() < 2.0);
    }
}
