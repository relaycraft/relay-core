use crate::args::FlowsAction;
use crate::sse_client;
use crate::utils::load_rules;
use anyhow::{Context, Result, bail};
use relay_core_api::modification::{FlowQuery, FlowSummary, parse_flow_filter};
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::info;

use super::daemon_client::{ResolvedDaemon, resolve_daemon};

pub async fn execute_action(action: FlowsAction) -> Result<()> {
    match action {
        FlowsAction::Inspect { id, api_url, json } => {
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let url = format!("{}/api/v1/flows/{id}/inspect", daemon.base_url);
            let client = reqwest::Client::new();
            let mut req = client.get(&url);
            if let Some(token) = daemon.token.as_deref() {
                req = req.bearer_auth(token);
            }
            let val: Value = req
                .send()
                .await
                .context("GET /api/v1/flows/{id}/inspect failed")?
                .error_for_status()
                .context("flow inspection failed")?
                .json()
                .await
                .context("decode FlowInspection JSON")?;

            if json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                println!("Flow: {}", val["flow_id"].as_str().unwrap_or(&id));
                if let Some(r) = val.get("request").filter(|v| !v.is_null()) {
                    println!(
                        "  Request:  kind={} mime={} bytes={}",
                        r["content"]["kind"].as_str().unwrap_or("?"),
                        r["metadata"]["mime_type"].as_str().unwrap_or("-"),
                        r["metadata"]["stored_bytes"].as_u64().unwrap_or(0)
                    );
                }
                if let Some(r) = val.get("response").filter(|v| !v.is_null()) {
                    println!(
                        "  Response: kind={} mime={} bytes={}",
                        r["content"]["kind"].as_str().unwrap_or("?"),
                        r["metadata"]["mime_type"].as_str().unwrap_or("-"),
                        r["metadata"]["stored_bytes"].as_u64().unwrap_or(0)
                    );
                }
                if let Some(ws) = val.get("websocket_messages").and_then(Value::as_array)
                    && !ws.is_empty()
                {
                    println!("  WebSocket messages inspected: {}", ws.len());
                    for (idx, msg) in ws.iter().take(10).enumerate() {
                        println!(
                            "    [{}] {} {} kind={}",
                            idx,
                            msg["direction"].as_str().unwrap_or("?"),
                            msg["opcode"].as_str().unwrap_or("?"),
                            msg["content"]["kind"].as_str().unwrap_or("?")
                        );
                    }
                }
            }
            Ok(())
        }
        FlowsAction::Explain {
            id,
            rules,
            api_url,
            json,
        } => {
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let payload = match rules {
                Some(path) => {
                    let loaded = load_rules(&path)?;
                    json!({ "rules": loaded })
                }
                None => json!({}),
            };
            let url = format!("{}/api/v1/flows/{id}/explain-rules", daemon.base_url);
            let client = reqwest::Client::new();
            let mut req = client.post(&url).json(&payload);
            if let Some(token) = daemon.token.as_deref() {
                req = req.bearer_auth(token);
            }
            let val: Value = req
                .send()
                .await
                .context("POST /api/v1/flows/{id}/explain-rules failed")?
                .error_for_status()
                .context("rule explain failed")?
                .json()
                .await
                .context("decode FlowMutationDiff JSON")?;

            if json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                let changed = val["has_changes"].as_bool().unwrap_or(false);
                let matched = val["matched_rules"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                println!(
                    "Dry-run diff for {}: changes={} matched=[{}]",
                    id, changed, matched
                );
                if val["terminated"].as_bool().unwrap_or(false) {
                    println!(
                        "  Terminated by {} ({})",
                        val["terminated_by"].as_str().unwrap_or("?"),
                        val["termination_reason"].as_str().unwrap_or("?")
                    );
                }
                if let Some(sc) = val["response"]["status_changed"].as_array()
                    && sc.len() == 2
                {
                    println!("  Response status: {} -> {}", sc[0], sc[1]);
                }
            }
            Ok(())
        }
        FlowsAction::ServerReplay {
            id,
            ttl,
            permanent,
            match_query,
            any_method,
            api_url,
            json,
        } => {
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let url = format!("{}/api/v1/flows/{id}/server-replay", daemon.base_url);
            let client = reqwest::Client::new();
            let mut req = client.post(&url).json(&json!({
                "match_method": !any_method,
                "match_query": match_query,
                "temporary": !permanent,
                "ttl_secs": ttl
            }));
            if let Some(token) = daemon.token.as_deref() {
                req = req.bearer_auth(token);
            }
            let val: Value = req
                .send()
                .await
                .context("POST /api/v1/flows/{id}/server-replay failed")?
                .error_for_status()
                .context("server-replay request failed")?
                .json()
                .await
                .context("decode server-replay response")?;

            if json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                println!(
                    "Installed server-replay rule {} (status {}, temporary={})",
                    val["rule_id"].as_str().unwrap_or("?"),
                    val["status"].as_u64().unwrap_or(0),
                    val["temporary"].as_bool().unwrap_or(false)
                );
                if let Some(tx) = val["transaction_id"].as_str() {
                    println!(
                        "  Transaction ID: {tx} (rollback with `relay-core rules rollback {tx}`)"
                    );
                }
            }
            Ok(())
        }
        FlowsAction::Import {
            file,
            api_url,
            json,
        } => {
            let raw = std::fs::read_to_string(&file)
                .with_context(|| format!("failed to read HAR file {}", file.display()))?;
            let har: Value = serde_json::from_str(&raw)
                .with_context(|| format!("failed to parse HAR JSON in {}", file.display()))?;
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let url = format!("{}/api/v1/flows/import/har", daemon.base_url);
            let client = reqwest::Client::new();
            let mut req = client.post(&url).json(&har);
            if let Some(token) = daemon.token.as_deref() {
                req = req.bearer_auth(token);
            }
            let val: Value = req
                .send()
                .await
                .context("POST /api/v1/flows/import/har failed")?
                .error_for_status()
                .context("HAR import request failed")?
                .json()
                .await
                .context("decode HAR import response")?;

            if json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                let imported = val["imported"].as_u64().unwrap_or(0);
                let skipped = val["skipped"].as_u64().unwrap_or(0);
                println!(
                    "Imported {imported} flow(s) from {} (skipped {skipped}).",
                    file.display()
                );
                if let Some(warnings) = val["warnings"].as_array() {
                    for w in warnings.iter().filter_map(Value::as_str).take(5) {
                        println!("  warning: {w}");
                    }
                }
            }
            Ok(())
        }
    }
}

