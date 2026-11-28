//! Risk gates: R≥1, stop ≤ target $, lot ≤ 0.01, daily loss, kill switch,
//! exposure caps (D1), drawdown defense state (D3).

use tg_core::{
    DefenseConfig, DeskConfig, ExposureConfig, Fill, KillReason, OrderIntent, Portfolio,
    RiskDecision, RiskManager, RiskVerdict,
};

/// Book correlation bucket for exposure caps.
pub fn exposure_group(symbol: &str) -> &'static str {
    let s = symbol.to_ascii_uppercase();
    if s.contains("XAU") || s.contains("XAG") {
        "metals"
    } else if s.contains("EUR") || s.contains("GBP") {
        "fx_eu"
    } else if s.contains("JPY") {
        "fx_jp"
    } else if s.contains("OIL") || s.contains("UKOIL") {
        "oil"
    } else if s.contains("DXA") || s.contains("DXY") {
        "dxy"
    } else {
        "other"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefenseState {
    Normal,
    Defense,
    Halt,
}

impl DefenseState {
    pub fn as_str(self) -> &'static str {
        match self {
            DefenseState::Normal => "normal",
            DefenseState::Defense => "defense",
            DefenseState::Halt => "halt",
        }
    }
}

pub struct DeskRisk {
    min_reward_risk: f64,
    #[allow(dead_code)]
    target_profit_usd: f64,
    max_loss_usd: f64,
    max_lot_size: f64,
    min_confidence: f64,
    max_open_positions: usize,
    max_per_symbol: usize,
    max_daily_loss_pct: f64,
    /// Per-trade risk cap as % of portfolio equity.
    max_risk_per_trade_pct: f64,
    kill_switch_flatten: bool,
    exposure: ExposureConfig,
    defense_cfg: DefenseConfig,
    halted: bool,
    halt_reason: Option<String>,
    realized_pnl_today: f64,
    starting_equity: f64,
    peak_equity: f64,
    loss_streak: u32,
    defense_state: DefenseState,
}

impl DeskRisk {
    pub fn from_config(cfg: &DeskConfig, starting_equity: f64) -> Self {
        let eq = starting_equity.max(0.0);
        Self {
            min_reward_risk: cfg.scalp.min_reward_risk,
            target_profit_usd: if cfg.adaptive_edge.enabled {
                cfg.adaptive_edge.max_reward_usd
            } else {
                cfg.scalp.target_profit_usd
            },
            // Adaptive edge: L ceiling is max_risk_usd, not the legacy $2 scalp cap.
            max_loss_usd: if cfg.adaptive_edge.enabled {
                cfg.adaptive_edge.max_risk_usd
            } else {
                cfg.scalp.max_loss_usd.min(cfg.scalp.target_profit_usd)
            },
            max_lot_size: cfg.scalp.max_lot_size.min(0.01),
            min_confidence: cfg.scalp.min_confidence,
            max_open_positions: cfg.scalp.max_open_positions,
            max_per_symbol: cfg.scalp.max_per_symbol,
            max_daily_loss_pct: cfg.risk.max_daily_loss_pct,
            max_risk_per_trade_pct: cfg.risk.max_risk_per_trade_pct,
            kill_switch_flatten: cfg.risk.kill_switch_flatten,
            exposure: cfg.exposure.clone(),
            defense_cfg: cfg.defense.clone(),
            halted: false,
            halt_reason: None,
            realized_pnl_today: 0.0,
            starting_equity: eq,
            peak_equity: eq,
            loss_streak: 0,
            defense_state: DefenseState::Normal,
        }
    }

    fn daily_loss_tripped(&self, portfolio: &Portfolio) -> bool {
        if self.starting_equity <= 0.0 {
            return false;
        }
        let pnl = self.realized_pnl_today.min(portfolio.realized_pnl_today);
        if pnl >= 0.0 {
            return false;
        }
        let loss_pct = (-pnl) / self.starting_equity * 100.0;
        loss_pct >= self.max_daily_loss_pct
    }

