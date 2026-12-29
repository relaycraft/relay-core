use crate::server::HttpApiContext;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get, post, put},
};
use relay_core_runtime::audit::AuditActor;
use relay_core_runtime::rule::MockResponseRuleConfig;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

pub fn router(ctx: Arc<HttpApiContext>) -> Router {
    Router::new()
        .route("/api/v1/rules", get(list_rules))
        .route("/api/v1/rules", put(set_rule))
        .route("/api/v1/rules/transactions", get(list_rule_transactions))
        .route("/api/v1/rules/transactions", post(begin_rule_transaction))
        .route(
            "/api/v1/rules/transactions/{id}/commit",
            post(commit_rule_transaction),
        )
        .route(
            "/api/v1/rules/transactions/{id}",
            delete(rollback_rule_transaction),
        )
        .route("/api/v1/rules/{id}", delete(delete_rule))
        .route("/api/v1/mock", post(mock_url))
        .with_state(ctx)
}

/// GET /api/v1/rules
async fn list_rules(State(ctx): State<Arc<HttpApiContext>>) -> Json<Value> {
    let rules = ctx.rules.get_rules().await;
    Json(serde_json::to_value(&rules).unwrap_or_default())
}

/// PUT /api/v1/rules  — body: full Rule JSON
async fn set_rule(
    State(ctx): State<Arc<HttpApiContext>>,
    Json(rule_val): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rule = relay_core_api::rule::parse_rule(&rule_val)
        .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    let rule_id = rule.id.clone();
    ctx.rules
        .upsert_rule_from(
            AuditActor::Http,
            "rule.upsert",
            rule_id.clone(),
            serde_json::json!({ "route": "/api/v1/rules" }),
            rule,
        )
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(serde_json::json!({ "id": rule_id, "status": "ok" })))
}

/// DELETE /api/v1/rules/{id}
async fn delete_rule(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let deleted = ctx
        .rules
        .delete_rule_from(
            AuditActor::Http,
            "rule.delete",
            id.clone(),
            serde_json::json!({ "route": "/api/v1/rules/{id}" }),
            &id,
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !deleted {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(serde_json::json!({ "id": id, "status": "deleted" })))
}

/// POST /api/v1/mock  — quickly create a MockResponse rule
#[derive(Debug, Deserialize)]
struct MockRequest {
    url_pattern: String,
    status: u16,
    #[serde(default)]
    body: String,
    #[serde(default = "default_content_type")]
    content_type: String,
}

fn default_content_type() -> String {
    "application/json".to_string()
}

async fn mock_url(
    State(ctx): State<Arc<HttpApiContext>>,
    Json(req): Json<MockRequest>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rule_id = format!("api-mock-{}", Uuid::new_v4());
    ctx.rules
        .create_mock_response_rule_from(
            AuditActor::Http,
            rule_id.clone(),
            serde_json::json!({
                "route": "/api/v1/mock",
                "url_pattern": req.url_pattern,
                "status": req.status
            }),
            MockResponseRuleConfig {
                rule_id: rule_id.clone(),
                url_pattern: req.url_pattern.clone(),
                name: format!("api-mock:{}", req.url_pattern),
                status: req.status,
                content_type: req.content_type,
                body: req.body,
            },
        )
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(serde_json::json!({
        "rule_id": rule_id,
        "url_pattern": req.url_pattern,
        "status": req.status
    })))
}

#[derive(Debug, Deserialize)]
struct BeginRuleTransactionRequest {
    rules: Vec<Value>,
    #[serde(default)]
    ttl_secs: Option<u64>,
    #[serde(default)]
    note: Option<String>,
}

/// GET /api/v1/rules/transactions — list active temporary rule transactions.
async fn list_rule_transactions(State(ctx): State<Arc<HttpApiContext>>) -> Json<Value> {
    let transactions = ctx.rules.list_rule_transactions();
    Json(serde_json::json!({
        "count": transactions.len(),
        "transactions": transactions,
    }))
}

/// POST /api/v1/rules/transactions — apply temporary rules atomically with optional TTL auto-rollback.
async fn begin_rule_transaction(
    State(ctx): State<Arc<HttpApiContext>>,
    Json(req): Json<BeginRuleTransactionRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let mut parsed = Vec::with_capacity(req.rules.len());
    for raw in &req.rules {
        let rule =
            relay_core_api::rule::parse_rule(raw).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        parsed.push(rule);
    }

    let info = ctx
        .rules
        .begin_rule_transaction_from(AuditActor::Http, parsed, req.ttl_secs, req.note)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::to_value(&info).unwrap_or_default()),
    ))
}

/// DELETE /api/v1/rules/transactions/{id} — roll back a temporary rule transaction immediately.
async fn rollback_rule_transaction(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let summary = ctx
        .rules
        .rollback_rule_transaction_from(AuditActor::Http, &id)
        .await
        .map_err(|e| {
            let status = if e.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (status, e)
        })?;
    Ok(Json(serde_json::to_value(&summary).unwrap_or_default()))
}

/// POST /api/v1/rules/transactions/{id}/commit — promote temporary rules to permanent.
async fn commit_rule_transaction(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let info = ctx
        .rules
        .commit_rule_transaction_from(AuditActor::Http, &id)
        .await
        .map_err(|e| {
            let status = if e.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (status, e)
        })?;
    Ok(Json(serde_json::to_value(&info).unwrap_or_default()))
}
