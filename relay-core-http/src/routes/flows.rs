use crate::server::HttpApiContext;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::sse::{Event, Sse},
    routing::{get, post},
};
use relay_core_api::flow::Layer;
use relay_core_api::har::{entries_to_har_log, flow_to_har_entry};
use relay_core_api::modification::FlowQuery;
use relay_core_api::modification::FlowSummary;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub fn router(ctx: Arc<HttpApiContext>) -> Router {
    Router::new()
        .route("/api/v1/flows/analyze", get(analyze_flows))
        .route("/api/v1/flows/export/har", get(export_har))
        .route("/api/v1/flows/import/har", post(import_har))
        .route("/api/v1/flows", get(search_flows))
        .route("/api/v1/flows/{id}/har", get(get_flow_har))
        .route("/api/v1/flows/{id}/inspect", get(inspect_flow))
        .route("/api/v1/flows/{id}/explain-rules", post(explain_flow_rules))
        .route("/api/v1/flows/{id}/trace", get(get_flow_trace))
        .route("/api/v1/flows/{id}/events", get(replay_flow_events))
        .route("/api/v1/flows/{id}", get(get_flow))
        .route("/api/v1/flows/{id}/replay", post(replay_flow))
        .route("/api/v1/flows/{id}/server-replay", post(server_replay_flow))
        .with_state(ctx)
}