    /// Book a closed shadow / demo P/L into the daily loss meter + defense machine.
    pub fn record_realized_pnl(&mut self, pnl: f64) {
        self.realized_pnl_today += pnl;
        if !self.defense_cfg.enabled {
            return;
        }
        if pnl < 0.0 {
            self.loss_streak = self.loss_streak.saturating_add(1);
        } else if pnl > 0.0 {
            self.loss_streak = 0;
            // Do NOT clear Defense on a single win — drawdown may still exceed the floor.
            // Clear only when streak resets AND equity recovery is confirmed in on_equity.
        }
        if self.loss_streak >= self.defense_cfg.loss_streak_defense
            && self.defense_state == DefenseState::Normal
        {
            self.defense_state = DefenseState::Defense;
            tracing::warn!(streak = self.loss_streak, "defense state — loss streak");
        }
    }

    pub fn on_equity(&mut self, equity: f64) {
        if !self.defense_cfg.enabled || equity <= 0.0 {
            return;
        }
        self.peak_equity = self.peak_equity.max(equity);
        let dd = if self.peak_equity > 0.0 {
            (self.peak_equity - equity) / self.peak_equity
        } else {
            0.0
        };
        if dd >= self.defense_cfg.dd_pct_halt {
            self.defense_state = DefenseState::Halt;
            self.halted = true;
            self.halt_reason = Some(format!("drawdown halt dd={dd:.3}"));
            tracing::error!(dd, "defense HALT — drawdown");
        } else if dd >= self.defense_cfg.dd_pct_defense {
            if self.defense_state == DefenseState::Normal {
                self.defense_state = DefenseState::Defense;
                tracing::warn!(dd, "defense state — drawdown");
            }
        } else if self.defense_state == DefenseState::Defense
            && self.loss_streak < self.defense_cfg.loss_streak_defense
        {
            // Recover only when BOTH drawdown and loss streak have cooled.
            self.defense_state = DefenseState::Normal;
            tracing::info!(dd, "defense cleared — dd + streak cooled");
        }
    }

    pub fn defense_state(&self) -> DefenseState {
        self.defense_state
    }

    pub fn defense_score_bump(&self) -> f64 {
        if self.defense_state == DefenseState::Defense {
            self.defense_cfg.defense_score_bump.max(0.0)
        } else {
            0.0
        }
    }

    fn exposure_ok(&self, intent: &OrderIntent, portfolio: &Portfolio) -> Option<String> {
        if !self.exposure.enabled {
            return None;
        }
        let want = exposure_group(intent.symbol.as_str());
        let mut metals = 0usize;
        let mut fx_eu = 0usize;
        let mut has_dxy = false;
        let mut has_fx = false;
        for p in &portfolio.open_positions {
            match exposure_group(p.symbol.as_str()) {
                "metals" => metals += 1,
                "fx_eu" => {
                    fx_eu += 1;
                    has_fx = true;
                }
                "fx_jp" => has_fx = true,
                "dxy" => has_dxy = true,
                _ => {}
            }
        }
        if want == "metals" && metals >= self.exposure.max_metals {
            return Some(format!(
                "exposure: metals already {metals} ≥ max {}",
                self.exposure.max_metals
            ));
        }
        if want == "fx_eu" && fx_eu >= self.exposure.max_fx_correlated {
            return Some(format!(
                "exposure: fx_eu already {fx_eu} ≥ max {}",
                self.exposure.max_fx_correlated
            ));
        }
        if self.exposure.block_dxy_vs_fx {
            if want == "dxy" && has_fx {
                return Some("exposure: DXY conflict with open FX".into());
            }
            if (want == "fx_eu" || want == "fx_jp") && has_dxy {
                return Some("exposure: FX conflict with open DXY".into());
            }
        }
        None
    }
}

