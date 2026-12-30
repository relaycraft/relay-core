use super::ToolError;
use super::{ToolOutcome, ToolSpec, ack_output_schema, ok_ack, ok_json, require_str, tool};
use crate::server::ProbeContext;
use relay_core_api::flow::Layer;
use relay_core_api::har::{entries_to_har_log, flow_to_har_entry};
use relay_core_api::modification::FlowQuery;
use rmcp::model::Tool;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn search_flows_schema() -> Tool {
    tool(
        ToolSpec::read_only(
        "search_flows",
        "Search captured HTTP/WebSocket flows with optional filters. \
         Returns flow summaries sorted by most recent first.",
        json!({
            "type": "object",
            "properties": {
                "host":          { "type": "string", "description": "Filter by hostname (substring match)" },
                "path_contains": { "type": "string", "description": "Filter by URL path (substring match)" },
                "method":        { "type": "string", "description": "HTTP method filter (e.g. GET, POST)" },
                "status_min":    { "type": "integer", "description": "Minimum HTTP status code (inclusive)" },
                "status_max":    { "type": "integer", "description": "Maximum HTTP status code (inclusive)" },
                "has_error":     { "type": "boolean", "description": "If true, only return flows with 5xx or error tags" },
                "is_websocket":  { "type": "boolean", "description": "If true, only return WebSocket flows" },
                "include_connect": { "type": "boolean", "description": "Include the CONNECT flows that opened tunnels. Tunnels are recorded but left out of a request list unless asked for; naming method CONNECT also includes them." },
                "limit":         { "type": "integer", "description": "Max results to return (default 50, max 200)" },
                "offset":        { "type": "integer", "description": "Result offset for pagination (default 0)" }
            }
        }),
    )
        .with_output(json!({
            "type": "object",
            "properties": {
                "count": { "type": "integer", "description": "Number of summaries returned" },
                "flows": { "type": "array", "items": { "type": "object" }, "description": "Flow summaries, most recent first" }
            },
            "required": ["count", "flows"],
        })),
    )
}

pub fn get_flow_schema() -> Tool {
    tool(ToolSpec::read_only(
        "get_flow",
        "Get full details of a specific flow by ID, including headers, body, timing, and tags. \
         A gRPC body also carries per-message `decoded` protobuf when `$RELAY_DATA_DIR/protos` \
         (or `RELAY_PROTO_DIR`) contains the service's `.proto` files. That view is computed \
         for this read and is not stored.",
        json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": { "type": "string", "description": "Flow UUID" }
            }
        }),
    ))
}

pub fn inspect_flow_body_schema() -> Tool {
    tool(
        ToolSpec::read_only(
            "inspect_flow_body",
            "Inspect a captured HTTP flow's bodies or WebSocket frames semantically at read time. \
             Decodes GraphQL (query/mutation/subscription, operationName, variables, data/errors), \
             JSON, MessagePack, CBOR, XML, application/x-www-form-urlencoded, multipart/form-data \
             (parts with name, filename, content_type, preview), gRPC framing/protobuf, Socket.IO \
             WebSocket frames, text, or bounded hex/base64 binary. Never modifies the stored \
             capture and enforces size/part budgets.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string", "description": "Flow UUID" },
                    "side": {
                        "type": "string",
                        "enum": ["both", "request", "response"],
                        "description": "Which body direction to include (default: both)"
                    },
                    "max_bytes": {
                        "type": "integer",
                        "description": "Optional max raw bytes to parse structurally before falling back to a bounded preview (1..=4194304, default 1048576)"
                    }
                }
            }),
        )
        .with_output(json!({
            "type": "object",
            "properties": {
                "flow_id": { "type": "string" },
                "request": { "type": ["object", "null"] },
                "response": { "type": ["object", "null"] }
            },
            "required": ["flow_id"]
        })),
    )
}

