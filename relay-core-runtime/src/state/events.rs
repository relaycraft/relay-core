use crate::CoreState;
use relay_core_api::event::FlowEvent;
use relay_core_api::flow::{BodyData, Flow, FlowUpdate, Layer};
use relay_core_api::modification::FlowSummary;
use relay_core_api::policy::RedactionPolicy;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use tokio::sync::broadcast;

pub(crate) fn redact_flow_update(update: FlowUpdate, redaction: &RedactionPolicy) -> FlowUpdate {
    match update {
        FlowUpdate::Full(flow) => FlowUpdate::Full(Box::new(redact_flow(*flow, redaction))),
        FlowUpdate::WebSocketMessage {
            flow_id,
            mut message,
        } => {
            message.content = redact_body(message.content, redaction);
            FlowUpdate::WebSocketMessage { flow_id, message }
        }
        FlowUpdate::HttpBody {
            flow_id,
            direction,
            body,
            truncated,
        } => FlowUpdate::HttpBody {
            flow_id,
            direction,
            body: redact_body(body, redaction),
            truncated,
        },
        FlowUpdate::BodyBudgetExceeded { flow_id, direction } => {
            FlowUpdate::BodyBudgetExceeded { flow_id, direction }
        }
        // A stage names a moment, carries no content, and needs no screening.
        FlowUpdate::Stage { flow_id, stage, at } => FlowUpdate::Stage { flow_id, stage, at },
        // An event's `data` is a payload, so it follows the body rule rather than the header rule:
        // `event` and `id` are metadata (like a header name) and stay readable, which is what makes a
        // redacted capture still useful for "what happened, and what did it carry".
        FlowUpdate::SseEvent { flow_id, mut event } => {
            if redaction.enabled && redaction.redact_bodies {
                event.data = "[REDACTED]".to_string();
            }
            FlowUpdate::SseEvent { flow_id, event }
        }
        // `grpc-message` and friends are server-authored free text and can echo request content, so
        // they go through the same name-based screening as headers.
        FlowUpdate::StreamReset { flow_id, detail } => FlowUpdate::StreamReset { flow_id, detail },
        FlowUpdate::RequestTrailers { flow_id, trailers } => FlowUpdate::RequestTrailers {
            flow_id,
            trailers: redact_trailers(trailers, redaction),
        },
        FlowUpdate::ResponseTrailers { flow_id, trailers } => FlowUpdate::ResponseTrailers {
            flow_id,
            trailers: redact_trailers(trailers, redaction),
        },
    }
}

pub(crate) fn redact_flow(mut flow: Flow, redaction: &RedactionPolicy) -> Flow {
    if !redaction.enabled {
        return flow;
    }
    match &mut flow.layer {
        Layer::Http(http) => {
            redact_http_request(&mut http.request, redaction);
            if let Some(response) = &mut http.response {
                redact_headers(&mut response.headers, redaction);
                redact_headers(&mut response.trailers, redaction);
                response.body = response
                    .body
                    .take()
                    .map(|body| redact_body(body, redaction));
            }
        }
        Layer::WebSocket(ws) => {
            redact_http_request(&mut ws.handshake_request, redaction);
            redact_headers(&mut ws.handshake_response.headers, redaction);
            ws.handshake_response.body = ws
                .handshake_response
                .body
                .take()
                .map(|body| redact_body(body, redaction));
            for message in &mut ws.messages {
                message.content = redact_body(message.content.clone(), redaction);
            }
        }
        _ => {}
    }
    flow
}

pub(crate) fn redact_flow_summary(
    mut summary: FlowSummary,
    redaction: &RedactionPolicy,
) -> FlowSummary {
    if !redaction.enabled {
        return summary;
    }
    summary.url = redact_url_string(&summary.url, redaction);
    summary
}

fn redact_http_request(
    request: &mut relay_core_api::flow::HttpRequest,
    redaction: &RedactionPolicy,
) {
    redact_headers(&mut request.headers, redaction);
    redact_headers(&mut request.trailers, redaction);
    redact_query_pairs(&mut request.query, redaction);
    request.url = redact_url(&request.url, redaction);
    request.body = request.body.take().map(|body| redact_body(body, redaction));
}