impl RiskManager for DeskRisk {
    fn approve(&self, intent: &OrderIntent, portfolio: &Portfolio) -> RiskVerdict {
        if self.halted || self.defense_state == DefenseState::Halt {
            return RiskVerdict {
                decision: RiskDecision::Reject,
                reason: format!(
                    "kill switch: {}",
                    self.halt_reason.as_deref().unwrap_or("halted")
                ),
            };
        }
        if self.daily_loss_tripped(portfolio) {
            return RiskVerdict {
                decision: RiskDecision::Reject,
                reason: "daily loss limit".into(),
            };
        }
        if intent.confidence < self.min_confidence {
            return RiskVerdict {
                decision: RiskDecision::Reject,
                reason: "below confidence gate".into(),
            };
        }
        if intent.reward_risk < self.min_reward_risk {
            return RiskVerdict {
                decision: RiskDecision::Reject,
                reason: format!(
                    "R={:.2} < min_reward_risk={:.2} (never lose more than winning)",
                    intent.reward_risk, self.min_reward_risk
                ),
            };
        }
        if intent.max_loss_usd > self.max_loss_usd + f64::EPSILON {
            return RiskVerdict {
                decision: RiskDecision::Reject,
                reason: format!(
                    "max_loss_usd {:.2} > cap {:.2}",
                    intent.max_loss_usd, self.max_loss_usd
                ),
            };
        }
        if self.max_risk_per_trade_pct > 0.0 {
            let risk_cap_usd = portfolio.equity * self.max_risk_per_trade_pct / 100.0;
            if portfolio.equity <= 0.0 || intent.max_loss_usd > risk_cap_usd + f64::EPSILON {
                return RiskVerdict {
                    decision: RiskDecision::Reject,
                    reason: format!(
                        "max_loss_usd {:.2} > {:.2}% of equity {:.2} (cap {:.2})",
                        intent.max_loss_usd,
                        self.max_risk_per_trade_pct,
                        portfolio.equity,
                        risk_cap_usd.max(0.0)
                    ),
                };
            }
        }
        if intent.qty > self.max_lot_size + f64::EPSILON {
            return RiskVerdict {
                decision: RiskDecision::Reject,
                reason: format!(
                    "lot {:.4} > max_lot_size {:.4} hard cap",
                    intent.qty, self.max_lot_size
                ),
            };
        }
        if portfolio.open_positions.len() >= self.max_open_positions {
            return RiskVerdict {
                decision: RiskDecision::Reject,
                reason: "max_open_positions".into(),
            };
        }
        let per_sym = portfolio
            .open_positions
            .iter()
            .filter(|p| p.symbol == intent.symbol)
            .count();
        if per_sym >= self.max_per_symbol {
            return RiskVerdict {
                decision: RiskDecision::Reject,
                reason: "max_per_symbol".into(),
            };
        }
        if let Some(why) = self.exposure_ok(intent, portfolio) {
            return RiskVerdict {
                decision: RiskDecision::Reject,
                reason: why,
            };
        }
        RiskVerdict {
            decision: RiskDecision::Approve,
            reason: "ok".into(),
        }
    }

    fn on_fill(&mut self, fill: &Fill) {
        self.realized_pnl_today -= fill.commission;
        tracing::debug!(?fill.client_id, "risk on_fill");
    }

    fn trip_kill_switch(&mut self, reason: KillReason) {
        self.halted = true;
        self.defense_state = DefenseState::Halt;
        self.halt_reason = Some(format!("{reason:?}"));
        tracing::error!(?reason, flatten = self.kill_switch_flatten, "KILL SWITCH");
    }