pub fn diff_flow_rules_schema() -> Tool {
    tool(
        ToolSpec::read_only(
            "diff_flow_rules",
            "Dry-run rules against a captured flow and return a structured before/after mutation \
             diff (method/URL/status/headers/body/tags, matched rules, per-stage evaluations, and \
             termination reason). Never modifies the stored flow or active rules. Omit `rules` to \
             simulate the currently active daemon rules, or pass candidate `rules` to preview an \
             edit before applying it.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string", "description": "Flow UUID to simulate against" },
                    "rules": {
                        "type": "array",
                        "description": "Optional candidate Rule objects to simulate instead of currently active rules.",
                        "items": { "type": "object" }
                    }
                }
            }),
        )
        .with_output(json!({
            "type": "object",
            "properties": {
                "flow_id": { "type": "string" },
                "dry_run": { "type": "boolean" },
                "has_changes": { "type": "boolean" },
                "matched_rules": { "type": "array", "items": { "type": "string" } },
                "terminated": { "type": "boolean" }
            },
            "required": ["flow_id", "dry_run", "has_changes", "terminated"]
        })),
    )
}

pub fn get_flow_rule_trace_schema() -> Tool {
    tool(ToolSpec::read_only(
        "get_flow_rule_trace",
        "Rule evaluations recorded for one flow, oldest first. Includes rules that were evaluated \
         and did NOT match, rules skipped for a body budget, and failures with their reason—which \
         is what answers \"why did my rule not fire\". The trace is in-memory and bounded: it exists \
         only for the running process, keeps the most recent 100 evaluations per flow and the most \
         recent 256 flows, and `truncated` says whether older events were dropped.",
        json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": { "type": "string", "description": "Flow UUID" }
            }
        }),
    ))
}

pub async fn get_flow_rule_trace(
    ctx: &Arc<ProbeContext>,
    args: Value,
) -> Result<ToolOutcome, ToolError> {
    let id = require_str(&args, "id")?;
    let snapshot = ctx.flows.rule_trace(&id);
    ok_json(&json!({
        "flow_id": id,
        "events": snapshot.events,
        "truncated": snapshot.truncated,
        "note": "In-memory trace for the running process only; not persisted with the flow."
    }))
}

pub fn get_metrics_schema() -> Tool {
    tool(ToolSpec::read_only(
        "get_metrics",
        "Get proxy runtime metrics: total flows, memory usage, intercepts pending, rule errors.",
        json!({ "type": "object", "properties": {} }),
    ))
}

pub async fn search_flows(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let query = FlowQuery {
        host: args.get("host").and_then(Value::as_str).map(str::to_string),
        path_contains: args
            .get("path_contains")
            .and_then(Value::as_str)
            .map(str::to_string),
        method: args
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_string),
        status_min: args
            .get("status_min")
            .and_then(Value::as_u64)
            .map(|v| v as u16),
        status_max: args
            .get("status_max")
            .and_then(Value::as_u64)
            .map(|v| v as u16),
        has_error: args.get("has_error").and_then(Value::as_bool),
        is_websocket: args.get("is_websocket").and_then(Value::as_bool),
        include_connect: args
            .get("include_connect")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        limit: args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|v| v as usize),
        offset: args
            .get("offset")
            .and_then(Value::as_u64)
            .map(|v| v as usize),
    };
    let summaries = ctx.flows.search_flows(query).await;

    // An empty list has two very different meanings, and returning it for both is how an agent
    // concludes "the app sent no requests" when in fact nothing was being captured at all. With no
    // proxy running and no history to show, say so instead.
    if summaries.is_empty() && !proxy_is_running(ctx) {
        return Err(ToolError::proxy_not_running(
            "No flows matched, and none have ever been captured.",
        ));
    }

    ok_json(&json!({ "count": summaries.len(), "flows": summaries }))
}

/// Whether the host this probe runs in reports an active proxy.
///
/// Absent proxy control (a host that embedded the probe without passing a controller) is not
/// treated as "not running": such a host may well be capturing traffic, and a false error would be
/// worse than an empty list.
fn proxy_is_running(ctx: &Arc<ProbeContext>) -> bool {
    match &ctx.proxy {
        Some(proxy) => proxy.proxy_lifecycle().is_active(),
        None => true,
    }
}

pub async fn get_flow(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let id = require_str(&args, "id")?;
    match ctx.flows.get_flow_detail(&id).await {
        Some(flow) => ok_json(&flow),
        None => Err(format!("Flow not found: {id}").into()),
    }
}