/// Query parameters for GET /api/v1/flows
#[derive(Debug, Deserialize)]
pub struct FlowQueryParams {
    pub host: Option<String>,
    pub path: Option<String>,
    pub path_contains: Option<String>,
    pub method: Option<String>,
    pub status_min: Option<u16>,
    pub status_max: Option<u16>,
    pub has_error: Option<bool>,
    pub is_websocket: Option<bool>,
    /// Include the CONNECT instruction flows that opened tunnels. Off unless asked for.
    pub include_connect: Option<bool>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct AnalyzeQueryParams {
    pub host: Option<String>,
    pub path_contains: Option<String>,
    pub limit: Option<usize>,
    pub top_n: Option<usize>,
}

/// GET /api/v1/flows/analyze — cluster and diagnose captured traffic (error rates, status buckets,
/// top failing endpoints with path ID normalization, and p50/p95/max latencies).
async fn analyze_flows(
    State(ctx): State<Arc<HttpApiContext>>,
    Query(params): Query<AnalyzeQueryParams>,
) -> Json<relay_core_api::analysis::TrafficAnalysis> {
    let limit = params.limit.unwrap_or(500).clamp(1, 2000);
    let top_n = params.top_n.unwrap_or(10).clamp(1, 50);
    let query = FlowQuery {
        host: params.host,
        path_contains: params.path_contains,
        limit: Some(limit),
        offset: Some(0),
        ..Default::default()
    };
    let summaries = ctx.flows.search_flows(query).await;
    Json(relay_core_api::analysis::analyze_flow_summaries(
        &summaries, top_n,
    ))
}

#[derive(Debug, Serialize)]
struct FlowSearchResponse {
    items: Vec<FlowSummary>,
    returned: usize,
    limit: usize,
    offset: usize,
}

async fn search_flows(
    State(ctx): State<Arc<HttpApiContext>>,
    Query(params): Query<FlowQueryParams>,
) -> Json<FlowSearchResponse> {
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let offset = params.offset.unwrap_or(0);
    let query = FlowQuery {
        host: params.host,
        path_contains: params.path_contains.or(params.path),
        method: params.method,
        status_min: params.status_min,
        status_max: params.status_max,
        has_error: params.has_error,
        is_websocket: params.is_websocket,
        include_connect: params.include_connect.unwrap_or(false),
        limit: Some(limit),
        offset: Some(offset),
    };
    let items = ctx.flows.search_flows(query).await;
    Json(FlowSearchResponse {
        returned: items.len(),
        items,
        limit,
        offset,
    })
}

/// GET /api/v1/flows/{id}/trace — rule evaluations for one captured flow.
///
/// The trace is diagnostic state for the running process, not part of the stored flow: it answers
/// "why did this rule not fire" for a rule that was evaluated and declined. A missing flow is 404,
/// not an empty trace, so "the flow is gone" and "no rules were evaluated" stay distinguishable.
async fn get_flow_trace(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if ctx.flows.get_flow(&id).await.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    let snapshot = ctx.flows.rule_trace(&id);
    Ok(Json(serde_json::json!({
        "flow_id": id,
        "events": snapshot.events,
        "truncated": snapshot.truncated,
    })))
}

/// Query/header input for resuming a recorded event stream.
#[derive(Debug, Deserialize)]
pub struct EventReplayParams {
    /// Event id to resume **after**. The `Last-Event-ID` header wins over this when both are sent,
    /// because that is what a reconnecting `EventSource` sends automatically.
    pub last_event_id: Option<String>,
}

/// GET /api/v1/flows/{id}/events — replay a captured `text/event-stream` in order.
///
/// The events were recorded as they were parsed, so this is a replay of what the client actually
/// received, not a re-parse of the stored bytes. `Last-Event-ID` resumes after the matching event,
/// which is the same contract a live SSE client uses when it reconnects.
async fn replay_flow_events(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
    Query(params): Query<EventReplayParams>,
    headers: HeaderMap,
) -> Result<
    Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>>,
    StatusCode,
> {
    let flow = ctx.flows.get_flow(&id).await.ok_or(StatusCode::NOT_FOUND)?;
    let relay_core_api::flow::Layer::Http(http) = &flow.layer else {
        return Ok(Sse::new(tokio_stream::iter(Vec::new())));
    };
    let events = http
        .response
        .as_ref()
        .map(|response| response.sse_events.clone())
        .unwrap_or_default();

    let last_event_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .or(params.last_event_id);

    let start = last_event_id
        .as_deref()
        .and_then(|wanted| {
            events
                .iter()
                .position(|event| event.id.as_deref() == Some(wanted))
        })
        .map(|index| index + 1)
        .unwrap_or(0);
    let frames: Vec<Result<Event, std::convert::Infallible>> = events
        .into_iter()
        .skip(start)
        .map(|recorded| {
            let mut event = Event::default().event(recorded.kind()).data(recorded.data);
            if let Some(id) = recorded.id {
                event = event.id(id);
            }
            if let Some(retry) = recorded.retry {
                event = event.retry(std::time::Duration::from_millis(retry));
            }
            Ok(event)
        })
        .collect();

    Ok(Sse::new(tokio_stream::iter(frames)))
}

async fn get_flow(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    match ctx.flows.get_flow_detail(&id).await {
        Some(flow) => Ok(Json(serde_json::to_value(&flow).unwrap_or_default())),
        None => Err(StatusCode::NOT_FOUND),
    }
}

/// GET /api/v1/flows/{id}/inspect — read-time semantic body inspection (GraphQL/JSON/XML/form/multipart/gRPC/binary).
async fn inspect_flow(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
) -> Result<Json<relay_core_api::inspector::FlowInspection>, StatusCode> {
    let budget = relay_core_api::inspector::InspectBudget::default();
    ctx.flows
        .inspect_flow(&id, &budget)
        .await
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

#[derive(Debug, Deserialize, Default)]
struct ExplainRulesRequest {
    /// Optional candidate rules to simulate instead of the currently loaded rules.
    #[serde(default)]
    rules: Option<Vec<serde_json::Value>>,
}

/// POST /api/v1/flows/{id}/explain-rules — dry-run rule simulation with before/after mutation diff.
///
/// Never modifies the stored flow or active rules. When `rules` is omitted, evaluates the daemon's
/// currently loaded rule engine; when provided, parses and validates the candidate rules first.
async fn explain_flow_rules(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
    body: Option<Json<ExplainRulesRequest>>,
) -> Result<Json<relay_core_runtime::rule_engine::engine::FlowMutationDiff>, (StatusCode, String)> {
    let flow = ctx
        .flows
        .get_flow(&id)
        .await
        .ok_or((StatusCode::NOT_FOUND, format!("Flow {id} not found")))?;

    let diff = if let Some(candidate_values) = body.and_then(|Json(req)| req.rules) {
        let mut parsed = Vec::with_capacity(candidate_values.len());
        for raw in &candidate_values {
            let rule =
                relay_core_api::rule::parse_rule(raw).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
            parsed.push(rule);
        }
        let report = relay_core_runtime::rule_engine::engine::loader::validate_rules(parsed.iter());
        if !report.is_ok() {
            let summary = report
                .errors
                .iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("; ");
            return Err((
                StatusCode::BAD_REQUEST,
                format!("rule validation failed: {summary}"),
            ));
        }
        let policy = Some(Arc::new(ctx.policy.policy_snapshot()));
        let engine =
            relay_core_runtime::rule_engine::engine::RuleEngine::new(parsed, vec![], policy, None);
        relay_core_runtime::rule_engine::engine::simulate_rules_on_flow(&engine, &flow).await
    } else {
        let engine = ctx.rules.get_rule_engine().await;
        relay_core_runtime::rule_engine::engine::simulate_rules_on_flow(&engine, &flow).await
    };

    Ok(Json(diff))
}

#[derive(Debug, Deserialize)]
pub struct ReplayParams {
    #[serde(default)]
    pub accept_invalid_certs: bool,
}

/// POST /api/v1/flows/{id}/replay
///
/// Re-sends the captured HTTP request through the running proxy and returns the new response.
/// The replay is captured as a new flow. Only HTTP flows are accepted.
///
/// Query parameters:
/// - `accept_invalid_certs` (bool, default false): skip TLS verification on the replay client
async fn replay_flow(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
    Query(params): Query<ReplayParams>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let flow = ctx
        .flows
        .get_flow(&id)
        .await
        .ok_or((StatusCode::NOT_FOUND, format!("Flow {} not found", id)))?;

    let (method, url, headers, body) = match &flow.layer {
        Layer::Http(http) => (
            http.request.method.clone(),
            http.request.url.to_string(),
            http.request.headers.clone(),
            http.request.body.clone(),
        ),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "Replay only supports HTTP flows".to_string(),
            ));
        }
    };

    let port = crate::replay::require_running_proxy(&ctx.status.status_snapshot())
        .map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
    let ca_pem = ctx.status.ca_cert_pem();
    let response = crate::replay::send_captured_request(
        &method,
        &url,
        &headers,
        body.as_ref(),
        port,
        params.accept_invalid_certs,
        ca_pem.as_deref(),
    )
    .await
    .map_err(|error| {
        let status = if error.starts_with("Invalid method") || error.contains("not valid base64") {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::BAD_GATEWAY
        };
        (status, error)
    })?;

    Ok(Json(serde_json::json!({
        "status": response.status,
        "url": response.url,
        "headers": response.headers,
        "body": response.body,
    })))
}