/// Trailer values are free text (a gRPC `grpc-message` can echo request content), so they follow
/// the same name-based screening as headers.
fn redact_trailers(
    mut trailers: Vec<(String, String)>,
    redaction: &RedactionPolicy,
) -> Vec<(String, String)> {
    redact_headers(&mut trailers, redaction);
    trailers
}

fn redact_headers(headers: &mut [(String, String)], redaction: &RedactionPolicy) {
    if !redaction.enabled {
        return;
    }
    let sensitive = redaction_set(&redaction.sensitive_header_names);
    for (name, value) in headers.iter_mut() {
        if sensitive.contains(&name.to_ascii_lowercase()) {
            *value = "[REDACTED]".to_string();
        }
    }
}

fn redact_query_pairs(query: &mut [(String, String)], redaction: &RedactionPolicy) {
    if !redaction.enabled {
        return;
    }
    let sensitive = redaction_set(&redaction.sensitive_query_keys);
    for (name, value) in query.iter_mut() {
        if sensitive.contains(&name.to_ascii_lowercase()) {
            *value = "[REDACTED]".to_string();
        }
    }
}

fn redact_url(url: &url::Url, redaction: &RedactionPolicy) -> url::Url {
    if !redaction.enabled {
        return url.clone();
    }
    let sensitive = redaction_set(&redaction.sensitive_query_keys);
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| {
            let key = k.to_string();
            let value = if sensitive.contains(&key.to_ascii_lowercase()) {
                "[REDACTED]".to_string()
            } else {
                v.to_string()
            };
            (key, value)
        })
        .collect();
    let mut next = url.clone();
    if pairs.is_empty() {
        return next;
    }
    next.query_pairs_mut().clear();
    for (k, v) in pairs {
        next.query_pairs_mut().append_pair(&k, &v);
    }
    next
}

fn redact_url_string(input: &str, redaction: &RedactionPolicy) -> String {
    match url::Url::parse(input) {
        Ok(url) => redact_url(&url, redaction).to_string(),
        Err(_) => input.to_string(),
    }
}

fn redact_body(mut body: BodyData, redaction: &RedactionPolicy) -> BodyData {
    if redaction.enabled && redaction.redact_bodies {
        body.content = "[REDACTED]".to_string();
    }
    body
}

fn redaction_set(values: &[String]) -> HashSet<String> {
    values
        .iter()
        .map(|value| value.to_ascii_lowercase())
        .collect()
}

impl CoreState {
    /// 订阅 FlowUpdate 广播。调用者获得独立 Receiver，lag 时自动跳过过期消息。
    pub fn subscribe_flow_updates(&self) -> broadcast::Receiver<FlowUpdate> {
        self.events.flow_broadcast_tx.subscribe()
    }
    /// Subscribe to typed lifecycle events. Independent receiver per consumer; a lagging consumer
    /// skips ahead rather than stalling the producer.
    pub fn subscribe_flow_events(&self) -> broadcast::Receiver<FlowEvent> {
        self.events.flow_event_broadcast_tx.subscribe()
    }
    /// Publish one lifecycle event.
    ///
    /// Never blocks and never fails the caller: with no subscribers this is a no-op, which keeps a
    /// headless run from paying for a channel nobody reads.
    pub fn publish_flow_event(&self, event: FlowEvent) {
        // Keep the diagnostic copy before broadcasting: a consumer that asks later cannot subscribe
        // to the past, and this is the only place every evaluation passes through.
        if let FlowEvent::RuleEvaluated {
            flow_id,
            rule_id,
            stage,
            matched,
            duration_us,
            outcome,
            ..
        } = &event
            && let Ok(mut traces) = self.rules.rule_traces.lock()
        {
            traces.record(
                *flow_id,
                relay_core_api::rule::RuleExecutionEvent {
                    rule_id: rule_id.clone(),
                    stage: stage.clone(),
                    matched: *matched,
                    duration_us: *duration_us,
                    outcome: outcome.clone(),
                },
            );
        }
        let _ = self.events.flow_event_broadcast_tx.send(event);
    }
    pub fn record_flow_events_lagged(&self, skipped: u64) {
        self.events
            .flow_events_lagged_total
            .fetch_add(skipped as usize, Ordering::Relaxed);
    }
    pub fn redact_flow_update_for_output(&self, update: FlowUpdate) -> FlowUpdate {
        let redaction = self.current_redaction_policy();
        redact_flow_update(update, &redaction)
    }
}