pub async fn inspect_flow_body(
    ctx: &Arc<ProbeContext>,
    args: Value,
) -> Result<ToolOutcome, ToolError> {
    let id = require_str(&args, "id")?;
    let side = args.get("side").and_then(Value::as_str).unwrap_or("both");
    if !matches!(side, "both" | "request" | "response") {
        return Err(ToolError::invalid_arg(format!(
            "side must be 'both', 'request', or 'response', got '{side}'"
        )));
    }
    let mut budget = relay_core_api::inspector::InspectBudget::default();
    if let Some(max_bytes) = args.get("max_bytes").and_then(Value::as_u64) {
        if !(1..=4_194_304).contains(&max_bytes) {
            return Err(ToolError::invalid_arg(
                "max_bytes must be between 1 and 4194304",
            ));
        }
        budget.max_bytes = max_bytes as usize;
    }

    let mut inspected = ctx
        .flows
        .inspect_flow(&id, &budget)
        .await
        .ok_or_else(|| ToolError::not_found(format!("Flow not found: {id}")))?;

    match side {
        "request" => inspected.response = None,
        "response" => inspected.request = None,
        _ => {}
    }

    ok_json(&inspected)
}

pub async fn diff_flow_rules(
    ctx: &Arc<ProbeContext>,
    args: Value,
) -> Result<ToolOutcome, ToolError> {
    let id = require_str(&args, "id")?;
    let flow = ctx
        .flows
        .get_flow(&id)
        .await
        .ok_or_else(|| ToolError::not_found(format!("Flow not found: {id}")))?;

    let diff = if let Some(rules_val) = args.get("rules") {
        let items = rules_val
            .as_array()
            .ok_or_else(|| ToolError::invalid_arg("'rules' must be an array of Rule objects"))?;
        let mut parsed = Vec::with_capacity(items.len());
        for raw in items {
            let rule = relay_core_api::rule::parse_rule(raw).map_err(ToolError::invalid_arg)?;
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
            return Err(ToolError::invalid_arg(format!(
                "rule validation failed: {summary}"
            )));
        }
        let policy = Some(Arc::new(ctx.policy.policy_snapshot()));
        let engine =
            relay_core_runtime::rule_engine::engine::RuleEngine::new(parsed, vec![], policy, None);
        relay_core_runtime::rule_engine::engine::simulate_rules_on_flow(&engine, &flow).await
    } else {
        let engine = ctx.rules.get_rule_engine().await;
        relay_core_runtime::rule_engine::engine::simulate_rules_on_flow(&engine, &flow).await
    };

    ok_json(&diff)
}

pub async fn get_metrics(ctx: &Arc<ProbeContext>) -> Result<ToolOutcome, ToolError> {
    let m = ctx.status.get_metrics().await;
    ok_json(&m)
}

pub fn replay_flow_schema() -> Tool {
    tool(
        ToolSpec::write(
        "replay_flow",
        "Re-send a captured HTTP request through the running proxy and return the new response. \
         The replay is captured as a new flow, and the current rules and scripts apply. \
         Fails when the proxy is not running. Only works for HTTP flows.",
        json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": { "type": "string", "description": "Flow UUID to replay" },
                "accept_invalid_certs": {
                    "type": "boolean",
                    "description": "Skip TLS certificate verification (insecure, dev only). Default: false."
                }
            }
        }),
        false,
        false,
    )
        .open_world(),
    )
}

pub fn server_replay_flow_schema() -> Tool {
    tool(
        ToolSpec::write(
            "server_replay_flow",
            "Turn a captured HTTP flow's recorded response into a live server-side replay mock rule \
             so matching requests receive the recorded status, headers, and body without contacting \
             upstream. Defaults to a temporary rule transaction (`temporary: true`, `ttl_secs: 300`) \
             so test mocks auto-clean; set `temporary: false` to make it permanent.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string", "description": "Flow UUID whose recorded response will be replayed" },
                    "match_method": { "type": "boolean", "description": "Also require matching HTTP method (default: true)" },
                    "match_query": { "type": "boolean", "description": "Require exact query-string match instead of path-only match (default: false)" },
                    "temporary": { "type": "boolean", "description": "Install inside a temporary TTL rule transaction (default: true)" },
                    "ttl_secs": { "type": "integer", "description": "Auto-rollback TTL in seconds when temporary is true (default: 300; 0 disables auto-expiry)" }
                }
            }),
            false,
            false,
        )
        .with_output(ack_output_schema(json!({
            "rule_id": { "type": "string" },
            "flow_id": { "type": "string" },
            "temporary": { "type": "boolean" },
            "status": { "type": "integer" }
        }))),
    )
}

