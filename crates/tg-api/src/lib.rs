//! HTTP API + shadow dashboard. **No order placement endpoints.**

mod live;

pub use live::*;

use axum::{
    response::{Html, IntoResponse},
    routing::get,
    Json, Router,
};
use serde::Serialize;
use tower_http::cors::CorsLayer;

#[derive(Serialize)]
struct Health {
    ok: bool,
    service: &'static str,
    live_orders: bool,
}

async fn health() -> Json<Health> {
    Json(Health {
        ok: true,
        service: "tg-engine",
        live_orders: false,
    })
}

async fn dashboard() -> impl IntoResponse {
    Html(include_str!("dashboard.html"))
}

async fn desk(axum::extract::State(state): axum::extract::State<SharedDesk>) -> Json<DeskSnapshot> {
    let snap = state.lock().map(|g| g.clone()).unwrap_or_default();
    Json(snap)
}

async fn status(axum::extract::State(state): axum::extract::State<SharedDesk>) -> Json<DeskSnapshot> {
    desk(axum::extract::State(state)).await
}

pub fn router(state: SharedDesk) -> Router {
    Router::new()
        .route("/", get(dashboard))
        .route("/dashboard", get(dashboard))
        .route("/health", get(health))
        .route("/status", get(status))
        .route("/api/desk", get(desk))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

/// Bind the API socket. Call this before spawning so a busy port (Windows 10048 /
/// `AddrInUse`) is a startup error instead of a silently dead dashboard.
pub async fn bind(bind: &str) -> Result<tokio::net::TcpListener, std::io::Error> {
    tokio::net::TcpListener::bind(bind).await
}

/// Serve on an already-bound listener.
pub async fn serve_listener(
    listener: tokio::net::TcpListener,
    state: SharedDesk,
) -> Result<(), std::io::Error> {
    let addr = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_default();
    tracing::info!(bind = %addr, "shadow dashboard http://{addr}/  (no order endpoints)");
    axum::serve(listener, router(state)).await
}

pub async fn serve(bind_addr: &str, state: SharedDesk) -> Result<(), std::io::Error> {
    let listener = bind(bind_addr).await?;
    serve_listener(listener, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn second_bind_on_same_port_fails() {
        let first = bind("127.0.0.1:0").await.expect("bind ephemeral");
        let addr = first.local_addr().unwrap().to_string();
        let second = bind(&addr).await;
        assert!(second.is_err(), "expected AddrInUse (10048 on Windows)");
    }

    #[test]
    fn snapshot_exposes_equity_and_persist_fields() {
        let d = DeskSnapshot::default();
        let v = serde_json::to_value(&d).unwrap();
        assert!(v.get("account_equity").is_some());
        assert_eq!(v["persist_errors"], 0);
        assert!(v.get("persist_last_error").is_some());
        assert_eq!(v["api_ok"], true);
        assert_eq!(v["defense_state"], "normal");
        assert_eq!(v["fill_rejects"], 0);
    }
}
