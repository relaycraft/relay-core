use super::*;
use crate::rule::{InterceptRule, InterceptRuleConfig, MockResponseRuleConfig};
use crate::state::retention::should_redact_history;
use chrono::Utc;
use relay_core_api::flow::{
    BodyData, Flow, FlowUpdate, HttpLayer, HttpRequest, HttpResponse, Layer, NetworkInfo,
    ResponseTiming, TransportProtocol,
};
use relay_core_api::modification::FlowQuery;
use relay_core_lib::rule::Rule;
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::oneshot;
use tokio::time::{Duration, sleep};
use url::Url;
use uuid::Uuid;

static TEST_DB_COUNTER: AtomicU64 = AtomicU64::new(0);

fn sqlite_url() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock drift")
        .as_nanos();
    let pid = std::process::id();
    let seq = TEST_DB_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_dir = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("test-dbs");
    std::fs::create_dir_all(&db_dir).expect("create test db dir");
    let db_path = db_dir.join(format!(
        "relay-core-runtime-test-{}-{}-{}.db",
        pid, nanos, seq
    ));
    format!("sqlite://{}?mode=rwc", db_path.display())
}

#[tokio::test]
async fn the_capture_exclude_follows_the_listening_proxy_port() {
    let state = CoreState::new(None).await;
    state.policy_tx.send_modify(|policy| {
        policy.capture_exclude = vec!["127.0.0.1:8082".to_string(), "localhost:8082".to_string()];
    });

    state.set_listening_proxy_port(Some(18080));
    let listening = state.policy_snapshot().capture_exclude;
    assert!(listening.iter().any(|entry| entry == "127.0.0.1:18080"));
    assert!(listening.iter().any(|entry| entry == "localhost:18080"));
    assert!(listening.iter().all(|entry| entry != "127.0.0.1:8080"));
    assert!(listening.iter().any(|entry| entry == "127.0.0.1:8082"));

    state.set_listening_proxy_port(None);
    let stopped = state.policy_snapshot().capture_exclude;
    assert!(stopped.iter().all(|entry| !entry.ends_with(":18080")));
    assert!(stopped.iter().any(|entry| entry == "127.0.0.1:8082"));
}

async fn wait_for_audit_rows(store: &relay_core_storage::store::Store) -> i64 {
    for _ in 0..50 {
        if let Ok(count) = store.count_audit_events().await
            && count > 0
        {
            return count;
        }
        sleep(Duration::from_millis(20)).await;
    }
    0
}

fn sample_http_flow(host: &str, path: &str, method: &str, status: u16, ts: i64) -> Flow {
    let start_time =
        chrono::DateTime::<Utc>::from_timestamp_millis(ts).expect("timestamp should be valid");
    let request_url = Url::parse(&format!("http://{}{}", host, path)).expect("url should parse");
    Flow {
        id: Uuid::new_v4(),
        start_time,
        end_time: Some(start_time),
        close_reason: None,
        network: NetworkInfo {
            client_ip: "127.0.0.1".to_string(),
            client_port: 12000,
            server_ip: "127.0.0.1".to_string(),
            server_port: 8080,
            server_host: None,
            protocol: TransportProtocol::TCP,
            tls: false,
            tls_version: None,
            sni: None,
            alpn: None,
        },
        layer: Layer::Http(HttpLayer {
            request: HttpRequest {
                method: method.to_string(),
                url: request_url,
                version: "HTTP/1.1".to_string(),
                headers: vec![],
                cookies: vec![],
                query: vec![],
                body: None,
                trailers: Vec::new(),
            },
            response: Some(HttpResponse {
                status,
                status_text: "OK".to_string(),
                version: "HTTP/1.1".to_string(),
                headers: vec![],
                cookies: vec![],
                body: None,
                trailers: vec![],
                timing: ResponseTiming {
                    time_to_first_byte: None,
                    time_to_last_byte: None,
                    connect_time_ms: None,
                    ssl_time_ms: None,
                },
                sse_events: vec![],
                upstream_certificates: Vec::new(),
            }),
            error: None,
        }),
        tags: vec![],
        meta: std::collections::HashMap::new(),
        resilience_trace: None,
        rule_variables: std::collections::HashMap::new(),
        matched_rules: vec![],
        connection_id: None,
        parent_flow_id: None,
        protocol_stack: vec![],
    }
}

fn sample_sensitive_http_flow(ts: i64) -> Flow {
    let start_time =
        chrono::DateTime::<Utc>::from_timestamp_millis(ts).expect("timestamp should be valid");
    let request_url =
        Url::parse("http://api.example.com/private?token=abc123&ok=1").expect("url should parse");
    Flow {
        id: Uuid::new_v4(),
        start_time,
        end_time: Some(start_time),
        close_reason: None,
        network: NetworkInfo {
            client_ip: "127.0.0.1".to_string(),
            client_port: 12000,
            server_ip: "127.0.0.1".to_string(),
            server_port: 8080,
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
                url: request_url,
                version: "HTTP/1.1".to_string(),
                headers: vec![
                    (
                        "Authorization".to_string(),
                        "Bearer secret-token".to_string(),
                    ),
                    ("X-Normal".to_string(), "visible".to_string()),
                ],
                cookies: vec![],
                query: vec![
                    ("token".to_string(), "abc123".to_string()),
                    ("ok".to_string(), "1".to_string()),
                ],
                body: Some(BodyData {
                    encoding: "utf-8".to_string(),
                    content: "secret request body".to_string(),
                    size: 19,
                    grpc: None,
                }),
                trailers: Vec::new(),
            },
            response: Some(HttpResponse {
                status: 200,
                status_text: "OK".to_string(),
                version: "HTTP/1.1".to_string(),
                headers: vec![
                    ("Set-Cookie".to_string(), "session=abcd".to_string()),
                    ("X-Response".to_string(), "visible".to_string()),
                ],
                cookies: vec![],
                body: Some(BodyData {
                    encoding: "utf-8".to_string(),
                    content: "secret response body".to_string(),
                    size: 20,
                    grpc: None,
                }),
                trailers: vec![],
                timing: ResponseTiming {
                    time_to_first_byte: None,
                    time_to_last_byte: None,
                    connect_time_ms: None,
                    ssl_time_ms: None,
                },
                sse_events: vec![],
                upstream_certificates: Vec::new(),
            }),
            error: None,
        }),
        tags: vec![],
        meta: std::collections::HashMap::new(),
        resilience_trace: None,
        rule_variables: std::collections::HashMap::new(),
        matched_rules: vec![],
        connection_id: None,
        parent_flow_id: None,
        protocol_stack: vec![],
    }
}