pub async fn replay_flow(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let id = require_str(&args, "id")?.to_string();
    let accept_invalid_certs = args
        .get("accept_invalid_certs")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let flow = ctx
        .flows
        .get_flow(&id)
        .await
        .ok_or(format!("Flow not found: {}", id))?;

    let (method, url, headers, body) = match &flow.layer {
        Layer::Http(http) => (
            http.request.method.clone(),
            http.request.url.to_string(),
            http.request.headers.clone(),
            http.request.body.clone(),
        ),
        _ => return Err("Replay only supports HTTP flows".to_string().into()),
    };

    let port = relay_core_http::replay::require_running_proxy(&ctx.status.status_snapshot())
        .map_err(|error| ToolError::unavailable("proxy_not_running", error))?;
    let ca_pem = ctx.status.ca_cert_pem();
    let response = relay_core_http::replay::send_captured_request(
        &method,
        &url,
        &headers,
        body.as_ref(),
        port,
        accept_invalid_certs,
        ca_pem.as_deref(),
    )
    .await?;

    ok_json(&json!({
        "status": response.status,
        "url": response.url,
        "headers": response.headers,
        "body": response.body,
    }))
}

pub async fn server_replay_flow(
    ctx: &Arc<ProbeContext>,
    args: Value,
) -> Result<ToolOutcome, ToolError> {
    let id = require_str(&args, "id")?.to_string();
    let match_method = args
        .get("match_method")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let match_query = args
        .get("match_query")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let temporary = args
        .get("temporary")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let ttl_secs = match args.get("ttl_secs") {
        None | Some(Value::Null) => Some(relay_core_runtime::services::DEFAULT_RULE_TX_TTL_SECS),
        Some(v) => {
            Some(v.as_u64().ok_or_else(|| {
                ToolError::invalid_arg("'ttl_secs' must be a non-negative integer")
            })?)
        }
    };

    let flow = ctx
        .flows
        .get_flow(&id)
        .await
        .ok_or_else(|| ToolError::not_found(format!("Flow not found: {id}")))?;

    let (method, url, status) = match &flow.layer {
        Layer::Http(http) => (
            http.request.method.clone(),
            http.request.url.to_string(),
            http.response.as_ref().map(|r| r.status),
        ),
        _ => {
            return Err(ToolError::invalid_arg(
                "server_replay_flow only supports HTTP flows",
            ));
        }
    };
    let status = status
        .ok_or_else(|| ToolError::invalid_arg("Flow has no recorded HTTP response to replay"))?;

    let rule_id = format!("probe-server-replay-{id}");
    let rule = relay_core_runtime::rule::build_server_replay_rule(
        &flow,
        relay_core_runtime::rule::ServerReplayRuleConfig {
            rule_id: rule_id.clone(),
            match_method,
            match_query,
        },
    )
    .map_err(ToolError::invalid_arg)?;

    if temporary {
        let info = ctx
            .rules
            .begin_rule_transaction_from(
                relay_core_runtime::audit::AuditActor::Probe,
                vec![rule],
                ttl_secs,
                Some(format!("server-replay:{id}")),
            )
            .await
            .map_err(ToolError::invalid_arg)?;
        ok_ack(
            format!(
                "Activated temporary server replay for {method} {url} (status {status}, tx: {}).",
                info.transaction_id
            ),
            json!({
                "rule_id": rule_id,
                "transaction_id": info.transaction_id,
                "flow_id": id,
                "temporary": true,
                "ttl_secs": info.ttl_secs,
                "method": method,
                "url": url,
                "status": status,
            }),
        )
    } else {
        ctx.rules
            .upsert_rule_from(
                relay_core_runtime::audit::AuditActor::Probe,
                "rule.server_replay",
                rule_id.clone(),
                json!({ "tool": "server_replay_flow", "flow_id": id }),
                rule,
            )
            .await?;
        ok_ack(
            format!("Activated permanent server replay for {method} {url} (status {status})."),
            json!({
                "rule_id": rule_id,
                "flow_id": id,
                "temporary": false,
                "method": method,
                "url": url,
                "status": status,
            }),
        )
    }
}