#[derive(Debug, Deserialize)]
struct ServerReplayRequest {
    #[serde(default = "default_true")]
    match_method: bool,
    #[serde(default)]
    match_query: bool,
    #[serde(default)]
    temporary: bool,
    #[serde(default)]
    ttl_secs: Option<u64>,
    #[serde(default)]
    note: Option<String>,
}

impl Default for ServerReplayRequest {
    fn default() -> Self {
        Self {
            match_method: true,
            match_query: false,
            temporary: false,
            ttl_secs: None,
            note: None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// POST /api/v1/flows/{id}/server-replay — serve a captured HTTP flow's recorded response as a mock rule.
///
/// When `temporary: true` or `ttl_secs` is provided, the rule is installed inside a scoped temporary
/// rule transaction so it auto-cleans on expiry or explicit rollback.
async fn server_replay_flow(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
    body: Option<Json<ServerReplayRequest>>,
) -> Result<(StatusCode, Json<serde_json::Value>), (StatusCode, String)> {
    let req = body.map(|Json(r)| r).unwrap_or_default();
    let flow = ctx
        .flows
        .get_flow(&id)
        .await
        .ok_or((StatusCode::NOT_FOUND, format!("Flow {id} not found")))?;

    let (method, url, status) = match &flow.layer {
        Layer::Http(http) => (
            http.request.method.clone(),
            http.request.url.to_string(),
            http.response.as_ref().map(|r| r.status),
        ),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "Server replay only supports HTTP flows".to_string(),
            ));
        }
    };
    let status = status.ok_or((
        StatusCode::BAD_REQUEST,
        "Flow has no recorded HTTP response to replay".to_string(),
    ))?;

