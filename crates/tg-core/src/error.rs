use thiserror::Error;

#[derive(Debug, Error)]
pub enum TgError {
    #[error("config: {0}")]
    Config(String),
    #[error("feed: {0}")]
    Feed(String),
    #[error("risk rejected: {0}")]
    RiskRejected(String),
    #[error("execution: {0}")]
    Exec(String),
    #[error("persist: {0}")]
    Persist(String),
    #[error("kill switch active: {0}")]
    KillSwitch(String),
    #[error("live trading disabled (demo/paper only until explicit approval)")]
    LiveDisabled,
    #[error(transparent)]
    Other(#[from] Box<dyn std::error::Error + Send + Sync>),
}

pub type TgResult<T> = Result<T, TgError>;
