use axum::{Json, Router, routing::get};
use serde_json::{Value, json};

/// GET /api/v1/version
pub fn router() -> Router {
    Router::new().route("/api/v1/version", get(handler))
}

async fn handler() -> Json<Value> {
    #[allow(unused_mut)]
    let mut caps = vec![
        "flows",
        "har_import",
        "traffic_analysis",
        "inspect",
        "explain_rules",
        "server_replay",
        "rules",
        "rule_transactions",
        "intercepts",
        "mock",
        "listeners",
        "metrics",
        "status",
        "events",
        "openapi",
    ];
    #[cfg(feature = "script")]
    caps.push("scripts");

    Json(json!({
        "engine_version": env!("CARGO_PKG_VERSION"),
        "api_version": "1",
        "capabilities": caps
    }))
}