    let rule_id = format!("server-replay-{id}");
    let rule = relay_core_runtime::rule::build_server_replay_rule(
        &flow,
        relay_core_runtime::rule::ServerReplayRuleConfig {
            rule_id: rule_id.clone(),
            match_method: req.match_method,
            match_query: req.match_query,
        },
    )
    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    if req.temporary || req.ttl_secs.is_some() {
        let ttl = req
            .ttl_secs
            .or(Some(relay_core_runtime::services::DEFAULT_RULE_TX_TTL_SECS));
        let info = ctx
            .rules
            .begin_rule_transaction_from(
                relay_core_runtime::audit::AuditActor::Http,
                vec![rule],
                ttl,
                req.note.or_else(|| Some(format!("server-replay:{id}"))),
            )
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        Ok((
            StatusCode::CREATED,
            Json(serde_json::json!({
                "rule_id": rule_id,
                "transaction_id": info.transaction_id,
                "temporary": true,
                "ttl_secs": info.ttl_secs,
                "flow_id": id,
                "method": method,
                "url": url,
                "status": status,
            })),
        ))
    } else {
        ctx.rules
            .upsert_rule_from(
                relay_core_runtime::audit::AuditActor::Http,
                "rule.server_replay",
                rule_id.clone(),
                serde_json::json!({ "route": "/api/v1/flows/{id}/server-replay", "flow_id": id }),
                rule,
            )
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok((
            StatusCode::OK,
            Json(serde_json::json!({
                "rule_id": rule_id,
                "temporary": false,
                "flow_id": id,
                "method": method,
                "url": url,
                "status": status,
            })),
        ))
    }
}

/// GET /api/v1/flows/{id}/har — export a single flow as HAR entry
async fn get_flow_har(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let flow = ctx.flows.get_flow(&id).await.ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(entries_to_har_log(vec![flow_to_har_entry(&flow)])))
}

/// GET /api/v1/flows/export/har — batch export flows as HAR log
async fn export_har(
    State(ctx): State<Arc<HttpApiContext>>,
    Query(params): Query<FlowQueryParams>,
) -> Json<serde_json::Value> {
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let query = FlowQuery {
        host: params.host,
        path_contains: params.path_contains.or(params.path),
        method: params.method,
        status_min: params.status_min,
        status_max: params.status_max,
        has_error: params.has_error,
        is_websocket: params.is_websocket,
        include_connect: params.include_connect.unwrap_or(false),
        limit: Some(limit),
        offset: params.offset,
    };
    let summaries = ctx.flows.search_flows(query).await;
    let mut entries = Vec::with_capacity(summaries.len());
    for summary in &summaries {
        if let Some(flow) = ctx.flows.get_flow(&summary.id).await {
            entries.push(flow_to_har_entry(&flow));
        }
    }

    Json(entries_to_har_log(entries))
}