#[derive(Debug, Deserialize)]
struct FlowSearchResponse {
    items: Vec<FlowSummary>,
}

/// CLI flags for `relay flows`.
pub struct FlowsOptions {
    /// Control API base URL. Discovered from the daemon manifest when omitted.
    pub api_url: Option<String>,
    /// Follow live traffic instead of listing what has been captured.
    pub follow: bool,
    pub output: String,
    pub filter: Option<String>,
    pub host: Option<String>,
    pub path: Option<String>,
    pub method: Option<String>,
    pub status_min: Option<u16>,
    pub status_max: Option<u16>,
    pub has_error: bool,
    /// Only WebSocket flows, and search rather than stream.
    pub websocket: bool,
    /// Also list the CONNECT flows that opened tunnels.
    pub include_connect: bool,
    pub limit: usize,
}

pub async fn execute(opts: FlowsOptions) -> Result<()> {
    let daemon = resolve_daemon(opts.api_url.as_deref()).await?;

    if opts.follow {
        // A filter that silently does nothing is worse than a refusal: `relay flows --follow
        // --host api.example.com` would look like it was filtering and would not be.
        if opts.has_filters() {
            bail!(
                "filters apply to a listing, not to a live stream; drop --follow to search, or \
                 drop the filters to follow everything"
            );
        }
        return execute_stream(daemon).await;
    }

    execute_search(opts, &daemon).await
}

