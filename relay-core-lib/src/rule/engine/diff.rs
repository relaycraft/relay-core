//! Dry-run rule simulation and before/after mutation diff (roadmap §18).
//!
//! Evaluates a [`RuleEngine`] against a cloned captured [`Flow`] without mutating the stored flow
//! or sending any wire traffic, then produces a structured before/after diff of HTTP request,
//! response, headers, bodies, tags, and per-rule evaluations.

use crate::rule::engine::RuleEngine;
use crate::rule::model::{RuleExecutionEvent, RuleStage, RuleTraceSummary};
use relay_core_api::flow::{BodyData, Flow, Layer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const MAX_BODY_PREVIEW_CHARS: usize = 2048;

/// One header whose value changed between before and after simulation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderChange {
    pub name: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

/// Before/after diff for one rule's mutations at a specific stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRuleMutation {
    pub rule_id: String,
    pub stage: RuleStage,
    pub fields: Vec<String>,
}

/// Diff of an HTTP request before and after rule evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HttpRequestDiff {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method_changed: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_changed: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers_added: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers_removed: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers_changed: Vec<HeaderChange>,
    pub body_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_before_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_after_preview: Option<String>,
}

impl HttpRequestDiff {
    pub fn has_changes(&self) -> bool {
        self.method_changed.is_some()
            || self.url_changed.is_some()
            || !self.headers_added.is_empty()
            || !self.headers_removed.is_empty()
            || !self.headers_changed.is_empty()
            || self.body_changed
    }
}

/// Diff of an HTTP response before and after rule evaluation (including synthesized mocks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HttpResponseDiff {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_changed: Option<(Option<u16>, Option<u16>)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers_added: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers_removed: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers_changed: Vec<HeaderChange>,
    pub body_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_before_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_after_preview: Option<String>,
}

impl HttpResponseDiff {
    pub fn has_changes(&self) -> bool {
        self.status_changed.is_some()
            || !self.headers_added.is_empty()
            || !self.headers_removed.is_empty()
            || !self.headers_changed.is_empty()
            || self.body_changed
    }
}

/// Complete before/after mutation diff for a dry-run rule simulation against one flow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowMutationDiff {
    pub flow_id: String,
    pub dry_run: bool,
    pub has_changes: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_rules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evaluations: Vec<RuleExecutionEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mutations: Vec<StageRuleMutation>,
    pub terminated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminated_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<HttpRequestDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<HttpResponseDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags_removed: Vec<String>,
}