#[tokio::test]
async fn set_rules_from_records_audit_event() {
    let state = CoreState::new(None).await;

    state
        .set_rules_from(
            AuditActor::Http,
            "rule.upsert",
            "rule-1".to_string(),
            json!({ "route": "/api/v1/rules" }),
            Vec::new(),
        )
        .await
        .expect("set rules should succeed");

    let events = state.recent_audit_events();
    let event = events.last().expect("audit event should exist");
    assert_eq!(event.actor, AuditActor::Http);
    assert_eq!(event.kind, AuditEventKind::RuleChanged);
    assert_eq!(event.outcome, AuditOutcome::Success);
    assert_eq!(event.target, "rule-1");
    assert_eq!(event.details["operation"], "rule.upsert");
    assert_eq!(event.details["details"]["route"], "/api/v1/rules");
}

#[tokio::test]
async fn upsert_rule_from_replaces_existing_rule_and_records_audit_event() {
    let state = CoreState::new(None).await;

    state
        .upsert_rule_from(
            AuditActor::Probe,
            "rule.upsert",
            "rule-1".to_string(),
            json!({ "tool": "set_rule" }),
            Rule {
                id: "rule-1".to_string(),
                name: "first".to_string(),
                active: true,
                stage: relay_core_lib::rule::RuleStage::RequestHeaders,
                priority: 1,
                termination: relay_core_lib::rule::RuleTermination::Continue,
                filter: relay_core_lib::rule::Filter::Url(
                    relay_core_lib::rule::StringMatcher::Contains("a".to_string()),
                ),
                actions: vec![],
                constraints: None,
            },
        )
        .await
        .expect("initial upsert should succeed");

    state
        .upsert_rule_from(
            AuditActor::Probe,
            "rule.upsert",
            "rule-1".to_string(),
            json!({ "tool": "set_rule" }),
            Rule {
                id: "rule-1".to_string(),
                name: "second".to_string(),
                active: true,
                stage: relay_core_lib::rule::RuleStage::RequestHeaders,
                priority: 2,
                termination: relay_core_lib::rule::RuleTermination::Continue,
                filter: relay_core_lib::rule::Filter::Url(
                    relay_core_lib::rule::StringMatcher::Contains("b".to_string()),
                ),
                actions: vec![],
                constraints: None,
            },
        )
        .await
        .expect("replacement upsert should succeed");

    let rules = state.get_rules().await;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].name, "second");
    let event = state
        .recent_audit_events()
        .last()
        .cloned()
        .expect("audit event");
    assert_eq!(event.details["operation"], "rule.upsert");
    assert_eq!(event.details["details"]["tool"], "set_rule");
}

#[tokio::test]
async fn delete_rule_from_returns_false_when_rule_missing() {
    let state = CoreState::new(None).await;

    let deleted = state
        .delete_rule_from(
            AuditActor::Http,
            "rule.delete",
            "missing".to_string(),
            json!({ "route": "/api/v1/rules/{id}" }),
            "missing",
        )
        .await
        .expect("delete should not fail");

    assert!(!deleted);
    assert!(state.recent_audit_events().is_empty());
}

#[tokio::test]
async fn create_mock_response_rule_from_adds_rule_and_records_audit_event() {
    let state = CoreState::new(None).await;

    let rule_id = state
        .create_mock_response_rule_from(
            AuditActor::Http,
            "api-mock-1".to_string(),
            json!({ "route": "/api/v1/mock", "status": 201 }),
            MockResponseRuleConfig {
                rule_id: "api-mock-1".to_string(),
                url_pattern: "example.com".to_string(),
                name: "api-mock:example.com".to_string(),
                status: 201,
                content_type: "application/json".to_string(),
                body: "{\"ok\":true}".to_string(),
            },
        )
        .await
        .expect("mock rule should be created");

    assert_eq!(rule_id, "api-mock-1");
    let rules = state.get_rules().await;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, "api-mock-1");
    let event = state
        .recent_audit_events()
        .last()
        .cloned()
        .expect("audit event");
    assert_eq!(event.details["operation"], "rule.mock_create");
    assert_eq!(event.details["details"]["route"], "/api/v1/mock");
}

#[tokio::test]
async fn create_intercept_rule_from_adds_stop_rule_and_records_audit_event() {
    let state = CoreState::new(None).await;

    let rule_id = state
        .create_intercept_rule_from(
            AuditActor::Http,
            "intercept-1".to_string(),
            json!({ "route": "/api/v1/intercepts", "phase": "request" }),
            InterceptRuleConfig {
                rule_id: "intercept-1".to_string(),
                active: true,
                url_pattern: "example.com".to_string(),
                method: None,
                phase: "request".to_string(),
                name: "api-intercept:example.com".to_string(),
                priority: 100,
                termination: relay_core_lib::rule::RuleTermination::Stop,
            },
        )
        .await
        .expect("intercept rule should be created");

    assert_eq!(rule_id, "intercept-1");
    let rules = state.get_rules().await;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, "intercept-1");
    assert_eq!(rules[0].name, "api-intercept:example.com");
    let event = state
        .recent_audit_events()
        .last()
        .cloned()
        .expect("audit event");
    assert_eq!(event.details["operation"], "rule.intercept_create");
    assert_eq!(event.details["details"]["route"], "/api/v1/intercepts");
}

#[tokio::test]
async fn upsert_legacy_intercept_rule_from_replaces_existing_family() {
    let state = CoreState::new(None).await;

    state
        .upsert_legacy_intercept_rule_from(
            AuditActor::Tauri,
            "legacy-1".to_string(),
            json!({ "command": "set_intercept_rule" }),
            InterceptRule {
                id: "legacy-1".to_string(),
                active: true,
                url_pattern: "example.com".to_string(),
                method: None,
                phase: "both".to_string(),
            },
        )
        .await
        .expect("initial family upsert should succeed");
    assert_eq!(state.get_rules().await.len(), 2);

    state
        .upsert_legacy_intercept_rule_from(
            AuditActor::Tauri,
            "legacy-1".to_string(),
            json!({ "command": "set_intercept_rule" }),
            InterceptRule {
                id: "legacy-1".to_string(),
                active: true,
                url_pattern: "example.org".to_string(),
                method: Some("POST".to_string()),
                phase: "request".to_string(),
            },
        )
        .await
        .expect("replacement family upsert should succeed");

    let rules = state.get_rules().await;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, "legacy-1");
    let event = state
        .recent_audit_events()
        .last()
        .cloned()
        .expect("audit event");
    assert_eq!(event.details["operation"], "rule.intercept_legacy_upsert");
    assert_eq!(event.details["details"]["command"], "set_intercept_rule");
}