impl FlowsOptions {
    fn has_filters(&self) -> bool {
        self.filter.is_some()
            || self.host.is_some()
            || self.path.is_some()
            || self.method.is_some()
            || self.status_min.is_some()
            || self.status_max.is_some()
            || self.has_error
            || self.websocket
    }

    fn to_flow_query(&self) -> (FlowQuery, Vec<String>) {
        let parsed = self
            .filter
            .as_deref()
            .map(parse_flow_filter)
            .unwrap_or_default();
        let mut query = parsed.query;
        if let Some(h) = &self.host {
            query.host = Some(h.clone());
        }
        if let Some(p) = &self.path {
            query.path_contains = Some(p.clone());
        }
        if let Some(m) = &self.method {
            query.method = Some(m.clone());
        }
        if self.status_min.is_some() {
            query.status_min = self.status_min;
        }
        if self.status_max.is_some() {
            query.status_max = self.status_max;
        }
        if self.has_error {
            query.has_error = Some(true);
        }
        if self.websocket {
            query.is_websocket = Some(true);
        }
        query.include_connect = self.include_connect;
        query.limit = Some(self.limit.clamp(1, 200));
        query.offset = Some(0);
        (query, parsed.text_tokens)
    }
}

async fn execute_search(opts: FlowsOptions, daemon: &ResolvedDaemon) -> Result<()> {
    let (query, text_tokens) = opts.to_flow_query();

    let base = daemon.base_url.as_str();
    let mut url =
        reqwest::Url::parse(&format!("{base}/api/v1/flows")).context("invalid --api-url")?;
    {
        let mut pairs = url.query_pairs_mut();
        if let Some(h) = &query.host {
            pairs.append_pair("host", h);
        }
        if let Some(p) = &query.path_contains {
            pairs.append_pair("path_contains", p);
        }
        if let Some(m) = &query.method {
            pairs.append_pair("method", m);
        }
        if let Some(min) = query.status_min {
            pairs.append_pair("status_min", &min.to_string());
        }
        if let Some(max) = query.status_max {
            pairs.append_pair("status_max", &max.to_string());
        }
        if let Some(v) = query.has_error {
            pairs.append_pair("has_error", if v { "true" } else { "false" });
        }
        if let Some(v) = query.is_websocket {
            pairs.append_pair("is_websocket", if v { "true" } else { "false" });
        }
        if let Some(l) = query.limit {
            pairs.append_pair("limit", &l.to_string());
        }
        if let Some(o) = query.offset {
            pairs.append_pair("offset", &o.to_string());
        }
    }

    let client = reqwest::Client::new();
    let mut request = client.get(url);
    if let Some(token) = daemon.token.as_deref() {
        request = request.bearer_auth(token);
    }
    let resp = request
        .send()
        .await
        .context("GET /api/v1/flows failed (is the daemon running?)")?
        .error_for_status()
        .context("flows search request rejected")?;

    let body: FlowSearchResponse = resp.json().await.context("decode flows response")?;
    let mut items = body.items;
    if !text_tokens.is_empty() {
        items.retain(|s| summary_matches_text_tokens(s, &text_tokens));
    }

    match opts.output.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&items)?),
        "jsonl" => {
            for item in &items {
                println!("{}", serde_json::to_string(item)?);
            }
        }
        _ => print_flow_table(&items),
    }

    Ok(())
}

fn summary_matches_text_tokens(summary: &FlowSummary, tokens: &[String]) -> bool {
    let url_lc = summary.url.to_ascii_lowercase();
    let method_lc = summary.method.to_ascii_lowercase();
    tokens.iter().all(|t| {
        let needle = t.to_ascii_lowercase();
        url_lc.contains(&needle) || method_lc.contains(&needle)
    })
}