/// Evaluate `engine` against a clone of `flow` across HTTP lifecycle stages and compute a
/// structured before/after mutation diff.
///
/// The original `flow` is never mutated. When a request-stage rule terminates the exchange (e.g.
/// `MockResponse` or `Drop`), response-stage rules are skipped — matching the live proxy pipeline.
pub async fn simulate_rules_on_flow(engine: &RuleEngine, flow: &Flow) -> FlowMutationDiff {
    let mut simulated = flow.clone();
    let mut evaluations = Vec::new();
    let mut mutations = Vec::new();
    let mut matched_rules = Vec::new();
    let mut terminated = false;
    let mut terminated_by = None;
    let mut termination_reason = None;

    let stages = match &simulated.layer {
        Layer::Http(_) => vec![
            RuleStage::RequestHeaders,
            RuleStage::RequestBody,
            RuleStage::ResponseHeaders,
            RuleStage::ResponseBody,
        ],
        Layer::WebSocket(_) => vec![
            RuleStage::RequestHeaders,
            RuleStage::ResponseHeaders,
            RuleStage::WebSocketMessage,
        ],
        _ => vec![RuleStage::Connect],
    };

    for stage in stages {
        // Response stages only run when the flow has a response to evaluate.
        if matches!(stage, RuleStage::ResponseHeaders | RuleStage::ResponseBody)
            && matches!(&simulated.layer, Layer::Http(h) if h.response.is_none())
        {
            continue;
        }

        let ctx = engine.execute(stage.clone(), &mut simulated).await;

        for event in &ctx.trace {
            if event.matched && !matched_rules.contains(&event.rule_id) {
                matched_rules.push(event.rule_id.clone());
            }
        }
        evaluations.extend(ctx.trace);

        for m in ctx.mutations {
            mutations.push(StageRuleMutation {
                rule_id: m.rule_id,
                stage: stage.clone(),
                fields: m.fields,
            });
        }

        if let RuleTraceSummary::Terminated { rule_id, reason } = ctx.summary {
            terminated = true;
            terminated_by = Some(rule_id);
            termination_reason = Some(format!("{reason:?}"));
            break;
        }
    }

    let (request_diff, response_diff) = match (&flow.layer, &simulated.layer) {
        (Layer::Http(before), Layer::Http(after)) => {
            let req = diff_request(&before.request, &after.request);
            let resp = diff_response(before.response.as_ref(), after.response.as_ref());
            (Some(req), Some(resp))
        }
        _ => (None, None),
    };

    let before_tags: BTreeSet<&str> = flow.tags.iter().map(String::as_str).collect();
    let after_tags: BTreeSet<&str> = simulated.tags.iter().map(String::as_str).collect();
    let tags_added: Vec<String> = after_tags
        .difference(&before_tags)
        .map(|s| (*s).to_string())
        .collect();
    let tags_removed: Vec<String> = before_tags
        .difference(&after_tags)
        .map(|s| (*s).to_string())
        .collect();

    let has_changes = terminated
        || !tags_added.is_empty()
        || !tags_removed.is_empty()
        || request_diff
            .as_ref()
            .is_some_and(HttpRequestDiff::has_changes)
        || response_diff
            .as_ref()
            .is_some_and(HttpResponseDiff::has_changes);

    FlowMutationDiff {
        flow_id: flow.id.to_string(),
        dry_run: true,
        has_changes,
        matched_rules,
        evaluations,
        mutations,
        terminated,
        terminated_by,
        termination_reason,
        request: request_diff,
        response: response_diff,
        tags_added,
        tags_removed,
    }
}

fn diff_request(
    before: &relay_core_api::flow::HttpRequest,
    after: &relay_core_api::flow::HttpRequest,
) -> HttpRequestDiff {
    let method_changed = if before.method != after.method {
        Some((before.method.clone(), after.method.clone()))
    } else {
        None
    };
    let url_changed = if before.url != after.url {
        Some((before.url.to_string(), after.url.to_string()))
    } else {
        None
    };
    let header_diff = diff_headers(&before.headers, &after.headers);
    let body_changed = before.body != after.body;
    let (body_before_preview, body_after_preview) = if body_changed {
        (
            before.body.as_ref().map(body_preview),
            after.body.as_ref().map(body_preview),
        )
    } else {
        (None, None)
    };

    HttpRequestDiff {
        method_changed,
        url_changed,
        headers_added: header_diff.added,
        headers_removed: header_diff.removed,
        headers_changed: header_diff.changed,
        body_changed,
        body_before_preview,
        body_after_preview,
    }
}

fn diff_response(
    before: Option<&relay_core_api::flow::HttpResponse>,
    after: Option<&relay_core_api::flow::HttpResponse>,
) -> HttpResponseDiff {
    let before_status = before.map(|r| r.status);
    let after_status = after.map(|r| r.status);
    let status_changed = if before_status != after_status {
        Some((before_status, after_status))
    } else {
        None
    };

    let empty_headers: Vec<(String, String)> = Vec::new();
    let before_headers = before.map(|r| &r.headers).unwrap_or(&empty_headers);
    let after_headers = after.map(|r| &r.headers).unwrap_or(&empty_headers);
    let header_diff = diff_headers(before_headers, after_headers);

    let before_body = before.and_then(|r| r.body.as_ref());
    let after_body = after.and_then(|r| r.body.as_ref());
    let body_changed = before_body != after_body;
    let (body_before_preview, body_after_preview) = if body_changed {
        (before_body.map(body_preview), after_body.map(body_preview))
    } else {
        (None, None)
    };

    HttpResponseDiff {
        status_changed,
        headers_added: header_diff.added,
        headers_removed: header_diff.removed,
        headers_changed: header_diff.changed,
        body_changed,
        body_before_preview,
        body_after_preview,
    }
}

