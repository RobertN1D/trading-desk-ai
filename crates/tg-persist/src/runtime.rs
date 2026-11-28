//! Durable desk runtime — open shadow + would-have tracks across restart.
//! Brain cells live in `brain_checkpoint.json` (tg-learn); this file is the
//! mid-flight book the engine re-arms on boot.

use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tg_core::{ClientOrderId, ShadowPosition, ShadowTrade, Side, Symbol, TgError, TgResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WouldHaveState {
    pub id: ClientOrderId,
    pub side: Side,
    pub symbol: Symbol,
    pub entry: f64,
    pub original_sl: f64,
    pub original_tp: f64,
    pub target_profit_usd: f64,
    pub max_loss_usd: f64,
    pub max_hold_seconds: u64,
    pub opened_at: DateTime<Utc>,
    pub closed_pnl: f64,
    #[serde(default = "default_wh_qty")]
    pub qty: f64,
}

fn default_wh_qty() -> f64 {
    0.01
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeskRuntimeState {
    pub version: u32,
    pub saved_at: DateTime<Utc>,
    #[serde(default)]
    pub opens: Vec<ShadowPosition>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub open: Option<ShadowPosition>, // Legacy field for backward compat
    pub closed: Vec<ShadowTrade>,
    pub realized_pnl_usd: f64,
    pub would_haves: Vec<WouldHaveState>,
}

impl DeskRuntimeState {
    /// Migrate old single-open state on load
    pub fn migrate_legacy(&mut self) {
        if let Some(legacy) = self.open.take() {
            if self.opens.is_empty() {
                self.opens.push(legacy);
            }
        }
    }

    pub fn save(&self, path: impl AsRef<Path>) -> TgResult<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| TgError::Persist(format!("mkdir runtime: {e}")))?;
            }
        }
        let raw = serde_json::to_vec_pretty(self)
            .map_err(|e| TgError::Persist(format!("serialize runtime: {e}")))?;
        std::fs::write(path, raw)
            .map_err(|e| TgError::Persist(format!("write runtime {}: {e}", path.display())))?;
        Ok(())
    }

    pub fn load(path: impl AsRef<Path>) -> TgResult<Self> {
        let path = path.as_ref();
        let raw = std::fs::read(path)
            .map_err(|e| TgError::Persist(format!("read runtime {}: {e}", path.display())))?;
        serde_json::from_slice(&raw)
            .map_err(|e| TgError::Persist(format!("parse runtime: {e}")))
    }
}

/// Paths beside lean sqlite / archive root.
pub fn runtime_paths(state_dir: impl AsRef<Path>) -> (std::path::PathBuf, std::path::PathBuf) {
    let root = state_dir.as_ref();
    (
        root.join("brain_checkpoint.json"),
        root.join("runtime_state.json"),
    )
}

pub fn state_dir_from_sqlite(sqlite_path: impl AsRef<Path>) -> std::path::PathBuf {
    sqlite_path
        .as_ref()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}