fn print_flow_table(items: &[FlowSummary]) {
    if items.is_empty() {
        println!("No flows matched.");
        return;
    }
    println!(
        "{:<38} {:<8} {:<6} {:<48} {:>8}",
        "ID", "METHOD", "STATUS", "URL", "MS"
    );
    for s in items {
        let status = s
            .status
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".to_string());
        let ms = s
            .duration_ms
            .map(|d| d.to_string())
            .unwrap_or_else(|| "-".to_string());
        let url = if s.url.len() > 48 {
            format!("{}…", &s.url[..47])
        } else {
            s.url.clone()
        };
        println!(
            "{:<38} {:<8} {:<6} {:<48} {:>8}",
            &s.id[..38.min(s.id.len())],
            s.method,
            status,
            url,
            ms
        );
    }
}

/// Stream live traffic from the daemon.
///
/// The transport is the control API's own event stream (`/api/v1/events`), the same one the Web UI
/// and the TUI read, so `relay flows` cannot drift from what other clients see.
async fn execute_stream(daemon: ResolvedDaemon) -> Result<()> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<relay_core_api::flow::FlowUpdate>(256);
    let client = sse_client::ApiClient::new(daemon.base_url.clone(), daemon.token.clone());

    info!("Streaming from {}/api/v1/events", daemon.base_url);

    let reader = tokio::spawn(async move { client.stream_events(tx).await });

    while let Some(update) = rx.recv().await {
        print_update(&update);
    }

    match reader.await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error),
        Err(error) => Err(anyhow::anyhow!("flow stream task failed: {error}")),
    }
}

/// One line per update, in the requested format.
fn print_update(update: &relay_core_api::flow::FlowUpdate) {
    use relay_core_api::flow::{FlowUpdate, Layer};

    match update {
        FlowUpdate::Full(flow) => {
            let url = match &flow.layer {
                Layer::Http(http) => http.request.url.to_string(),
                Layer::WebSocket(ws) => ws.handshake_request.url.to_string(),
                _ => "unknown".to_string(),
            };
            let method = match &flow.layer {
                Layer::Http(http) => http.request.method.clone(),
                Layer::WebSocket(ws) => ws.handshake_request.method.clone(),
                _ => String::new(),
            };
            info!("[Flow] {} {} {}", flow.id, method, url);
        }
        FlowUpdate::WebSocketMessage { flow_id, message } => {
            info!("[WS] [{}] {} bytes", flow_id, message.content.size);
        }
        FlowUpdate::HttpBody {
            flow_id,
            direction,
            body,
            truncated,
        } => {
            // Say when the recorded body is a prefix: printing a truncated payload as if it were the
            // whole body is the misreading this flag exists to prevent.
            info!(
                "[Body] [{}] {:?} {} bytes{}",
                flow_id,
                direction,
                body.size,
                if *truncated { " (truncated)" } else { "" }
            );
        }
        FlowUpdate::BodyBudgetExceeded { flow_id, direction } => {
            info!("[BudgetExceeded] [{}] {:?}", flow_id, direction);
        }
        FlowUpdate::Stage { flow_id, stage, .. } => {
            info!("[Stage] [{}] {:?}", flow_id, stage);
        }
        FlowUpdate::SseEvent { flow_id, event } => {
            // Enough to follow a stream live without printing payloads into a terminal: the event
            // name the app chose, and how much it carried.
            info!(
                "[SSE] [{}] {} ({} bytes)",
                flow_id,
                event.kind(),
                event.data.len()
            );
        }
        FlowUpdate::RequestTrailers { flow_id, trailers } => {
            info!(
                "[Request trailers] [{}] {} trailer(s)",
                flow_id,
                trailers.len()
            );
        }
        FlowUpdate::ResponseTrailers { flow_id, trailers } => {
            let status = trailers.iter().find_map(|(name, value)| {
                name.eq_ignore_ascii_case("grpc-status")
                    .then_some(value.as_str())
            });
            if let Some(status) = status {
                info!("[Trailers] [{}] grpc-status={}", flow_id, status);
            } else {
                info!("[Trailers] [{}] {} trailer(s)", flow_id, trailers.len());
            }
        }
        FlowUpdate::StreamReset { flow_id, detail } => {
            info!("[Reset] [{}] {}", flow_id, detail);
        }
    }
}