struct HeaderDiff {
    added: Vec<(String, String)>,
    removed: Vec<(String, String)>,
    changed: Vec<HeaderChange>,
}

fn diff_headers(before: &[(String, String)], after: &[(String, String)]) -> HeaderDiff {
    use std::collections::BTreeMap;

    let mut before_map: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for (k, v) in before {
        let key = k.to_ascii_lowercase();
        before_map
            .entry(key)
            .or_insert_with(|| (k.clone(), Vec::new()))
            .1
            .push(v.clone());
    }

    let mut after_map: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for (k, v) in after {
        let key = k.to_ascii_lowercase();
        after_map
            .entry(key)
            .or_insert_with(|| (k.clone(), Vec::new()))
            .1
            .push(v.clone());
    }

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();

    for (key, (orig_name, after_vals)) in &after_map {
        match before_map.get(key) {
            None => {
                for v in after_vals {
                    added.push((orig_name.clone(), v.clone()));
                }
            }
            Some((_, before_vals)) if before_vals != after_vals => {
                changed.push(HeaderChange {
                    name: orig_name.clone(),
                    before: before_vals.clone(),
                    after: after_vals.clone(),
                });
            }
            _ => {}
        }
    }

    for (key, (orig_name, before_vals)) in &before_map {
        if !after_map.contains_key(key) {
            for v in before_vals {
                removed.push((orig_name.clone(), v.clone()));
            }
        }
    }

    HeaderDiff {
        added,
        removed,
        changed,
    }
}