pub fn analyze_traffic_schema() -> Tool {
    tool(
        ToolSpec::read_only(
            "analyze_traffic",
            "Cluster and diagnose captured traffic in one call: summarizes error rates, status \
             code buckets, top failing endpoints (with path ID normalization), and slowest \
             endpoints with p50/p95/max latency plus sample flow IDs for drill-down.",
            json!({
                "type": "object",
                "properties": {
                    "host":          { "type": "string", "description": "Optional hostname substring filter" },
                    "path_contains": { "type": "string", "description": "Optional URL path substring filter" },
                    "limit":         { "type": "integer", "description": "Max recent flows to analyze (default 500, max 2000)" },
                    "top_n":         { "type": "integer", "description": "Max failing/slow endpoints to return (default 10, max 50)" }
                }
            }),
        )
        .with_output(json!({
            "type": "object",
            "properties": {
                "total_flows": { "type": "integer" },
                "error_flows": { "type": "integer" },
                "error_rate":  { "type": "number" },
                "status_buckets": { "type": "object" },
                "hosts": { "type": "array", "items": { "type": "object" } },
                "top_failing_endpoints": { "type": "array", "items": { "type": "object" } },
                "slowest_endpoints": { "type": "array", "items": { "type": "object" } }
            },
            "required": [
                "total_flows",
                "error_flows",
                "error_rate",
                "status_buckets",
                "hosts",
                "top_failing_endpoints",
                "slowest_endpoints"
            ]
        })),
    )
}

pub async fn analyze_traffic(
    ctx: &Arc<ProbeContext>,
    args: Value,
) -> Result<ToolOutcome, ToolError> {
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, 2000))
        .unwrap_or(500);
    let top_n = args
        .get("top_n")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, 50))
        .unwrap_or(10);

    let query = FlowQuery {
        host: args.get("host").and_then(Value::as_str).map(str::to_string),
        path_contains: args
            .get("path_contains")
            .and_then(Value::as_str)
            .map(str::to_string),
        limit: Some(limit),
        offset: Some(0),
        ..Default::default()
    };

    let summaries = ctx.flows.search_flows(query).await;
    let total_flows = summaries.len();
    let mut error_flows = 0usize;
    let mut b2xx = 0usize;
    let mut b3xx = 0usize;
    let mut b4xx = 0usize;
    let mut b5xx = 0usize;
    let mut b_none = 0usize;

    struct EndpointAgg {
        method: String,
        host: String,
        path_template: String,
        count: usize,
        errors: usize,
        durations: Vec<u64>,
        status_counts: std::collections::BTreeMap<String, usize>,
        sample_flow_id: String,
        sample_error_flow_id: Option<String>,
    }

    let mut endpoints: std::collections::HashMap<(String, String, String), EndpointAgg> =
        std::collections::HashMap::new();
    let mut hosts: std::collections::BTreeMap<String, (usize, usize)> =
        std::collections::BTreeMap::new();

    for flow in &summaries {
        let is_err = flow.has_error || flow.status.is_some_and(|s| s >= 500);
        if is_err {
            error_flows += 1;
        }
        match flow.status {
            Some(200..=299) => b2xx += 1,
            Some(300..=399) => b3xx += 1,
            Some(400..=499) => b4xx += 1,
            Some(500..=599) => b5xx += 1,
            _ => b_none += 1,
        }

        let host_entry = hosts.entry(flow.host.clone()).or_insert((0, 0));
        host_entry.0 += 1;
        if is_err {
            host_entry.1 += 1;
        }

        let norm_path = normalize_endpoint_path(&flow.path);
        let key = (flow.method.clone(), flow.host.clone(), norm_path.clone());
        let agg = endpoints.entry(key).or_insert_with(|| EndpointAgg {
            method: flow.method.clone(),
            host: flow.host.clone(),
            path_template: norm_path,
            count: 0,
            errors: 0,
            durations: Vec::new(),
            status_counts: std::collections::BTreeMap::new(),
            sample_flow_id: flow.id.clone(),
            sample_error_flow_id: None,
        });
        agg.count += 1;
        if is_err {
            agg.errors += 1;
            if agg.sample_error_flow_id.is_none() {
                agg.sample_error_flow_id = Some(flow.id.clone());
            }
        }
        if let Some(ms) = flow.duration_ms {
            agg.durations.push(ms);
        }
        let status_key = flow
            .status
            .map(|s| s.to_string())
            .unwrap_or_else(|| "none".to_string());
        *agg.status_counts.entry(status_key).or_insert(0) += 1;
    }

    let to_endpoint_json = |agg: &EndpointAgg| -> Value {
        let mut sorted = agg.durations.clone();
        sorted.sort_unstable();
        let p50 = percentile_ms(&sorted, 50);
        let p95 = percentile_ms(&sorted, 95);
        let max_ms = sorted.last().copied();
        let rate = if agg.count == 0 {
            0.0
        } else {
            (agg.errors as f64 / agg.count as f64 * 10000.0).round() / 10000.0
        };
        json!({
            "method": agg.method,
            "host": agg.host,
            "path_template": agg.path_template,
            "count": agg.count,
            "error_count": agg.errors,
            "error_rate": rate,
            "p50_ms": p50,
            "p95_ms": p95,
            "max_ms": max_ms,
            "status_counts": agg.status_counts,
            "sample_flow_id": agg.sample_flow_id,
            "sample_error_flow_id": agg.sample_error_flow_id,
        })
    };

    let mut failing: Vec<&EndpointAgg> = endpoints.values().filter(|e| e.errors > 0).collect();
    failing.sort_by(|a, b| b.errors.cmp(&a.errors).then_with(|| b.count.cmp(&a.count)));
    let top_failing: Vec<Value> = failing
        .into_iter()
        .take(top_n)
        .map(to_endpoint_json)
        .collect();

    let mut slowest: Vec<(&EndpointAgg, u64)> = endpoints
        .values()
        .filter_map(|e| {
            let mut sorted = e.durations.clone();
            sorted.sort_unstable();
            percentile_ms(&sorted, 95).map(|p95| (e, p95))
        })
        .collect();
    slowest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.count.cmp(&a.0.count)));
    let slowest_endpoints: Vec<Value> = slowest
        .into_iter()
        .take(top_n)
        .map(|(e, _)| to_endpoint_json(e))
        .collect();

    let host_list: Vec<Value> = hosts
        .into_iter()
        .map(|(host, (count, errors))| {
            json!({
                "host": host,
                "count": count,
                "error_count": errors,
            })
        })
        .collect();

    let error_rate = if total_flows == 0 {
        0.0
    } else {
        (error_flows as f64 / total_flows as f64 * 10000.0).round() / 10000.0
    };

    ok_json(&json!({
        "total_flows": total_flows,
        "error_flows": error_flows,
        "error_rate": error_rate,
        "status_buckets": {
            "2xx": b2xx,
            "3xx": b3xx,
            "4xx": b4xx,
            "5xx": b5xx,
            "no_status": b_none
        },
        "hosts": host_list,
        "top_failing_endpoints": top_failing,
        "slowest_endpoints": slowest_endpoints
    }))
}

