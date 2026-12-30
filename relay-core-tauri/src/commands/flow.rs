use crate::RelayCoreState;
use crate::transport::{FlowDetail, FlowIndex};
use relay_core_api::analysis::{TrafficAnalysis, analyze_flow_summaries};
use relay_core_api::event::FlowEvent;
use relay_core_api::flow::{BodyData, Direction, FlowUpdate, Layer};
use relay_core_api::har::{entries_to_har_log, flow_to_har_entry};
use relay_core_api::inspector::{FlowInspection, InspectBudget};
use relay_core_api::modification::{FlowModification, FlowQuery, FlowSummary};
use relay_core_lib::rule::Rule;
use relay_core_runtime::audit::AuditActor;
use relay_core_runtime::rule_engine::engine::{
    FlowMutationDiff, RuleEngine, simulate_rules_on_flow,
};
use relay_core_runtime::services::HarImportSummary;
use relay_core_runtime::services::rule_trace::RuleTraceSnapshot;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tokio::sync::mpsc;

pub struct TauriFlowSink<R: Runtime> {
    pub app_handle: AppHandle<R>,
}

impl<R: Runtime> TauriFlowSink<R> {
    /// Forward typed lifecycle transitions to the webview as `flow-event`.
    ///
    /// Snapshots on `flow-update` cannot say "a rule changed this field" or "this exchange is
    /// paused", which is what the desktop UI needs to explain or act on a change (roadmap §4-4).
    pub async fn run_events(self, mut rx: tokio::sync::broadcast::Receiver<FlowEvent>) {
        loop {
            match rx.recv().await {
                Ok(event) => {
                    if let Err(e) = self.app_handle.emit("flow-event", event) {
                        eprintln!("Failed to emit flow-event: {}", e);
                    }
                }
                // Lagging means transitions were skipped, not that the stream ended; the UI stays
                // consistent because every snapshot still arrives on `flow-update`.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    eprintln!("flow-event subscriber lagged, dropped {} events", skipped);
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    pub async fn run(self, mut rx: mpsc::Receiver<FlowUpdate>) {
        while let Some(update) = rx.recv().await {
            match update {
                FlowUpdate::Full(flow) => {
                    let mut index = FlowIndex::from(*flow);
                    if let Some(state) = self.app_handle.try_state::<RelayCoreState>() {
                        index.is_intercepted = state
                            .ctx
                            .intercepts
                            .is_flow_intercepted(index.id.clone())
                            .await;
                    }
                    if let Err(e) = self.app_handle.emit("flow-update", index) {
                        eprintln!("Failed to emit flow-update event: {}", e);
                    }
                }
                FlowUpdate::WebSocketMessage { flow_id, message } => {
                    #[derive(serde::Serialize, Clone)]
                    #[serde(rename_all = "camelCase")]
                    struct WebSocketMessageEvent {
                        flow_id: String,
                        message: relay_core_api::flow::WebSocketMessage,
                    }
                    let event = WebSocketMessageEvent { flow_id, message };
                    if let Err(e) = self.app_handle.emit("flow-ws-update", event) {
                        eprintln!("Failed to emit flow-ws-update event: {}", e);
                    }
                }
                FlowUpdate::HttpBody {
                    flow_id,
                    direction,
                    body,
                    truncated,
                } => {
                    #[derive(serde::Serialize, Clone)]
                    #[serde(rename_all = "camelCase")]
                    struct HttpBodyEvent {
                        flow_id: String,
                        direction: Direction,
                        body: BodyData,
                        /// Whether the body is a bounded prefix, so the pane can say so instead of
                        /// rendering a truncated payload as if it were the whole thing.
                        truncated: bool,
                    }
                    let event = HttpBodyEvent {
                        flow_id,
                        direction,
                        body,
                        truncated,
                    };
                    if let Err(e) = self.app_handle.emit("flow-body-update", event) {
                        eprintln!("Failed to emit flow-body-update event: {}", e);
                    }
                }
                FlowUpdate::Stage { flow_id, stage, at } => {
                    #[derive(serde::Serialize, Clone)]
                    #[serde(rename_all = "camelCase")]
                    struct StageEvent {
                        flow_id: String,
                        stage: relay_core_api::flow::ExchangeStage,
                        /// RFC 3339 rather than the crate's own type: this adapter does not depend on
                        /// `chrono` directly, and a frontend reads a timestamp string anyway.
                        at: String,
                    }
                    let event = StageEvent {
                        flow_id,
                        stage,
                        at: at.to_rfc3339(),
                    };
                    if let Err(e) = self.app_handle.emit("flow-stage-update", event) {
                        eprintln!("Failed to emit flow-stage-update event: {}", e);
                    }
                }
                FlowUpdate::SseEvent { flow_id, event } => {
                    #[derive(serde::Serialize, Clone)]
                    #[serde(rename_all = "camelCase")]
                    struct SseEventEvent {
                        flow_id: String,
                        event: relay_core_api::sse_stream::SseEvent,
                    }
                    let event = SseEventEvent { flow_id, event };
                    if let Err(e) = self.app_handle.emit("flow-sse-update", event) {
                        eprintln!("Failed to emit flow-sse-update event: {}", e);
                    }
                }
                FlowUpdate::ResponseTrailers { flow_id, trailers } => {
                    #[derive(serde::Serialize, Clone)]
                    #[serde(rename_all = "camelCase")]
                    struct ResponseTrailersEvent {
                        flow_id: String,
                        trailers: Vec<(String, String)>,
                    }
                    let event = ResponseTrailersEvent { flow_id, trailers };
                    if let Err(e) = self.app_handle.emit("flow-response-trailers", event) {
                        eprintln!("Failed to emit flow-response-trailers event: {}", e);
                    }
                }
                FlowUpdate::RequestTrailers { flow_id, trailers } => {
                    #[derive(serde::Serialize, Clone)]
                    #[serde(rename_all = "camelCase")]
                    struct RequestTrailersEvent {
                        flow_id: String,
                        trailers: Vec<(String, String)>,
                    }
                    let event = RequestTrailersEvent { flow_id, trailers };
                    if let Err(e) = self.app_handle.emit("flow-request-trailers", event) {
                        eprintln!("Failed to emit flow-request-trailers event: {}", e);
                    }
                }
                FlowUpdate::StreamReset { flow_id, detail } => {
                    #[derive(serde::Serialize, Clone)]
                    #[serde(rename_all = "camelCase")]
                    struct StreamResetEvent {
                        flow_id: String,
                        detail: String,
                    }
                    let event = StreamResetEvent { flow_id, detail };
                    if let Err(e) = self.app_handle.emit("flow-stream-reset", event) {
                        eprintln!("Failed to emit flow-stream-reset event: {}", e);
                    }
                }
                FlowUpdate::BodyBudgetExceeded { flow_id, direction } => {
                    #[derive(serde::Serialize, Clone)]
                    #[serde(rename_all = "camelCase")]
                    struct BodyBudgetExceededEvent {
                        flow_id: String,
                        direction: Direction,
                    }
                    let event = BodyBudgetExceededEvent { flow_id, direction };
                    if let Err(e) = self.app_handle.emit("flow-body-budget-exceeded", event) {
                        eprintln!("Failed to emit flow-body-budget-exceeded event: {}", e);
                    }
                }
            }
        }
    }
}

/// Tauri 前端使用的修改请求，字段命名遵循 camelCase。
/// 转换为协议无关的 FlowModification 后交给 CoreState 处理。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Modification {
    pub method: Option<String>,
    pub url: Option<String>,
    pub request_headers: Option<HashMap<String, String>>,
    pub request_body: Option<String>,
    pub status_code: Option<u16>,
    pub response_headers: Option<HashMap<String, String>>,
    pub response_body: Option<String>,
    pub message_content: Option<String>,
}

impl From<Modification> for FlowModification {
    fn from(m: Modification) -> Self {
        FlowModification {
            method: m.method,
            url: m.url,
            request_headers: m.request_headers,
            request_header_upserts: None,
            request_body: m.request_body,
            status_code: m.status_code,
            response_headers: m.response_headers,
            response_header_upserts: None,
            response_body: m.response_body,
            message_content: m.message_content,
        }
    }
}

#[tauri::command]
pub async fn get_flow_detail(
    state: State<'_, RelayCoreState>,
    id: String,
) -> Result<FlowDetail, String> {
    get_flow_detail_impl(&state, id).await
}

pub async fn get_flow_detail_impl(
    state: &RelayCoreState,
    id: String,
) -> Result<FlowDetail, String> {
    if let Some(flow) = state.ctx.flows.get_flow_detail(&id).await {
        let mut detail = FlowDetail::from(flow);
        detail._rc.intercept.intercepted = state.ctx.intercepts.is_flow_intercepted(id).await;
        Ok(detail)
    } else {
        Err(format!("Flow not found: {}", id))
    }
}

#[tauri::command]
pub async fn resume_flow(
    state: State<'_, RelayCoreState>,
    id: String,
    action: String,
    modifications: Option<Modification>,
) -> Result<(), String> {
    resume_flow_impl(&state, id, action, modifications).await
}

pub async fn resume_flow_impl(
    state: &RelayCoreState,
    id: String,
    action: String,
    modifications: Option<Modification>,
) -> Result<(), String> {
    let mods = modifications
        .map(FlowModification::from)
        .and_then(FlowModification::into_option);
    state
        .ctx
        .intercepts
        .resolve_intercept_with_modifications_from(AuditActor::Tauri, id, &action, mods)
        .await
}

#[tauri::command]
pub async fn search_flows(
    state: State<'_, RelayCoreState>,
    query: Option<FlowQuery>,
) -> Result<Vec<FlowSummary>, String> {
    Ok(search_flows_impl(&state, query).await)
}

pub async fn search_flows_impl(
    state: &RelayCoreState,
    query: Option<FlowQuery>,
) -> Vec<FlowSummary> {
    state
        .ctx
        .flows
        .search_flows(query.unwrap_or_default())
        .await
}

#[tauri::command]
pub async fn inspect_flow(
    state: State<'_, RelayCoreState>,
    id: String,
) -> Result<FlowInspection, String> {
    inspect_flow_impl(&state, id).await
}

pub async fn inspect_flow_impl(
    state: &RelayCoreState,
    id: String,
) -> Result<FlowInspection, String> {
    state
        .ctx
        .flows
        .inspect_flow(&id, &InspectBudget::default())
        .await
        .ok_or_else(|| format!("Flow not found: {id}"))
}

#[tauri::command]
pub async fn explain_flow_rules(
    state: State<'_, RelayCoreState>,
    id: String,
    rules: Option<Vec<Rule>>,
) -> Result<FlowMutationDiff, String> {
    explain_flow_rules_impl(&state, id, rules).await
}

pub async fn explain_flow_rules_impl(
    state: &RelayCoreState,
    id: String,
    rules: Option<Vec<Rule>>,
) -> Result<FlowMutationDiff, String> {
    let flow = state
        .ctx
        .flows
        .get_flow(&id)
        .await
        .ok_or_else(|| format!("Flow not found: {id}"))?;

    if let Some(candidate_rules) = rules {
        let report =
            relay_core_runtime::rule_engine::engine::loader::validate_rules(candidate_rules.iter());
        if !report.is_ok() {
            let summary = report
                .errors
                .iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("rule validation failed: {summary}"));
        }
        let policy = Some(Arc::new(state.ctx.policy.policy_snapshot()));
        let engine = RuleEngine::new(candidate_rules, vec![], policy, None);
        Ok(simulate_rules_on_flow(&engine, &flow).await)
    } else {
        let engine = state.ctx.rules.get_rule_engine().await;
        Ok(simulate_rules_on_flow(&engine, &flow).await)
    }
}

#[tauri::command]
pub async fn get_flow_rule_trace(
    state: State<'_, RelayCoreState>,
    id: String,
) -> Result<RuleTraceSnapshot, String> {
    get_flow_rule_trace_impl(&state, id).await
}

pub async fn get_flow_rule_trace_impl(
    state: &RelayCoreState,
    id: String,
) -> Result<RuleTraceSnapshot, String> {
    if state.ctx.flows.get_flow(&id).await.is_none() {
        return Err(format!("Flow not found: {id}"));
    }
    Ok(state.ctx.flows.rule_trace(&id))
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerReplayOptions {
    #[serde(default = "default_true")]
    pub match_method: bool,
    #[serde(default)]
    pub match_query: bool,
    #[serde(default)]
    pub temporary: bool,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub note: Option<String>,
}

impl Default for ServerReplayOptions {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerReplayResult {
    pub rule_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<String>,
    pub temporary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
    pub flow_id: String,
    pub method: String,
    pub url: String,
    pub status: u16,
}

#[tauri::command]
pub async fn server_replay_flow(
    state: State<'_, RelayCoreState>,
    id: String,
    options: Option<ServerReplayOptions>,
) -> Result<ServerReplayResult, String> {
    server_replay_flow_impl(&state, id, options).await
}

pub async fn server_replay_flow_impl(
    state: &RelayCoreState,
    id: String,
    options: Option<ServerReplayOptions>,
) -> Result<ServerReplayResult, String> {
    let opts = options.unwrap_or_default();
    let flow = state
        .ctx
        .flows
        .get_flow(&id)
        .await
        .ok_or_else(|| format!("Flow not found: {id}"))?;

    let (method, url, status) = match &flow.layer {
        Layer::Http(http) => (
            http.request.method.clone(),
            http.request.url.to_string(),
            http.response.as_ref().map(|r| r.status),
        ),
        _ => return Err("Server replay only supports HTTP flows".to_string()),
    };
    let status =
        status.ok_or_else(|| "Flow has no recorded HTTP response to replay".to_string())?;

    let rule_id = format!("server-replay-{id}");
    let rule = relay_core_runtime::rule::build_server_replay_rule(
        &flow,
        relay_core_runtime::rule::ServerReplayRuleConfig {
            rule_id: rule_id.clone(),
            match_method: opts.match_method,
            match_query: opts.match_query,
        },
    )?;

    if opts.temporary || opts.ttl_secs.is_some() {
        let ttl = opts
            .ttl_secs
            .or(Some(relay_core_runtime::services::DEFAULT_RULE_TX_TTL_SECS));
        let info = state
            .ctx
            .rules
            .begin_rule_transaction_from(
                AuditActor::Tauri,
                vec![rule],
                ttl,
                opts.note.or_else(|| Some(format!("server-replay:{id}"))),
            )
            .await?;
        Ok(ServerReplayResult {
            rule_id,
            transaction_id: Some(info.transaction_id),
            temporary: true,
            ttl_secs: info.ttl_secs,
            flow_id: id,
            method,
            url,
            status,
        })
    } else {
        state
            .ctx
            .rules
            .upsert_rule_from(
                AuditActor::Tauri,
                "rule.server_replay",
                rule_id.clone(),
                serde_json::json!({ "command": "server_replay_flow", "flow_id": id }),
                rule,
            )
            .await?;
        Ok(ServerReplayResult {
            rule_id,
            transaction_id: None,
            temporary: false,
            ttl_secs: None,
            flow_id: id,
            method,
            url,
            status,
        })
    }
}

#[tauri::command]
pub async fn export_har(
    state: State<'_, RelayCoreState>,
    id: Option<String>,
    query: Option<FlowQuery>,
) -> Result<serde_json::Value, String> {
    export_har_impl(&state, id, query).await
}

pub async fn export_har_impl(
    state: &RelayCoreState,
    id: Option<String>,
    query: Option<FlowQuery>,
) -> Result<serde_json::Value, String> {
    let entries = if let Some(flow_id) = id {
        let flow = state
            .ctx
            .flows
            .get_flow(&flow_id)
            .await
            .ok_or_else(|| format!("Flow not found: {flow_id}"))?;
        vec![flow_to_har_entry(&flow)]
    } else {
        let mut q = query.unwrap_or_default();
        if q.limit.is_none() {
            q.limit = Some(50);
        }
        let summaries = state.ctx.flows.search_flows(q).await;
        let mut out = Vec::with_capacity(summaries.len());
        for s in summaries {
            if let Some(flow) = state.ctx.flows.get_flow(&s.id).await {
                out.push(flow_to_har_entry(&flow));
            }
        }
        out
    };
    Ok(entries_to_har_log(entries))
}

#[tauri::command]
pub async fn import_har(
    state: State<'_, RelayCoreState>,
    har: serde_json::Value,
) -> Result<HarImportSummary, String> {
    import_har_impl(&state, &har).await
}

pub async fn import_har_impl(
    state: &RelayCoreState,
    har: &serde_json::Value,
) -> Result<HarImportSummary, String> {
    state.ctx.flows.import_har(har).await
}

#[tauri::command]
pub async fn analyze_traffic(
    state: State<'_, RelayCoreState>,
    host: Option<String>,
    path_contains: Option<String>,
    limit: Option<usize>,
    top_n: Option<usize>,
) -> Result<TrafficAnalysis, String> {
    Ok(analyze_traffic_impl(&state, host, path_contains, limit, top_n).await)
}

pub async fn analyze_traffic_impl(
    state: &RelayCoreState,
    host: Option<String>,
    path_contains: Option<String>,
    limit: Option<usize>,
    top_n: Option<usize>,
) -> TrafficAnalysis {
    let limit = limit.unwrap_or(500).clamp(1, 2000);
    let top_n = top_n.unwrap_or(10).clamp(1, 50);
    let summaries = state
        .ctx
        .flows
        .search_flows(FlowQuery {
            host,
            path_contains,
            limit: Some(limit),
            offset: Some(0),
            ..Default::default()
        })
        .await;
    analyze_flow_summaries(&summaries, top_n)
}

#[tauri::command]
pub async fn clear_captured_flows(state: State<'_, RelayCoreState>) -> Result<(u64, u64), String> {
    clear_captured_flows_impl(&state).await
}

pub async fn clear_captured_flows_impl(state: &RelayCoreState) -> Result<(u64, u64), String> {
    state.ctx.flows.clear_captured_flows().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use relay_core_api::flow::{
        Flow, HttpLayer, HttpRequest, Layer, NetworkInfo, TransportProtocol,
    };
    use relay_core_lib::InterceptionResult;
    use std::collections::HashMap;
    use url::Url;
    use uuid::Uuid;

    fn create_test_http_flow() -> Flow {
        Flow {
            id: Uuid::new_v4(),
            start_time: Utc::now(),
            end_time: None,
            close_reason: None,
            network: NetworkInfo {
                client_ip: "127.0.0.1".to_string(),
                client_port: 12345,
                server_ip: "1.1.1.1".to_string(),
                server_port: 80,
                server_host: None,
                protocol: TransportProtocol::TCP,
                tls: false,
                tls_version: None,
                sni: None,
                alpn: None,
            },
            layer: Layer::Http(HttpLayer {
                request: HttpRequest {
                    method: "GET".to_string(),
                    url: Url::parse("http://example.com/api").unwrap(),
                    version: "HTTP/1.1".to_string(),
                    headers: vec![("User-Agent".to_string(), "TestBot".to_string())],
                    body: None,
                    cookies: vec![],
                    query: vec![],
                    trailers: Vec::new(),
                },
                response: None,
                error: None,
            }),
            tags: vec![],
            meta: HashMap::new(),
            resilience_trace: None,
            rule_variables: std::collections::HashMap::new(),
            matched_rules: vec![],
            connection_id: None,
            parent_flow_id: None,
            protocol_stack: vec![],
        }
    }

    #[tokio::test]
    async fn test_get_flow_detail_impl_marks_intercepted_flag() {
        let state = crate::RelayCoreState::new_async().await;
        let flow = create_test_http_flow();
        let flow_id = flow.id.to_string();
        state.core.upsert_flow(Box::new(flow));
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        let (tx, _rx) = tokio::sync::oneshot::channel();
        let intercept_key = format!("{}:request_headers", flow_id);
        state
            .core
            .register_intercept(intercept_key.clone(), tx)
            .await;

        let detail = get_flow_detail_impl(&state, flow_id.clone())
            .await
            .expect("flow detail should exist");
        assert!(
            detail._rc.intercept.intercepted,
            "should be intercepted=true while pending"
        );

        state
            .core
            .resolve_intercept(intercept_key, InterceptionResult::Continue)
            .await
            .expect("resolve should succeed");

        let detail_after = get_flow_detail_impl(&state, flow_id)
            .await
            .expect("flow detail should still exist");
        assert!(
            !detail_after._rc.intercept.intercepted,
            "should be intercepted=false after resolve"
        );
    }

    #[tokio::test]
    async fn test_get_flow_detail_impl_returns_not_found() {
        let state = crate::RelayCoreState::new_async().await;
        let result = get_flow_detail_impl(&state, "missing-flow".to_string()).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_resume_flow_impl_returns_error_when_intercept_missing() {
        let state = crate::RelayCoreState::new_async().await;
        let result = resume_flow_impl(
            &state,
            "missing-flow:request".to_string(),
            "continue".to_string(),
            None,
        )
        .await;
        assert!(
            result.is_err(),
            "resume should fail when interception key does not exist"
        );
    }

    #[tokio::test]
    async fn test_resume_flow_impl_missing_flow_with_mods_falls_back_continue() {
        let state = crate::RelayCoreState::new_async().await;
        let intercept_key = "missing-flow:request".to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        state
            .core
            .register_intercept(intercept_key.clone(), tx)
            .await;

        let mods = Modification {
            method: Some("PATCH".to_string()),
            url: Some("http://example.com/new".to_string()),
            request_headers: None,
            request_body: Some("payload".to_string()),
            status_code: None,
            response_headers: None,
            response_body: None,
            message_content: None,
        };
        let result = resume_flow_impl(
            &state,
            intercept_key.clone(),
            "continue".to_string(),
            Some(mods),
        )
        .await;
        assert!(result.is_ok(), "registered intercept should be resolvable");

        let recv = rx.await.expect("should receive interception decision");
        assert!(
            matches!(recv, InterceptionResult::Continue),
            "when flow is absent, modifications should degrade to Continue"
        );
        assert!(
            !state.core.is_intercept_pending(intercept_key).await,
            "key should be cleared"
        );
    }

    #[tokio::test]
    async fn test_resume_flow_impl_drop_action_resolves_to_drop() {
        let state = crate::RelayCoreState::new_async().await;
        let intercept_key = "flow-drop-1:request".to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        state
            .core
            .register_intercept(intercept_key.clone(), tx)
            .await;

        let result = resume_flow_impl(
            &state,
            intercept_key.clone(),
            "drop".to_string(),
            Some(Modification {
                method: Some("PATCH".to_string()),
                url: Some("http://example.com/ignored".to_string()),
                request_headers: None,
                request_body: None,
                status_code: None,
                response_headers: None,
                response_body: None,
                message_content: None,
            }),
        )
        .await;
        assert!(result.is_ok(), "drop should resolve registered intercept");

        let recv = rx.await.expect("should receive interception decision");
        assert!(matches!(recv, InterceptionResult::Drop));
        assert!(
            !state.core.is_intercept_pending(intercept_key).await,
            "key should be cleared after drop"
        );
    }

    #[tokio::test]
    async fn test_resume_flow_impl_ws_missing_pending_message_falls_back_continue() {
        let state = crate::RelayCoreState::new_async().await;
        let intercept_key = "flow-ws-missing:ws_msg:msg-1".to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        state
            .core
            .register_intercept(intercept_key.clone(), tx)
            .await;

        let result = resume_flow_impl(
            &state,
            intercept_key.clone(),
            "continue".to_string(),
            Some(Modification {
                method: None,
                url: None,
                request_headers: None,
                request_body: None,
                status_code: None,
                response_headers: None,
                response_body: None,
                message_content: Some("new-content".to_string()),
            }),
        )
        .await;
        assert!(result.is_ok(), "registered ws intercept should resolve");

        let recv = rx.await.expect("should receive interception decision");
        assert!(
            matches!(recv, InterceptionResult::Continue),
            "without pending ws message, resume should degrade to Continue"
        );
        assert!(
            !state.core.is_intercept_pending(intercept_key).await,
            "key should be cleared"
        );
    }

    #[tokio::test]
    async fn test_resume_flow_impl_malformed_intercept_key_falls_back_continue() {
        let state = crate::RelayCoreState::new_async().await;
        let intercept_key = "flow-malformed-key".to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        state
            .core
            .register_intercept(intercept_key.clone(), tx)
            .await;

        let mods = Modification {
            method: Some("PATCH".to_string()),
            url: Some("http://example.com/new".to_string()),
            request_headers: None,
            request_body: Some("payload".to_string()),
            status_code: None,
            response_headers: None,
            response_body: None,
            message_content: None,
        };
        let result = resume_flow_impl(
            &state,
            intercept_key.clone(),
            "continue".to_string(),
            Some(mods),
        )
        .await;
        assert!(result.is_ok(), "registered intercept should be resolvable");

        let recv = rx.await.expect("should receive interception decision");
        assert!(
            matches!(recv, InterceptionResult::Continue),
            "malformed intercept key should degrade to Continue"
        );
        assert!(
            !state.core.is_intercept_pending(intercept_key).await,
            "key should be cleared"
        );
    }
}