fn body_preview(body: &BodyData) -> String {
    let mut chars = body.content.chars();
    let prefix: String = chars.by_ref().take(MAX_BODY_PREVIEW_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}...[truncated]")
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::model::{Action, BodySource, Filter, Rule, RuleTermination, StringMatcher};
    use chrono::Utc;
    use relay_core_api::flow::{
        HttpLayer, HttpRequest, HttpResponse, NetworkInfo, ResponseTiming, TransportProtocol,
    };
    use std::collections::HashMap;
    use url::Url;
    use uuid::Uuid;

    fn sample_flow() -> Flow {
        Flow {
            id: Uuid::new_v4(),
            start_time: Utc::now(),
            end_time: Some(Utc::now()),
            network: NetworkInfo {
                client_ip: "127.0.0.1".to_string(),
                client_port: 50000,
                server_ip: "127.0.0.1".to_string(),
                server_port: 8080,
                server_host: Some("api.example.com".to_string()),
                protocol: TransportProtocol::TCP,
                tls: false,
                sni: None,
                tls_version: None,
                alpn: None,
            },
            layer: Layer::Http(HttpLayer {
                request: HttpRequest {
                    method: "POST".to_string(),
                    url: Url::parse("http://api.example.com/v1/items").unwrap(),
                    version: "HTTP/1.1".to_string(),
                    headers: vec![
                        ("Host".to_string(), "api.example.com".to_string()),
                        ("X-Old".to_string(), "v1".to_string()),
                    ],
                    trailers: Vec::new(),
                    cookies: Vec::new(),
                    query: Vec::new(),
                    body: Some(BodyData {
                        encoding: "utf-8".to_string(),
                        content: r#"{"name":"old"}"#.to_string(),
                        size: 14,
                        grpc: None,
                    }),
                },
                response: Some(HttpResponse {
                    status: 200,
                    status_text: "OK".to_string(),
                    version: "HTTP/1.1".to_string(),
                    headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                    trailers: Vec::new(),
                    cookies: Vec::new(),
                    body: Some(BodyData {
                        encoding: "utf-8".to_string(),
                        content: r#"{"ok":true}"#.to_string(),
                        size: 11,
                        grpc: None,
                    }),
                    timing: ResponseTiming {
                        time_to_first_byte: None,
                        time_to_last_byte: None,
                        connect_time_ms: None,
                        ssl_time_ms: None,
                    },
                    sse_events: Vec::new(),
                    upstream_certificates: Vec::new(),
                }),
                error: None,
            }),
            tags: Vec::new(),
            meta: HashMap::new(),
            resilience_trace: None,
            rule_variables: HashMap::new(),
            matched_rules: Vec::new(),
            close_reason: None,
            connection_id: None,
            parent_flow_id: None,
            protocol_stack: Vec::new(),
        }
    }

    #[tokio::test]
    async fn simulates_request_and_response_mutations_without_mutating_original() {
        let rules = vec![
            Rule {
                id: "req-mutate".to_string(),
                name: "mutate request".to_string(),
                active: true,
                stage: RuleStage::RequestHeaders,
                priority: 100,
                termination: RuleTermination::Continue,
                filter: Filter::Host(StringMatcher::Exact("api.example.com".to_string())),
                actions: vec![
                    Action::AddRequestHeader {
                        name: "X-Injected".to_string(),
                        value: "yes".to_string(),
                    },
                    Action::DeleteRequestHeader {
                        name: "X-Old".to_string(),
                    },
                ],
                constraints: None,
            },
            Rule {
                id: "resp-mutate".to_string(),
                name: "mutate response".to_string(),
                active: true,
                stage: RuleStage::ResponseHeaders,
                priority: 100,
                termination: RuleTermination::Continue,
                filter: Filter::All,
                actions: vec![
                    Action::SetResponseStatus { status: 201 },
                    Action::SetResponseBody {
                        body: BodySource::Text(r#"{"ok":false}"#.to_string()),
                    },
                ],
                constraints: None,
            },
        ];

        let engine = RuleEngine::new(rules, vec![], None, None);
        let original = sample_flow();
        let diff = simulate_rules_on_flow(&engine, &original).await;

        assert!(diff.dry_run);
        assert!(diff.has_changes);
        assert!(!diff.terminated);
        assert_eq!(diff.matched_rules, vec!["req-mutate", "resp-mutate"]);

        let req = diff.request.expect("request diff");
        assert_eq!(
            req.headers_added,
            vec![("X-Injected".to_string(), "yes".to_string())]
        );
        assert_eq!(
            req.headers_removed,
            vec![("X-Old".to_string(), "v1".to_string())]
        );

        let resp = diff.response.expect("response diff");
        assert_eq!(resp.status_changed, Some((Some(200), Some(201))));
        assert!(resp.body_changed);
        assert_eq!(resp.body_before_preview.as_deref(), Some(r#"{"ok":true}"#));
        assert_eq!(resp.body_after_preview.as_deref(), Some(r#"{"ok":false}"#));

        // Original flow remains untouched.
        if let Layer::Http(http) = &original.layer {
            assert_eq!(http.response.as_ref().unwrap().status, 200);
            assert!(http.request.headers.iter().any(|(k, _)| k == "X-Old"));
        }
    }

    #[tokio::test]
    async fn mock_response_stops_before_response_stage() {
        let mut mock_headers = HashMap::new();
        mock_headers.insert("X-Mock".to_string(), "true".to_string());
        let rules = vec![
            Rule {
                id: "mock-it".to_string(),
                name: "mock".to_string(),
                active: true,
                stage: RuleStage::RequestHeaders,
                priority: 100,
                termination: RuleTermination::Stop,
                filter: Filter::All,
                actions: vec![Action::MockResponse {
                    status: 503,
                    headers: mock_headers,
                    body: Some(BodySource::Text("maintenance".to_string())),
                }],
                constraints: None,
            },
            Rule {
                id: "should-not-run".to_string(),
                name: "resp rule".to_string(),
                active: true,
                stage: RuleStage::ResponseHeaders,
                priority: 100,
                termination: RuleTermination::Continue,
                filter: Filter::All,
                actions: vec![Action::SetResponseStatus { status: 418 }],
                constraints: None,
            },
        ];

        let engine = RuleEngine::new(rules, vec![], None, None);
        let original = sample_flow();
        let diff = simulate_rules_on_flow(&engine, &original).await;

        assert!(diff.terminated);
        assert_eq!(diff.terminated_by.as_deref(), Some("mock-it"));
        assert_eq!(diff.matched_rules, vec!["mock-it"]);
        let resp = diff.response.expect("response diff");
        assert_eq!(resp.status_changed, Some((Some(200), Some(503))));
        assert_eq!(resp.body_after_preview.as_deref(), Some("maintenance"));
    }
}