#[tokio::test]
async fn resolve_intercept_failure_records_failed_audit_event() {
    let state = CoreState::new(None).await;

    let result = state
        .resolve_intercept_with_modifications_from(
            AuditActor::Probe,
            "missing-flow:request".to_string(),
            "drop",
            None,
        )
        .await;

    assert!(result.is_err());
    let events = state.recent_audit_events();
    let event = events.last().expect("audit event should exist");
    assert_eq!(event.actor, AuditActor::Probe);
    assert_eq!(event.kind, AuditEventKind::InterceptResolved);
    assert_eq!(event.outcome, AuditOutcome::Failed);
    assert_eq!(event.details["action"], "drop");
    assert!(
        event.details["error"]
            .as_str()
            .unwrap_or_default()
            .contains("Interception not found")
    );
}

#[tokio::test]
async fn lifecycle_prepare_start_and_stop_updates_snapshot() {
    let state = CoreState::new(None).await;
    let (shutdown_tx, shutdown_rx) = oneshot::channel();

    state
        .prepare_start(8080, shutdown_tx)
        .expect("prepare start should succeed");
    let lifecycle = state.lifecycle();
    assert_eq!(lifecycle.phase, RuntimeLifecyclePhase::Starting);
    assert_eq!(lifecycle.port, Some(8080));
    assert!(lifecycle.started_at_ms.is_none());
    assert!(lifecycle.last_error.is_none());

    assert_eq!(
        state.stop_proxy().expect("stop should succeed"),
        ProxyStopResult::Stopping
    );
    let lifecycle = state.lifecycle();
    assert_eq!(lifecycle.phase, RuntimeLifecyclePhase::Stopping);
    assert_eq!(lifecycle.port, Some(8080));
    assert!(shutdown_rx.await.is_ok());
}

#[tokio::test]
async fn status_snapshot_derives_runtime_facing_fields() {
    let state = CoreState::new(None).await;
    let (shutdown_tx, _shutdown_rx) = oneshot::channel();
    state
        .prepare_start(8080, shutdown_tx)
        .expect("prepare start should succeed");

    let status = state.status_snapshot();
    assert_eq!(status.phase, RuntimeLifecyclePhase::Starting);
    assert!(status.running);
    assert_eq!(status.port, Some(8080));
    assert!(status.uptime.is_none());
    assert!(status.last_error.is_none());
}

#[tokio::test]
async fn status_report_combines_status_and_metrics() {
    let state = CoreState::new(None).await;
    let report = state.status_report().await;

    assert_eq!(report.status.phase, RuntimeLifecyclePhase::Created);
    assert!(!report.status.running);
    assert_eq!(report.metrics.intercepts_pending, 0);
    assert_eq!(report.metrics.ws_pending_messages, 0);
    assert_eq!(report.metrics.oldest_intercept_age_ms, None);
    assert_eq!(report.metrics.oldest_ws_message_age_ms, None);
    assert_eq!(report.metrics.audit_events_total, 0);
    assert_eq!(report.metrics.audit_events_failed, 0);
    assert_eq!(report.metrics.flow_events_lagged_total, 0);
    assert_eq!(report.metrics.audit_events_lagged_total, 0);
}

#[test]
fn proxy_config_new_and_transport_setters_preserve_values() {
    let config = ProxyConfig::new(
        8080,
        std::path::PathBuf::from("/tmp/ca_cert.pem"),
        std::path::PathBuf::from("/tmp/ca_key.pem"),
    )
    .with_transparent(true)
    .with_udp_tproxy_port(Some(15000));

    assert_eq!(config.port, 8080);
    assert_eq!(
        config.ca_cert_path,
        std::path::PathBuf::from("/tmp/ca_cert.pem")
    );
    assert_eq!(
        config.ca_key_path,
        std::path::PathBuf::from("/tmp/ca_key.pem")
    );
    assert!(config.transparent);
    assert_eq!(config.udp_tproxy_port, Some(15000));
}

#[test]
fn proxy_config_from_app_data_dir_creates_default_paths() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock drift")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("relaycraft-runtime-config-{}", unique));

    let config = ProxyConfig::from_app_data_dir(dir.clone(), 8899).expect("config should build");

    assert!(dir.exists());
    assert_eq!(config.port, 8899);
    assert_eq!(config.ca_cert_path, dir.join("ca_cert.pem"));
    assert_eq!(config.ca_key_path, dir.join("ca_key.pem"));
    assert!(!config.transparent);
    assert!(config.udp_tproxy_port.is_none());
}

#[tokio::test]
async fn intercept_snapshot_maps_pending_counts() {
    let state = CoreState::new(None).await;
    let snapshot = state.intercept_snapshot().await;

    assert_eq!(snapshot.pending_count, 0);
    assert_eq!(snapshot.ws_pending_count, 0);
}

#[tokio::test]
async fn audit_snapshot_returns_latest_events_in_order() {
    let state = CoreState::new(None).await;
    state.record_audit_event(AuditEvent::new(
        AuditActor::Runtime,
        AuditEventKind::RuleChanged,
        "first",
        AuditOutcome::Success,
        json!({ "index": 1 }),
    ));
    state.record_audit_event(AuditEvent::new(
        AuditActor::Http,
        AuditEventKind::PolicyUpdated,
        "second",
        AuditOutcome::Success,
        json!({ "index": 2 }),
    ));

    let snapshot = state.audit_snapshot(1);

    assert_eq!(snapshot.events.len(), 1);
    assert_eq!(snapshot.events[0].target, "second");
    assert_eq!(snapshot.events[0].details["index"], 2);
}

/// Persistence is asynchronous, so an event recorded a moment ago may not be in the store yet.
/// A query that reads only the store therefore answers "nothing happened" to the caller that
/// just caused it — which is exactly what a fresh lifecycle change looks like.
#[tokio::test]
async fn a_persisted_state_still_reports_an_event_recorded_a_moment_ago() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("audit.db").display()
    );
    let state = CoreState::new(Some(db)).await;
    assert!(state.store.is_some(), "this test needs the store path");

    state.record_audit_event(AuditEvent::new(
        AuditActor::Cli,
        AuditEventKind::ProxyLifecycleChanged,
        "proxy:8080",
        AuditOutcome::Success,
        json!({ "change": "started", "requested_by": "cli:relay start" }),
    ));

    let snapshot = state
        .query_audit_snapshot(CoreAuditQuery {
            kind: Some(AuditEventKind::ProxyLifecycleChanged),
            limit: 1,
            ..Default::default()
        })
        .await;

    assert_eq!(
        snapshot.events.len(),
        1,
        "the event must be visible immediately"
    );
    assert_eq!(snapshot.events[0].details["change"], "started");
    assert_eq!(
        snapshot.events[0].details["requested_by"],
        "cli:relay start"
    );
}

