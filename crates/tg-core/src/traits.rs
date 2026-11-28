use crate::domain::*;
use crate::error::TgResult;

/// Market data ingest port (bridge / sidecar / replay).
pub trait MarketFeed: Send {
    fn subscribe(&mut self, symbols: &[Symbol]) -> TgResult<()>;
    fn poll_ticks(&mut self) -> TgResult<Vec<Tick>>;
    fn poll_bars(&mut self, tf: Timeframe) -> TgResult<Vec<Bar>>;
}

/// Cross-symbol opportunity scanner.
pub trait OpportunityScanner: Send {
    /// Rank short-lived, high-confidence candidates. Drop low-confidence setups.
    fn scan(&self, snapshot: &UniverseSnapshot) -> Vec<Opportunity>;
}

/// Strategy object — continuous scoring on opportunities / ticks / bars.
pub trait Strategy: Send {
    fn id(&self) -> StrategyId;
    fn name(&self) -> &str;
    fn symbols(&self) -> &[Symbol];
    fn on_opportunity(&mut self, opp: &Opportunity, ctx: &StratCtx) -> Option<Signal>;
    fn on_tick(&mut self, tick: &Tick, ctx: &StratCtx) -> Option<Signal>;
    fn on_bar(&mut self, bar: &Bar, ctx: &StratCtx) -> Option<Signal>;
}

/// Hard risk gates: R≥1, stop ≤ target, daily loss, kill switch, concurrency.
pub trait RiskManager: Send {
    fn approve(&self, intent: &OrderIntent, portfolio: &Portfolio) -> RiskVerdict;
    fn on_fill(&mut self, fill: &Fill);
    fn trip_kill_switch(&mut self, reason: KillReason);
    fn is_halted(&self) -> bool;
}

/// Score by win-rate + expectancy; allocate only above confidence gate.
pub trait Allocator: Send {
    fn score(&self, signals: &[Signal], perf: &StrategyLedger) -> Vec<ScoredSignal>;
    fn allocate(&self, scored: &[ScoredSignal], capital: CapitalState) -> Vec<OrderIntent>;
}

/// Order submission / cancel / reconcile (demo stub by default).
pub trait ExecutionPort: Send {
    fn submit(&mut self, intent: OrderIntent) -> TgResult<ClientOrderId>;
    fn cancel(&mut self, id: ClientOrderId) -> TgResult<()>;
    fn reconcile(&mut self) -> TgResult<Vec<OrderUpdate>>;
}
