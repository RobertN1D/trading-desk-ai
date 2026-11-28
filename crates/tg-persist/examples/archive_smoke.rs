use tg_persist::CompactArchive;
use tg_core::{Side, Signal, StrategyId, Symbol};
use chrono::Utc;
use uuid::Uuid;

fn main() {
    let dir = std::env::args().nth(1).expect("archive dir");
    let mut arch = CompactArchive::open(&dir).unwrap();
    for i in 0..5000 {
        let sig = Signal {
            id: Uuid::now_v7(),
            strategy_id: StrategyId::from_name("mh-fade@30s"),
            strategy_name: if i % 3 == 0 { "mh-fade@30s".into() } else if i % 3 == 1 { "impulse-m1".into() } else { "mh-squeeze@15s".into() },
            symbol: Symbol::new(if i % 2 == 0 { "XAUUSD" } else { "EURUSD" }),
            side: if i % 2 == 0 { Side::Buy } else { Side::Sell },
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
    println!(
        "flushed_signals={} trades={} ticks={} parts={} pending={}",
        st.signals_flushed, st.trades_flushed, st.ticks_flushed, st.parts_written, st.pending
    );
}