#[tokio::test]
async fn query_audit_snapshot_filters_in_memory_events() {
    let state = CoreState::new(None).await;
    state.record_audit_event(AuditEvent::new(
        AuditActor::Http,
        AuditEventKind::RuleChanged,
        "rule-1",
        AuditOutcome::Success,
        json!({ "idx": 1 }),
    ));
    state.record_audit_event(AuditEvent::new(
        AuditActor::Probe,
        AuditEventKind::PolicyUpdated,
        "policy",
        AuditOutcome::Failed,
        json!({ "idx": 2 }),
    ));

    let snapshot = state
        .query_audit_snapshot(CoreAuditQuery {
            actor: Some(AuditActor::Probe),
            kind: Some(AuditEventKind::PolicyUpdated),
            outcome: Some(AuditOutcome::Failed),
            limit: 10,
            ..Default::default()
        })
        .await;

    assert_eq!(snapshot.events.len(), 1);
    assert_eq!(snapshot.events[0].actor, AuditActor::Probe);
    assert_eq!(snapshot.events[0].kind, AuditEventKind::PolicyUpdated);
    assert_eq!(snapshot.events[0].outcome, AuditOutcome::Failed);
}

#[tokio::test]
async fn query_audit_snapshot_reads_persisted_events_when_storage_enabled() {
    let state = CoreState::new(Some(sqlite_url())).await;
    state.update_policy_from(
        AuditActor::Http,
        "policy".to_string(),
        ProxyPolicy {
            transparent_enabled: true,
            ..Default::default()
        },
    );

    let mut snapshot = CoreAuditSnapshot { events: Vec::new() };
    for _ in 0..10 {
        snapshot = state
            .query_audit_snapshot(CoreAuditQuery {
                actor: Some(AuditActor::Http),
                kind: Some(AuditEventKind::PolicyUpdated),
                limit: 10,
                ..Default::default()
            })
            .await;
        if !snapshot.events.is_empty() {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }

    assert!(!snapshot.events.is_empty());
    assert_eq!(snapshot.events[0].actor, AuditActor::Http);
    assert_eq!(snapshot.events[0].kind, AuditEventKind::PolicyUpdated);
}

#[tokio::test]
async fn prepare_start_rejects_second_active_start() {
    let state = CoreState::new(None).await;
    let (shutdown_tx, _shutdown_rx) = oneshot::channel();
    state
        .prepare_start(8080, shutdown_tx)
        .expect("first start should succeed");

    let (second_tx, _second_rx) = oneshot::channel();
    let error = state
        .prepare_start(8081, second_tx)
        .expect_err("second active start should be rejected");
    assert!(error.contains("already"));
}

#[test]
fn update_policy_records_audit_event() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime should build");
    let state = runtime.block_on(CoreState::new(None));

    state.update_policy_from(
        AuditActor::Runtime,
        "policy".to_string(),
        ProxyPolicy {
            transparent_enabled: true,
            ..Default::default()
        },
    );

    let events = state.recent_audit_events();
    let event = events.last().expect("audit event should exist");
    assert_eq!(event.kind, AuditEventKind::PolicyUpdated);
    assert_eq!(event.outcome, AuditOutcome::Success);
    assert_eq!(event.details["transparent_enabled"], true);
}

/// A policy naming an unreadable CA bundle must leave the previous policy in force. Storing it
/// would make the API report `custom_ca` while the client still trusted whatever came before.
#[test]
fn an_unreadable_ca_bundle_is_rejected_instead_of_stored() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime should build");
    let state = runtime.block_on(CoreState::new(None));
    let before = state.policy_snapshot().upstream_tls;

    state.update_policy_from(
        AuditActor::Runtime,
        "policy".to_string(),
        ProxyPolicy {
            upstream_tls: relay_core_api::policy::UpstreamTlsPolicy {
                verification: relay_core_api::policy::UpstreamTlsVerification::CustomCa {
                    path: "/nonexistent/relaycore-ca.pem".into(),
                },
                ..Default::default()
            },
            ..Default::default()
        },
    );

    assert_eq!(
        state.policy_snapshot().upstream_tls,
        before,
        "the rejected policy must not be visible or take effect"
    );
}

#[test]
fn patch_policy_updates_redaction_without_replacing_other_fields() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime should build");
    let state = runtime.block_on(CoreState::new(None));
    let original_timeout = state.policy_snapshot().request_timeout_ms;

    state.patch_policy_from(
        AuditActor::Runtime,
        "policy.patch".to_string(),
        relay_core_api::policy::ProxyPolicyPatch {
            redaction: Some(relay_core_api::policy::RedactionPolicyPatch {
                enabled: Some(true),
                redact_bodies: Some(true),
                ..Default::default()
            }),
            tls: None,
            upstream_tls: None,
            upstream: None,
            retention: None,
        },
    );

    let policy = state.policy_snapshot();
    assert_eq!(policy.request_timeout_ms, original_timeout);
    assert!(policy.redaction.enabled);
    assert!(policy.redaction.redact_bodies);

    let events = state.recent_audit_events();
    let event = events.last().expect("audit event should exist");
    assert_eq!(event.kind, AuditEventKind::PolicyUpdated);
    assert_eq!(event.details["redaction_enabled"], true);
}

#[tokio::test]
async fn metrics_include_audit_and_lagged_event_counters() {
    let state = CoreState::new(None).await;

    state.update_policy_from(
        AuditActor::Runtime,
        "policy".to_string(),
        ProxyPolicy::default(),
    );
    let _ = state
        .resolve_intercept_with_modifications_from(
            AuditActor::Probe,
            "missing-flow:request".to_string(),
            "drop",
            None,
        )
        .await;

    state.record_flow_events_lagged(3);
    state.record_audit_events_lagged(5);

    let metrics = state.get_metrics().await;
    assert_eq!(metrics.audit_events_total, 2);
    assert_eq!(metrics.audit_events_failed, 1);
    assert_eq!(metrics.flow_events_lagged_total, 3);
    assert_eq!(metrics.audit_events_lagged_total, 5);
}

#[tokio::test]
async fn prometheus_metrics_text_contains_observability_fields() {
    let state = CoreState::new(None).await;
    state.record_flow_events_lagged(2);
    state.record_audit_events_lagged(4);

    let text = state.get_metrics_prometheus_text().await;
    assert!(text.contains("relay_core_flow_events_lagged_total 2"));
    assert!(text.contains("relay_core_audit_events_lagged_total 4"));
    assert!(text.contains("relay_core_oldest_intercept_age_ms 0"));
    assert!(text.contains("relay_core_oldest_ws_message_age_ms 0"));
}