/// POST /api/v1/flows/import/har — import HTTP flows from a HAR 1.2 JSON document.
async fn import_har(
    State(ctx): State<Arc<HttpApiContext>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<
    (
        StatusCode,
        Json<relay_core_runtime::services::HarImportSummary>,
    ),
    (StatusCode, Json<serde_json::Value>),
> {
    match ctx.flows.import_har(&payload).await {
        Ok(summary) => Ok((StatusCode::CREATED, Json(summary))),
        Err(message) => Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "invalid_har",
                "message": message
            })),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::router;
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request, StatusCode},
    };
    use relay_core_api::event::FlowEvent;
    use relay_core_api::flow::{Direction, Flow};
    use relay_core_api::rule::{RuleOutcome, RuleStage};
    use relay_core_runtime::CoreState;
    use serde_json::Value;
    use std::sync::Arc;
    use tower::ServiceExt;

    fn flow(id: &str) -> Flow {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "start_time": "2026-05-20T10:00:00Z",
            "end_time": null,
            "network": {
                "client_ip": "127.0.0.1", "client_port": 1234,
                "server_ip": "0.0.0.0", "server_port": 0,
                "protocol": "TCP", "tls": false, "tls_version": null, "sni": null
            },
            "layer": { "type": "Http", "data": {
                "request": {
                    "method": "GET", "url": "https://example.com/",
                    "version": "HTTP/1.1", "headers": [], "cookies": [], "query": [], "body": null
                },
                "response": null, "error": null
            }},
            "tags": [], "meta": {}
        }))
        .expect("sample flow")
    }

    #[tokio::test]
    async fn a_captured_event_stream_replays_in_order_and_resumes_from_a_last_event_id() {
        let state = Arc::new(CoreState::new(None).await);
        let id = uuid::Uuid::new_v4().to_string();
        let flow: Flow = serde_json::from_value(serde_json::json!({
            "id": id,
            "start_time": "2026-05-20T10:00:00Z",
            "end_time": "2026-05-20T10:00:01Z",
            "network": {
                "client_ip": "127.0.0.1", "client_port": 1, "server_ip": "0.0.0.0",
                "server_port": 0, "protocol": "TCP", "tls": false,
                "tls_version": null, "sni": null
            },
            "layer": { "type": "Http", "data": {
                "request": { "method": "GET", "url": "https://example.com/events", "version": "HTTP/1.1",
                             "headers": [], "cookies": [], "query": [], "body": null },
                "response": {
                    "status": 200, "status_text": "OK", "version": "HTTP/1.1",
                    "headers": [["content-type", "text/event-stream"]], "cookies": [], "body": null,
                    "trailers": [],
                    "timing": { "time_to_first_byte": null, "time_to_last_byte": null,
                                "connect_time_ms": null, "ssl_time_ms": null },
                    "sse_events": [
                        { "event": "tick", "data": "one", "id": "1" },
                        { "event": "tick", "data": "two", "id": "2" },
                        { "event": "tick", "data": "three", "id": "3" }
                    ]
                },
                "error": null
            }},
            "tags": [], "meta": {}
        }))
        .expect("flow with recorded events");
        state.upsert_flow(Box::new(flow));
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        let app = router(Arc::new(crate::server::HttpApiContext::new(state)));

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/api/v1/flows/{id}/events"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("request");
        assert_eq!(response.status(), StatusCode::OK);
        let body = String::from_utf8(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body")
                .to_vec(),
        )
        .expect("utf-8");
        let one = body.find("data: one").expect("first event");
        let two = body.find("data: two").expect("second event");
        let three = body.find("data: three").expect("third event");
        assert!(
            one < two && two < three,
            "events must replay in order: {body}"
        );
        assert!(body.contains("id: 1"), "ids must be preserved: {body}");

        let resumed = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/api/v1/flows/{id}/events"))
                    .header("last-event-id", "2")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("request");
        let body = String::from_utf8(
            to_bytes(resumed.into_body(), usize::MAX)
                .await
                .expect("body")
                .to_vec(),
        )
        .expect("utf-8");
        assert!(
            !body.contains("data: one") && !body.contains("data: two"),
            "got {body}"
        );
        assert!(
            body.contains("data: three"),
            "resume must continue after the id: {body}"
        );
    }

    #[tokio::test]
    async fn a_flow_trace_reports_evaluations_and_404s_for_a_missing_flow() {
        let state = Arc::new(CoreState::new(None).await);
        let id = uuid::Uuid::new_v4().to_string();
        state.upsert_flow(Box::new(flow(&id)));
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        state.publish_flow_event(FlowEvent::RuleEvaluated {
            flow_id: id.parse().expect("uuid"),
            direction: Direction::ClientToServer,
            rule_id: "post-only".to_string(),
            stage: RuleStage::RequestHeaders,
            matched: false,
            duration_us: 4,
            outcome: RuleOutcome::NotMatched,
        });

        let ctx = Arc::new(crate::server::HttpApiContext::new(state));
        let app = router(ctx);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/api/v1/flows/{id}/trace"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("request");
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let json: Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["flow_id"], id);
        assert_eq!(json["events"][0]["rule_id"], "post-only");
        assert_eq!(json["events"][0]["matched"], false);
        assert_eq!(json["truncated"], false);

        let missing = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/api/v1/flows/{}/trace", uuid::Uuid::new_v4()))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("request");
        assert_eq!(
            missing.status(),
            StatusCode::NOT_FOUND,
            "a missing flow must not look like an empty trace"
        );
    }

    #[tokio::test]
    async fn analyze_flows_route_clusters_captured_endpoints() {
        let state = Arc::new(CoreState::new(None).await);
        let id = uuid::Uuid::new_v4().to_string();
        let mut f = flow(&id);
        if let relay_core_api::flow::Layer::Http(ref mut http) = f.layer {
            http.response = Some(relay_core_api::flow::HttpResponse {
                status: 200,
                status_text: "OK".to_string(),
                version: "HTTP/1.1".to_string(),
                headers: vec![],
                cookies: vec![],
                body: None,
                trailers: vec![],
                timing: relay_core_api::flow::ResponseTiming {
                    time_to_first_byte: Some(8),
                    time_to_last_byte: Some(10),
                    connect_time_ms: None,
                    ssl_time_ms: None,
                },
                sse_events: vec![],
                upstream_certificates: vec![],
            });
        }
        state.upsert_flow(Box::new(f));
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        let ctx = Arc::new(crate::server::HttpApiContext::new(state));
        let app = router(ctx);

        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/flows/analyze?limit=50&top_n=5")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("request");
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let json: Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["total_flows"], 1);
        assert_eq!(json["status_buckets"]["2xx"], 1);
        assert_eq!(json["hosts"][0]["host"], "example.com");
    }
}