    fn is_halted(&self) -> bool {
        self.halted || self.defense_state == DefenseState::Halt
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tg_core::{Position, Side, StrategyId, Symbol};
    use uuid::Uuid;

    fn intent_sym(sym: &str, qty: f64, conf: f64, rr: f64) -> OrderIntent {
        OrderIntent {
            signal_id: Uuid::now_v7(),
            strategy_id: StrategyId::from_name("t"),
            symbol: Symbol::new(sym),
            side: Side::Buy,
            qty,
            entry: 1.1,
            stop_loss: 1.099,
            take_profit: 1.101,
            min_hold_seconds: 60,
            max_hold_seconds: 300,
            confidence: conf,
            reward_risk: rr,
            target_profit_usd: 2.0,
            max_loss_usd: 2.0,
        }
    }

    fn intent(qty: f64, conf: f64, rr: f64) -> OrderIntent {
        intent_sym("EURUSD", qty, conf, rr)
    }

    fn portfolio_with_equity(equity: f64) -> Portfolio {
        Portfolio {
            equity,
            balance: equity,
            open_positions: Vec::new(),
            realized_pnl_today: 0.0,
        }
    }

    #[test]
    fn rejects_lot_above_hard_cap() {
        let cfg = DeskConfig::default();
        let risk = DeskRisk::from_config(&cfg, 10_000.0);
        let v = risk.approve(&intent(0.02, 0.9, 1.0), &portfolio_with_equity(10_000.0));
        assert_eq!(v.decision, RiskDecision::Reject);
    }

    #[test]
    fn approves_valid_scalp() {
        let cfg = DeskConfig::default();
        let risk = DeskRisk::from_config(&cfg, 10_000.0);
        let v = risk.approve(&intent(0.01, 0.9, 1.0), &portfolio_with_equity(10_000.0));
        assert_eq!(v.decision, RiskDecision::Approve);
    }

    #[test]
    fn rejects_when_max_loss_exceeds_equity_risk_pct() {
        let cfg = DeskConfig::default();
        let risk = DeskRisk::from_config(&cfg, 500.0);
        let v = risk.approve(&intent(0.01, 0.9, 1.0), &portfolio_with_equity(500.0));
        assert_eq!(v.decision, RiskDecision::Reject);
        assert!(v.reason.contains("of equity"), "{}", v.reason);
    }

    #[test]
    fn approves_when_equity_covers_risk_pct() {
        let cfg = DeskConfig::default();
        let risk = DeskRisk::from_config(&cfg, 1_000.0);
        let v = risk.approve(&intent(0.01, 0.9, 1.0), &portfolio_with_equity(1_000.0));
        assert_eq!(v.decision, RiskDecision::Approve);
    }

    #[test]
    fn rejects_on_non_positive_equity() {
        let cfg = DeskConfig::default();
        let risk = DeskRisk::from_config(&cfg, 10_000.0);
        let v = risk.approve(&intent(0.01, 0.9, 1.0), &portfolio_with_equity(0.0));
        assert_eq!(v.decision, RiskDecision::Reject);
    }

    #[test]
    fn exposure_rejects_second_metal() {
        let cfg = DeskConfig::default();
        let risk = DeskRisk::from_config(&cfg, 10_000.0);
        let mut portfolio = portfolio_with_equity(10_000.0);
        portfolio.open_positions.push(Position {
            symbol: Symbol::new("XAUUSD"),
            qty: 0.01,
            avg_px: 2600.0,
            side: Side::Buy,
            strategy_id: StrategyId::from_name("t"),
            opened_at: chrono::Utc::now(),
        });
        // Temporarily raise concurrency so exposure (not slot count) is the reject reason.
        let mut risk = risk;
        risk.max_open_positions = 3;
        let v = risk.approve(
            &intent_sym("XAGUSD", 0.01, 0.9, 1.0),
            &portfolio,
        );
        assert_eq!(v.decision, RiskDecision::Reject);
        assert!(v.reason.contains("exposure"), "{}", v.reason);
    }

    #[test]
    fn defense_trips_on_loss_streak() {
        let cfg = DeskConfig::default();
        let mut risk = DeskRisk::from_config(&cfg, 10_000.0);
        for _ in 0..3 {
            risk.record_realized_pnl(-1.0);
        }
        assert_eq!(risk.defense_state(), DefenseState::Defense);
        assert!(risk.defense_score_bump() > 0.0);
    }
}