/// History written while redaction was off must be rewritten when it is turned on.
///
/// Enabling redaction previously only affected new writes, so secrets persisted earlier stayed on
/// disk for the life of the database.
#[tokio::test]
async fn enabling_redaction_rewrites_history_already_on_disk() {
    let url = sqlite_url();
    let state = CoreState::new(Some(url.clone())).await;

    // Redaction is on by default now, and this test is about the off → on transition, so the
    // starting state has to be stated explicitly rather than inherited.
    state.update_policy(ProxyPolicy {
        redaction: RedactionPolicy {
            enabled: false,
            ..Default::default()
        },
        ..Default::default()
    });

    // Persist while redaction is off, so the raw secret really is written.
    let mut flow = sample_http_flow("api.example.com", "/old", "GET", 200, 1_700_000_030_000);
    if let relay_core_api::flow::Layer::Http(http) = &mut flow.layer {
        http.request.headers.push((
            "authorization".to_string(),
            "Bearer legacy-secret".to_string(),
        ));
    }
    state.upsert_flow(Box::new(flow.clone()));
    // Wait for the queued write; the precondition reads the row on a separate connection.
    let _ = state.get_metrics().await;

    let store = relay_core_storage::store::Store::connect(&url)
        .await
        .expect("reopen store");
    let before = store
        .load_flow(&flow.id.to_string())
        .await
        .expect("load")
        .expect("row");
    assert!(
        before.to_string().contains("legacy-secret"),
        "precondition: the secret is on disk before redaction is enabled"
    );

    // Turning redaction on must rewrite history by itself: an entry point only a test can reach
    // protects nothing. The pass runs in the background, so wait for the outcome rather than for
    // a return value.
    state.update_policy(ProxyPolicy {
        redaction: RedactionPolicy {
            enabled: true,
            sensitive_header_names: vec!["authorization".to_string()],
            ..Default::default()
        },
        ..Default::default()
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut redacted = false;
    while tokio::time::Instant::now() < deadline {
        let row = store
            .load_flow(&flow.id.to_string())
            .await
            .expect("load")
            .expect("row");
        if !row.to_string().contains("legacy-secret") {
            redacted = true;
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }
    assert!(
        redacted,
        "enabling redaction must rewrite the secret already on disk, without being asked twice"
    );

    let after = store
        .load_flow(&flow.id.to_string())
        .await
        .expect("load")
        .expect("row");
    assert!(
        !after.to_string().contains("legacy-secret"),
        "history persisted before redaction was enabled must be rewritten"
    );
}

/// Asking for a second pass after the automatic one is a no-op.
///
/// This is what makes the automatic pass safe to run on every off → on transition: it cannot
/// churn the database repeatedly, because a row that is already redacted is not rewritten again.
#[tokio::test]
async fn a_second_retroactive_pass_rewrites_nothing() {
    let state = CoreState::new(Some(sqlite_url())).await;
    state.update_policy(ProxyPolicy {
        redaction: RedactionPolicy {
            enabled: true,
            sensitive_header_names: vec!["authorization".to_string()],
            ..Default::default()
        },
        ..Default::default()
    });

    assert_eq!(
        state.redact_stored_history().await,
        Some(0),
        "history is already redacted, so an explicit pass has nothing to rewrite"
    );
}

/// Only the off → on transition rewrites history.
#[test]
fn only_turning_redaction_on_rewrites_history() {
    assert!(should_redact_history(false, true));
    assert!(!should_redact_history(false, false));
    assert!(
        !should_redact_history(true, true),
        "re-applying an already-on policy must not rewrite the database again"
    );
    assert!(
        !should_redact_history(true, false),
        "turning redaction off is not a request to rewrite history"
    );
}

/// With redaction off, a retroactive pass must not touch anything.
#[tokio::test]
async fn retroactive_redaction_is_a_no_op_when_disabled() {
    let state = CoreState::new(Some(sqlite_url())).await;
    assert_eq!(
        state.redact_stored_history().await,
        Some(0),
        "a disabled policy must not rewrite history"
    );
}

/// An unusable rule must be refused at the door, not stored and silently ignored.
#[tokio::test]
async fn storing_a_rule_with_an_invalid_regex_is_rejected() {
    let state = CoreState::new(None).await;

    let rule = Rule {
        id: "bad-regex".to_string(),
        name: "bad regex".to_string(),
        active: true,
        stage: relay_core_lib::rule::RuleStage::RequestHeaders,
        priority: 0,
        termination: relay_core_lib::rule::RuleTermination::Continue,
        filter: relay_core_lib::rule::Filter::Url(relay_core_lib::rule::StringMatcher::Regex(
            "([unclosed".to_string(),
        )),
        actions: vec![relay_core_lib::rule::Action::Tag {
            key: "k".to_string(),
            value: "v".to_string(),
        }],
        constraints: None,
    };

    let result = state
        .upsert_rule_from(
            AuditActor::Runtime,
            "test",
            "rule".to_string(),
            serde_json::json!({}),
            rule,
        )
        .await;

    let err = result.expect_err("an invalid rule must not be accepted");
    assert!(
        err.contains("validation failed"),
        "the error must say why, got: {err}"
    );
    assert!(
        err.contains("url"),
        "the error must locate the offending pattern, got: {err}"
    );
    assert!(
        state.get_rules().await.is_empty(),
        "a rejected rule must not be stored"
    );
}

/// A usable rule must still be accepted, so validation does not become a blanket rejection.
#[tokio::test]
async fn storing_a_valid_rule_still_succeeds() {
    let state = CoreState::new(None).await;

    let rule = Rule {
        id: "good".to_string(),
        name: "good".to_string(),
        active: true,
        stage: relay_core_lib::rule::RuleStage::RequestHeaders,
        priority: 0,
        termination: relay_core_lib::rule::RuleTermination::Continue,
        filter: relay_core_lib::rule::Filter::Host(relay_core_lib::rule::StringMatcher::Regex(
            "^api\\.example\\.com$".to_string(),
        )),
        actions: vec![relay_core_lib::rule::Action::Tag {
            key: "k".to_string(),
            value: "v".to_string(),
        }],
        constraints: None,
    };

    state
        .upsert_rule_from(
            AuditActor::Runtime,
            "test",
            "rule".to_string(),
            serde_json::json!({}),
            rule,
        )
        .await
        .expect("a valid rule must be accepted");

    assert_eq!(state.get_rules().await.len(), 1);
}

/// Re-sending the same intercept rule must replace it, not add a second copy.
///
/// The rule id is what a caller uses to remove it again, so two rules sharing one id are not just
/// untidy: neither can be addressed. An agent that retries a tool call is the ordinary way this
/// happens.
#[tokio::test]
async fn creating_the_same_intercept_rule_twice_replaces_it() {
    use crate::rule::InterceptRuleConfig;

    let state = CoreState::new(None).await;
    let config = || InterceptRuleConfig {
        rule_id: "probe-intercept-abc".to_string(),
        active: true,
        url_pattern: "example.com/api".to_string(),
        method: None,
        phase: "request".to_string(),
        name: "probe-intercept:example.com/api".to_string(),
        priority: 100,
        termination: relay_core_lib::rule::RuleTermination::Stop,
    };

    for _ in 0..3 {
        state
            .create_intercept_rule_from(
                AuditActor::Probe,
                "probe-intercept-abc".to_string(),
                json!({ "tool": "set_intercept" }),
                config(),
            )
            .await
            .expect("rule creation should succeed");
    }

    let rules = state.get_rules().await;
    let matching: Vec<&relay_core_lib::rule::Rule> = rules
        .iter()
        .filter(|r| r.id.starts_with("probe-intercept-abc"))
        .collect();

    assert_eq!(
        matching.len(),
        1,
        "three identical calls must leave one rule, got {:?}",
        matching.iter().map(|r| &r.id).collect::<Vec<_>>()
    );
}

/// Persisting flows with a bound set must actually evict old rows through the runtime, not just
/// through the storage API.
#[tokio::test]
async fn retention_evicts_persisted_flows_through_the_runtime() {
    let url = sqlite_url();
    let state = CoreState::new(Some(url.clone())).await;
    state.set_retention_policy(relay_core_storage::RetentionPolicy {
        max_flows: Some(2),
        ..Default::default()
    });

    for (i, ts) in [1_700_000_001_000i64, 1_700_000_002_000, 1_700_000_003_000]
        .into_iter()
        .enumerate()
    {
        let flow = sample_http_flow("api.example.com", &format!("/f{i}"), "GET", 200, ts);
        state.upsert_flow(Box::new(flow));
    }
    // `upsert_flow` queues the write and `prune_now` opens its own connection straight to
    // SQLite, so the test must wait for the actor to finish. A round trip through the actor's
    // own message queue is that barrier; a fixed sleep was only a heuristic and raced the
    // prune — sometimes evicting nothing, sometimes leaving a late row behind.
    let _ = state.get_metrics().await;

    let pruned = state.prune_now().await.expect("prune should report counts");
    assert!(
        pruned.total() > 0,
        "a bounded policy must evict something once flows exceed the bound"
    );

    let store = relay_core_storage::store::Store::connect(&url)
        .await
        .expect("reopen store");
    assert_eq!(
        store.count_flows().await.expect("count"),
        2,
        "the store must retain exactly the configured number of flows"
    );
}

/// A bound must be reachable by setting policy, not only by calling the runtime's own setter.
///
/// `set_retention_policy` had no caller outside this test module, so the pruning implementation
/// was unreachable from every host: the documented answer to "the database grows forever" could
/// not be used by anyone. Policy is what every host already sets, so the bound travels with it.
#[tokio::test]
async fn a_policy_can_bound_storage_from_any_host() {
    let url = sqlite_url();
    let state = CoreState::new(Some(url.clone())).await;

    for (i, ts) in [1_700_000_011_000i64, 1_700_000_012_000, 1_700_000_013_000]
        .into_iter()
        .enumerate()
    {
        let flow = sample_http_flow("api.example.com", &format!("/p{i}"), "GET", 200, ts);
        state.upsert_flow(Box::new(flow));
    }
    // Same barrier as `retention_evicts_persisted_flows_through_the_runtime`: wait for the actor
    // to persist every queued flow before pruning on a separate connection.
    let _ = state.get_metrics().await;

    // The host-facing path: one policy update, no direct call to the storage setter.
    // Age is left unset so this asserts the count bound, not the clock on the sample flows.
    state.update_policy(ProxyPolicy {
        retention: relay_core_api::policy::RetentionPolicy {
            max_flows: Some(1),
            max_age_secs: None,
            max_audit_events: None,
        },
        ..Default::default()
    });

    let pruned = state.prune_now().await.expect("prune should report counts");
    assert!(
        pruned.total() > 0,
        "a policy that bounds storage must take effect for the host that set it"
    );

    let store = relay_core_storage::store::Store::connect(&url)
        .await
        .expect("reopen store");
    assert_eq!(
        store.count_flows().await.expect("count"),
        1,
        "the store must honour the bound carried by policy"
    );
}

/// An explicit unbounded policy must not delete anything, even after the process started
/// with the default bound.
#[tokio::test]
async fn an_unbounded_policy_leaves_storage_alone() {
    let url = sqlite_url();
    let state = CoreState::new(Some(url.clone())).await;
    let flow = sample_http_flow("api.example.com", "/keep", "GET", 200, 1_700_000_021_000);
    state.upsert_flow(Box::new(flow));
    // Wait for the queued write to land; the store is read on a separate connection below.
    let _ = state.get_metrics().await;

    state.update_policy(ProxyPolicy {
        retention: relay_core_api::policy::RetentionPolicy::unbounded(),
        ..Default::default()
    });

    assert!(
        state.prune_now().await.is_none(),
        "an explicit unbounded policy must not prune"
    );

    let store = relay_core_storage::store::Store::connect(&url)
        .await
        .expect("reopen store");
    assert_eq!(store.count_flows().await.expect("count"), 1);
}

/// The process starts already bounded, so a fresh flow under the cap survives a prune.
#[tokio::test]
async fn default_retention_is_bounded_and_keeps_a_fresh_flow() {
    let url = sqlite_url();
    let state = CoreState::new(Some(url.clone())).await;
    let policy = state.retention_policy();
    assert_eq!(policy.max_flows, Some(5_000));
    assert_eq!(policy.max_age_secs, Some(7 * 24 * 60 * 60));

    let flow = sample_http_flow("api.example.com", "/keep", "GET", 200, 1_700_000_020_000);
    state.upsert_flow(Box::new(flow));
    // Wait for the queued write to land; the store is read on a separate connection below.
    let _ = state.get_metrics().await;

    assert!(
        state.prune_now().await.is_some(),
        "the default policy is bounded, so a prune pass runs"
    );

    let store = relay_core_storage::store::Store::connect(&url)
        .await
        .expect("reopen store");
    assert_eq!(
        store.count_flows().await.expect("count"),
        1,
        "a single fresh flow is under both the count and the age bound"
    );
}

/// Clearing history removes flows and summaries and leaves audit rows alone.
#[tokio::test]
async fn rule_evaluations_are_queryable_after_the_event_stream_moves_on() {
    use relay_core_api::event::FlowEvent;
    use relay_core_api::rule::{RuleOutcome, RuleStage};

    let state = CoreState::new(None).await;
    let flow_id = uuid::Uuid::new_v4();
    let event = |rule_id: &str, matched: bool, outcome: RuleOutcome| FlowEvent::RuleEvaluated {
        flow_id,
        direction: relay_core_api::flow::Direction::ClientToServer,
        rule_id: rule_id.to_string(),
        stage: RuleStage::RequestHeaders,
        matched,
        duration_us: 7,
        outcome,
    };
    state.publish_flow_event(event("did-not-match", false, RuleOutcome::NotMatched));
    state.publish_flow_event(event("executed", true, RuleOutcome::MatchedAndExecuted));

    let trace = state.rule_trace(&flow_id.to_string());
    assert_eq!(trace.events.len(), 2, "every evaluation is kept");
    assert_eq!(trace.events[0].rule_id, "did-not-match");
    assert!(!trace.events[0].matched);
    assert_eq!(trace.events[1].outcome, RuleOutcome::MatchedAndExecuted);
    assert!(!trace.truncated);

    assert!(
        state.rule_trace("not-a-uuid").events.is_empty(),
        "an invalid id is empty, not an error"
    );
}

#[tokio::test]
async fn clear_captured_flows_drops_history_and_keeps_audit() {
    let url = sqlite_url();
    let state = CoreState::new(Some(url.clone())).await;
    state.update_policy(ProxyPolicy::default());
    let flow = sample_http_flow("api.example.com", "/gone", "GET", 200, 1_700_000_030_000);
    let id = flow.id.to_string();
    state.upsert_flow(Box::new(flow));

    let store = relay_core_storage::store::Store::connect(&url)
        .await
        .expect("reopen store");
    let audit_before = wait_for_audit_rows(&store).await;
    assert!(audit_before > 0);

    let (flows, summaries) = state
        .clear_captured_flows()
        .await
        .expect("clear should reach the store");
    assert!(
        flows >= 1,
        "the persisted flow should be deleted, got {flows}"
    );
    assert!(
        summaries >= 1,
        "its summary should be deleted, got {summaries}"
    );
    assert!(state.get_flow(id).await.is_none());
    assert!(
        state
            .search_flows(relay_core_api::modification::FlowQuery::default())
            .await
            .is_empty()
    );

    let store = relay_core_storage::store::Store::connect(&url)
        .await
        .expect("reopen store");
    assert_eq!(store.count_flows().await.expect("count"), 0);
    assert_eq!(
        store.count_audit_events().await.expect("audit"),
        audit_before,
        "clearing captures must not wipe the audit log"
    );

    let (again_flows, again_summaries) = state
        .clear_captured_flows()
        .await
        .expect("a second clear still succeeds");
    assert_eq!((again_flows, again_summaries), (0, 0));
}

/// A configured redaction policy must apply **before** persistence, not only on output.
///
/// Redaction used to exist solely on the read path, so `persist_flow` wrote raw headers, URLs and
/// bodies to disk: the file contained exactly the secrets the API was busy hiding. This reads the
/// database directly — bypassing every output-path redaction — so it cannot pass by accident.
#[tokio::test]
async fn persisted_flow_is_redacted_when_the_policy_says_so() {
    let url = sqlite_url();
    let state = CoreState::new(Some(url.clone())).await;

    let policy = ProxyPolicy {
        redaction: RedactionPolicy {
            enabled: true,
            sensitive_header_names: vec!["authorization".to_string()],
            redact_bodies: true,
            ..Default::default()
        },
        ..Default::default()
    };
    state.update_policy(policy);

    let mut flow = sample_http_flow("api.example.com", "/secret", "GET", 200, 1_700_000_010_000);
    if let relay_core_api::flow::Layer::Http(http) = &mut flow.layer {
        http.request.headers.push((
            "authorization".to_string(),
            "Bearer super-secret-token".to_string(),
        ));
        http.request.body = Some(relay_core_api::flow::BodyData {
            encoding: "utf-8".to_string(),
            content: "top-secret-payload".to_string(),
            size: 18,
            grpc: None,
        });
    }

    state.upsert_flow(Box::new(flow.clone()));

    // Read straight from the file, so no output-path redaction can mask a raw write.
    let store = relay_core_storage::store::Store::connect(&url)
        .await
        .expect("connect to the same database");
    let raw = loop {
        if let Some(value) = store
            .load_flow(&flow.id.to_string())
            .await
            .expect("load persisted flow")
        {
            break value;
        }
        sleep(Duration::from_millis(20)).await;
    };
    let serialized = raw.to_string();

    assert!(
        !serialized.contains("super-secret-token"),
        "a sensitive header value must never reach disk, found: {serialized}"
    );
    assert!(
        !serialized.contains("top-secret-payload"),
        "a redacted body must never reach disk, found: {serialized}"
    );
}

#[tokio::test]
async fn search_flows_uses_store_with_offset_pagination() {
    let state = CoreState::new(Some(sqlite_url())).await;
    let flow_a = sample_http_flow("api.example.com", "/a", "GET", 200, 1_700_000_001_000);
    let flow_b = sample_http_flow("api.example.com", "/b", "POST", 500, 1_700_000_002_000);
    let flow_c = sample_http_flow("api.example.com", "/c", "GET", 201, 1_700_000_003_000);

    state.upsert_flow(Box::new(flow_a));
    state.upsert_flow(Box::new(flow_b));
    state.upsert_flow(Box::new(flow_c));

    let mut baseline = Vec::new();
    for _ in 0..20 {
        baseline = state
            .search_flows(FlowQuery {
                host: Some("api.example.com".to_string()),
                path_contains: None,
                method: None,
                status_min: None,
                status_max: None,
                has_error: None,
                is_websocket: None,
                include_connect: false,
                limit: Some(3),
                offset: Some(0),
            })
            .await;
        if baseline.len() == 3 {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(baseline.len(), 3);
    let page = state
        .search_flows(FlowQuery {
            host: Some("api.example.com".to_string()),
            path_contains: None,
            method: None,
            status_min: None,
            status_max: None,
            has_error: None,
            is_websocket: None,
            include_connect: false,
            limit: Some(1),
            offset: Some(1),
        })
        .await;
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].id, baseline[1].id);
}

#[tokio::test]
async fn get_flow_falls_back_to_store_after_lru_eviction() {
    let state = CoreState::new(Some(sqlite_url())).await;
    let first_flow = sample_http_flow(
        "persist.example.com",
        "/first",
        "GET",
        200,
        1_700_000_010_000,
    );
    let first_id = first_flow.id.to_string();
    state.upsert_flow(Box::new(first_flow));
    for i in 0..240 {
        state.upsert_flow(Box::new(sample_http_flow(
            "persist.example.com",
            &format!("/{}", i),
            "GET",
            200,
            1_700_000_020_000 + i,
        )));
    }

    sleep(Duration::from_millis(200)).await;

    let loaded = state.get_flow(first_id).await;
    assert!(loaded.is_some());
}

#[tokio::test]
async fn search_flows_redacts_summary_url_when_enabled() {
    let state = CoreState::new(None).await;
    state.update_policy_from(
        AuditActor::Runtime,
        "policy.redaction".to_string(),
        ProxyPolicy {
            redaction: RedactionPolicy {
                enabled: true,
                sensitive_query_keys: vec!["token".to_string()],
                redact_bodies: false,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    state.upsert_flow(Box::new(sample_sensitive_http_flow(1_700_000_100_000)));

    let mut items = Vec::new();
    for _ in 0..20 {
        items = state
            .search_flows(FlowQuery {
                host: Some("api.example.com".to_string()),
                path_contains: Some("/private".to_string()),
                ..Default::default()
            })
            .await;
        if !items.is_empty() {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }

    assert!(!items.is_empty());
    let redacted = Url::parse(&items[0].url).expect("summary url should parse");
    let token = redacted
        .query_pairs()
        .find(|(k, _)| k == "token")
        .map(|(_, v)| v.to_string());
    assert_eq!(token.as_deref(), Some("[REDACTED]"));
}

#[tokio::test]
async fn get_flow_applies_header_query_and_body_redaction_when_enabled() {
    let state = CoreState::new(Some(sqlite_url())).await;
    state.update_policy_from(
        AuditActor::Runtime,
        "policy.redaction".to_string(),
        ProxyPolicy {
            redaction: RedactionPolicy {
                enabled: true,
                sensitive_header_names: vec!["authorization".to_string(), "set-cookie".to_string()],
                sensitive_query_keys: vec!["token".to_string()],
                redact_bodies: true,
            },
            ..Default::default()
        },
    );

    let flow = sample_sensitive_http_flow(1_700_000_200_000);
    let flow_id = flow.id.to_string();
    state.upsert_flow(Box::new(flow));
    sleep(Duration::from_millis(80)).await;

    let loaded = state.get_flow(flow_id).await.expect("flow should exist");
    let Layer::Http(http) = loaded.layer else {
        panic!("expected http layer");
    };

    let auth = http
        .request
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v.as_str());
    assert_eq!(auth, Some("[REDACTED]"));

    let req_query_token = http
        .request
        .query
        .iter()
        .find(|(k, _)| k == "token")
        .map(|(_, v)| v.as_str());
    assert_eq!(req_query_token, Some("[REDACTED]"));

    let req_body = http.request.body.as_ref().map(|b| b.content.as_str());
    assert_eq!(req_body, Some("[REDACTED]"));

    let response = http.response.expect("response should exist");
    let set_cookie = response
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        .map(|(_, v)| v.as_str());
    assert_eq!(set_cookie, Some("[REDACTED]"));
    let res_body = response.body.as_ref().map(|b| b.content.as_str());
    assert_eq!(res_body, Some("[REDACTED]"));
}

#[test]
fn redact_flow_update_masks_http_body_when_enabled() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime should build");
    let state = runtime.block_on(CoreState::new(None));
    state.update_policy_from(
        AuditActor::Runtime,
        "policy.redaction".to_string(),
        ProxyPolicy {
            redaction: RedactionPolicy {
                enabled: true,
                redact_bodies: true,
                ..Default::default()
            },
            ..Default::default()
        },
    );

    let update = FlowUpdate::HttpBody {
        flow_id: "f-1".to_string(),
        direction: relay_core_api::flow::Direction::ClientToServer,
        body: BodyData {
            encoding: "utf-8".to_string(),
            content: "super-secret".to_string(),
            size: 12,
            grpc: None,
        },
        truncated: false,
    };
    let redacted = state.redact_flow_update_for_output(update);
    match redacted {
        FlowUpdate::HttpBody { body, .. } => assert_eq!(body.content, "[REDACTED]"),
        _ => panic!("expected http body update"),
    }
}

#[cfg(feature = "script")]
#[tokio::test]
async fn load_script_from_records_audit_event() {
    let state = CoreState::new(None).await;

    state
        .load_script_from(
            AuditActor::Tauri,
            "tauri.load_script".to_string(),
            "globalThis.onRequestHeaders = (_flow) => {};",
        )
        .await
        .expect("script should load");

    let events = state.recent_audit_events();
    let event = events.last().expect("audit event should exist");
    assert_eq!(event.actor, AuditActor::Tauri);
    assert_eq!(event.kind, AuditEventKind::ScriptReloaded);
    assert_eq!(event.outcome, AuditOutcome::Success);
    assert_eq!(event.target, "tauri.load_script");
    assert_eq!(
        state.current_script().as_deref(),
        Some("globalThis.onRequestHeaders = (_flow) => {};")
    );

    let failed = state
        .load_script_from(
            AuditActor::Tauri,
            "tauri.load_script".to_string(),
            "function (",
        )
        .await;
    assert!(failed.is_err(), "a broken script must not load");
    assert_eq!(
        state.current_script().as_deref(),
        Some("globalThis.onRequestHeaders = (_flow) => {};"),
        "a failed reload keeps the script that is still running"
    );
}

#[cfg(feature = "script")]
#[tokio::test]
async fn unavailable_script_engine_isolates_fault_without_crashing_runtime() {
    use relay_core_lib::interceptor::Interceptor;

    let mut state = CoreState::new(None).await;
    state.script_interceptor = Arc::new(ScriptInterceptor::unavailable(
        "simulated V8 init failure (Ubuntu 26.04)",
    ));

    // Loading a script reports a structured error and records a Failed audit event.
    let err = state
        .load_script_from(
            AuditActor::Http,
            "http.load_script".to_string(),
            "globalThis.onRequestHeaders = (_flow) => {};",
        )
        .await
        .expect_err("unavailable script engine must return structured error");
    assert!(
        err.contains("script engine unavailable"),
        "unexpected error: {err}"
    );
    assert!(err.contains("simulated V8 init failure"));
    assert_eq!(state.current_script(), None);

    let event = state
        .recent_audit_events()
        .pop()
        .expect("failed script reload should be audited");
    assert_eq!(event.kind, AuditEventKind::ScriptReloaded);
    assert_eq!(event.outcome, AuditOutcome::Failed);

    // Interception hooks safely no-op (Continue) so proxy traffic is unaffected.
    let mut flow = sample_http_flow("example.com", "/health", "GET", 200, 100);
    let result = state.script_interceptor.on_request_headers(&mut flow).await;
    assert!(matches!(result, InterceptionResult::Continue));
}