/// Normalize numeric and UUID path segments into `{id}` so endpoints cluster cleanly.
fn normalize_endpoint_path(path: &str) -> String {
    let base = path.split('?').next().unwrap_or(path);
    if base.is_empty() || base == "/" {
        return "/".to_string();
    }
    let normalized: Vec<&str> = base
        .split('/')
        .map(|seg| {
            if seg.is_empty() {
                ""
            } else if seg.bytes().all(|b| b.is_ascii_digit())
                || (seg.len() == 36
                    && seg.chars().filter(|&c| c == '-').count() == 4
                    && seg.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
                || (seg.len() >= 16 && seg.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                "{id}"
            } else {
                seg
            }
        })
        .collect();
    normalized.join("/")
}

fn percentile_ms(sorted: &[u64], pct: usize) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = (sorted.len().saturating_sub(1) * pct).div_ceil(100);
    sorted.get(idx.min(sorted.len() - 1)).copied()
}

pub fn export_har_schema() -> Tool {
    tool(ToolSpec::read_only(
        "export_har",
        "Export one or more flows as HAR (HTTP Archive) 1.2 format. \
         Specify an ID for a single flow, or use host/path_contains/limit for batch.",
        json!({
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Single flow UUID to export" },
                "host": { "type": "string", "description": "Filter by hostname (batch mode)" },
                "path_contains": { "type": "string", "description": "Filter by URL path (batch mode)" },
                "limit": { "type": "integer", "description": "Max results (batch mode, default 50)" }
            }
        }),
    ))
}

pub async fn export_har(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let entries = if let Some(id) = args.get("id").and_then(Value::as_str) {
        let flow = ctx
            .flows
            .get_flow(id)
            .await
            .ok_or(format!("Flow not found: {}", id))?;
        vec![flow_to_har_entry(&flow)]
    } else {
        let query = FlowQuery {
            host: args.get("host").and_then(Value::as_str).map(str::to_string),
            path_contains: args
                .get("path_contains")
                .and_then(Value::as_str)
                .map(str::to_string),
            limit: args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .or(Some(50)),
            ..Default::default()
        };
        let summaries = ctx.flows.search_flows(query).await;
        let mut entries = Vec::new();
        for s in summaries {
            if let Some(flow) = ctx.flows.get_flow(&s.id).await {
                entries.push(flow_to_har_entry(&flow));
            }
        }
        entries
    };

    let har = entries_to_har_log(entries);

    ok_json(&har)
}

pub fn import_har_schema() -> Tool {
    tool(
        ToolSpec::write(
            "import_har",
            "Import HTTP flows from a HAR 1.2 archive (either inline `har` JSON object or a local \
             `path` to a .har file, capped at 20 MiB). Imported flows receive fresh UUIDs and the \
             `imported-har` tag and are immediately available to inspect_flow_body, \
             diff_flow_rules, analyze_traffic, and server_replay_flow.",
            json!({
                "type": "object",
                "properties": {
                    "har":  { "type": "object", "description": "Inline HAR 1.2 JSON document ({ log: { entries: [...] } })" },
                    "path": { "type": "string", "description": "Path to a local .har file to read and import" }
                }
            }),
            false,
            false,
        )
        .with_output(ack_output_schema(json!({
            "imported": { "type": "integer", "description": "Number of flows imported" },
            "skipped":  { "type": "integer", "description": "Number of entries skipped" },
            "flow_ids": { "type": "array", "items": { "type": "string" } },
            "warnings": { "type": "array", "items": { "type": "string" } }
        }))),
    )
}

pub async fn import_har(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    const MAX_HAR_FILE_BYTES: u64 = 20 * 1024 * 1024;

    let har_doc: Value = if let Some(inline) = args.get("har") {
        inline.clone()
    } else if let Some(path_str) = args.get("path").and_then(Value::as_str) {
        let meta = std::fs::metadata(path_str).map_err(|e| {
            ToolError::invalid_arg(format!("could not read HAR file '{path_str}': {e}"))
        })?;
        if meta.len() > MAX_HAR_FILE_BYTES {
            return Err(ToolError::invalid_arg(format!(
                "HAR file '{path_str}' ({} bytes) exceeds 20 MiB import cap",
                meta.len()
            )));
        }
        let raw = std::fs::read_to_string(path_str).map_err(|e| {
            ToolError::invalid_arg(format!("could not read HAR file '{path_str}': {e}"))
        })?;
        serde_json::from_str(&raw).map_err(|e| {
            ToolError::invalid_arg(format!("invalid JSON in HAR file '{path_str}': {e}"))
        })?
    } else {
        return Err(ToolError::invalid_arg(
            "import_har requires either 'har' (JSON object) or 'path' (local .har file)",
        ));
    };

    let summary = ctx
        .flows
        .import_har(&har_doc)
        .await
        .map_err(ToolError::invalid_arg)?;

    ok_ack(
        format!(
            "Imported {} flow(s) from HAR (skipped {}).",
            summary.imported, summary.skipped
        ),
        json!({
            "imported": summary.imported,
            "skipped": summary.skipped,
            "flow_ids": summary.flow_ids,
            "warnings": summary.warnings,
        }),
    )
}

pub fn clear_flows_schema() -> Tool {
    tool(
        ToolSpec::write(
            "clear_flows",
            "Delete captured flows and their summaries from memory and the database. \
             Rules, policy, and the audit log stay. Calling it again when history is already \
             empty is a no-op. Retention (default 5000 flows or 7 days) is what keeps a \
             long-running proxy bounded between clears.",
            json!({ "type": "object", "properties": {} }),
            true,
            true,
        )
        .with_output(ack_output_schema(json!({
            "flows": { "type": "integer", "description": "Flow rows deleted" },
            "flow_summaries": { "type": "integer", "description": "Summary rows deleted" }
        }))),
    )
}

pub async fn clear_flows(ctx: &Arc<ProbeContext>) -> Result<ToolOutcome, ToolError> {
    let (flows, summaries) = ctx.flows.clear_captured_flows().await?;
    ok_ack(
        format!("Cleared {flows} flows and {summaries} summaries."),
        json!({ "flows": flows, "flow_summaries": summaries }),
    )
}
