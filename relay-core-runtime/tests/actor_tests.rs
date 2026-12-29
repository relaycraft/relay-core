use std::collections::HashMap;

use chrono::Utc;
use relay_core_api::flow::{
    BodyData, Direction, Flow, FlowUpdate, HttpLayer, HttpRequest, HttpResponse, Layer,
    NetworkInfo, ResponseTiming, TransportProtocol, WebSocketLayer, WebSocketMessage,
};
use relay_core_api::modification::FlowQuery;
use relay_core_api::policy::ProxyPolicy;
use relay_core_api::rule::WebSocketDirection;
use relay_core_lib::InterceptionResult;
use relay_core_lib::intercept::Interceptor;
use relay_core_lib::rule::{Action, Filter, Rule, RuleStage, RuleTermination, RuleTraceSummary};
use relay_core_runtime::CoreState;
use relay_core_runtime::interceptors::rule::RuleInterceptor;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use url::Url;
use uuid::Uuid;

static INIT_CRYPTO: std::sync::Once = std::sync::Once::new();

/// Installing the process-level TLS provider must happen before any proxy binds.
fn init_crypto() {
    INIT_CRYPTO.call_once(|| {
        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .ok();
    });
}

fn create_test_flow(url: &str, method: &str) -> Flow {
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
                method: method.to_string(),
                url: Url::parse(url).expect("invalid url"),
                version: "HTTP/1.1".to_string(),
                headers: vec![],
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

fn create_test_ws_flow(url: &str) -> Flow {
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
        layer: Layer::WebSocket(WebSocketLayer {
            handshake_request: HttpRequest {
                method: "GET".to_string(),
                url: Url::parse(url).expect("invalid url"),
                version: "HTTP/1.1".to_string(),
                headers: vec![("Host".to_string(), "example.com".to_string())],
                body: None,
                cookies: vec![],
                query: vec![],
                trailers: Vec::new(),
            },
            handshake_response: HttpResponse {
                status: 101,
                status_text: "Switching Protocols".to_string(),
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
            },
            messages: vec![],
            closed: false,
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
async fn test_core_state_upsert_and_get_flow() {
    let state = CoreState::new(None).await;
    let flow = create_test_flow("http://example.com/api", "GET");
    let flow_id = flow.id.to_string();

    state.upsert_flow(Box::new(flow));

    // Actor messages are async; wait briefly for processing.
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    let found = state.get_flow(flow_id).await;
    assert!(
        found.is_some(),
        "flow should be available in FlowStoreActor"
    );
}

#[tokio::test]
async fn test_core_state_get_flow_missing_returns_none() {
    let state = CoreState::new(None).await;
    let found = state.get_flow("missing-flow-id".to_string()).await;
    assert!(found.is_none(), "missing flow should return none");
}

#[tokio::test]
async fn test_core_state_intercept_prefix_lookup() {
    let state = CoreState::new(None).await;
    let key = "flow-123:request_headers".to_string();

    let (tx, _rx) = oneshot::channel();
    state.register_intercept(key.clone(), tx).await;

    let pending = state.is_flow_intercepted("flow-123".to_string()).await;
    assert!(
        pending,
        "flow should be marked intercepted by flow id prefix"
    );

    let resolved = state
        .resolve_intercept(key, InterceptionResult::Continue)
        .await;
    assert!(resolved.is_ok(), "intercept should resolve successfully");

    let pending_after = state.is_flow_intercepted("flow-123".to_string()).await;
    assert!(
        !pending_after,
        "flow should not be marked intercepted after resolve"
    );
}

#[tokio::test]
async fn test_list_pending_intercept_items_includes_registered_key() {
    let state = CoreState::new(None).await;
    let flow = create_test_flow("http://example.com/intercept", "POST");
    let flow_id = flow.id.to_string();
    state.upsert_flow(Box::new(flow));
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    let key = format!("{}:request_headers", flow_id);
    let (tx, _rx) = oneshot::channel();
    state.register_intercept(key.clone(), tx).await;

    let items = state.list_pending_intercept_items().await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].key, key);
    assert_eq!(items[0].flow_id, flow_id);
    assert_eq!(items[0].method, "POST");
    assert!(items[0].url.contains("example.com"));
}

#[tokio::test]
async fn test_core_state_intercept_prefix_does_not_match_other_flows() {
    let state = CoreState::new(None).await;
    let key = "flow-a:request_headers".to_string();

    let (tx, _rx) = oneshot::channel();
    state.register_intercept(key, tx).await;

    assert!(
        !state.is_flow_intercepted("flow-b".to_string()).await,
        "other flow id should not be marked intercepted"
    );
}

#[tokio::test]
async fn test_core_state_set_and_get_rules() {
    let state = CoreState::new(None).await;
    let rule = Rule {
        id: "rule-1".to_string(),
        name: "test-rule".to_string(),
        active: true,
        priority: 100,
        stage: RuleStage::RequestHeaders,
        filter: Filter::All,
        actions: vec![Action::AddRequestHeader {
            name: "x-test".to_string(),
            value: "1".to_string(),
        }],
        termination: RuleTermination::Continue,
        constraints: None,
    };

    state.set_rules(vec![rule]).await;
    let rules = state.get_rules().await;
    assert_eq!(
        rules.len(),
        1,
        "RuleStoreActor should persist in-memory rules"
    );
    assert_eq!(rules[0].id, "rule-1");
}

#[tokio::test]
async fn test_core_state_pending_ws_message_lifecycle() {
    let state = CoreState::new(None).await;
    let flow_key = "flow-ws-1:ws_msg:msg-1".to_string();
    let msg = WebSocketMessage {
        id: Uuid::new_v4(),
        timestamp: Utc::now(),
        direction: Direction::ClientToServer,
        content: BodyData {
            encoding: "utf-8".to_string(),
            content: "hello".to_string(),
            size: 5,
            grpc: None,
        },
        opcode: "Text".to_string(),
    };

    state
        .set_pending_ws_message(flow_key.clone(), msg.clone())
        .await;

    let found = state.get_pending_ws_message(flow_key.clone()).await;
    assert!(
        found.is_some(),
        "pending websocket message should be retrievable"
    );
    assert_eq!(found.expect("msg").content.content, "hello");

    let (tx, _rx) = oneshot::channel();
    state.register_intercept(flow_key.clone(), tx).await;
    let resolved = state
        .resolve_intercept(flow_key.clone(), InterceptionResult::Continue)
        .await;
    assert!(resolved.is_ok(), "ws intercept should resolve");

    let after = state.get_pending_ws_message(flow_key).await;
    assert!(
        after.is_none(),
        "pending websocket message should be cleared on resolve"
    );
}

#[tokio::test]
async fn test_core_state_ws_message_buffer_capped_at_2000() {
    let state = CoreState::new(None).await;
    let flow = create_test_ws_flow("ws://example.com/socket");
    let flow_id = flow.id.to_string();
    state.upsert_flow(Box::new(flow));

    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    for i in 0..2005 {
        let msg = WebSocketMessage {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            direction: Direction::ClientToServer,
            content: BodyData {
                encoding: "utf-8".to_string(),
                content: format!("m{}", i),
                size: 2,
                grpc: None,
            },
            opcode: "Text".to_string(),
        };
        state.append_ws_message(flow_id.clone(), msg);
    }

    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    let found = state
        .get_flow(flow_id)
        .await
        .expect("flow should be available");
    let Layer::WebSocket(ws) = found.layer else {
        panic!("expected websocket flow");
    };
    assert_eq!(
        ws.messages.len(),
        2000,
        "ws message buffer should be capped"
    );
    assert_eq!(ws.messages[0].content.content, "m5");
    assert_eq!(ws.messages[1999].content.content, "m2004");
}

#[tokio::test]
async fn test_core_state_update_http_body_request_and_response() {
    let state = CoreState::new(None).await;
    let mut flow = create_test_flow("http://example.com/upload", "POST");
    if let Layer::Http(http) = &mut flow.layer {
        http.response = Some(HttpResponse {
            status: 200,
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
        });
    }
    let flow_id = flow.id.to_string();
    state.upsert_flow(Box::new(flow));
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    state.update_http_body(
        flow_id.clone(),
        BodyData {
            encoding: "utf-8".to_string(),
            content: "request-body".to_string(),
            size: 12,
            grpc: None,
        },
        Direction::ClientToServer,
    );
    state.update_http_body(
        flow_id.clone(),
        BodyData {
            encoding: "utf-8".to_string(),
            content: "response-body".to_string(),
            size: 13,
            grpc: None,
        },
        Direction::ServerToClient,
    );
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;

    let found = state
        .get_flow(flow_id)
        .await
        .expect("flow should be available");
    let Layer::Http(http) = found.layer else {
        panic!("expected http flow");
    };
    assert_eq!(
        http.request.body.as_ref().map(|b| b.content.as_str()),
        Some("request-body")
    );
    assert_eq!(
        http.response
            .as_ref()
            .and_then(|r| r.body.as_ref())
            .map(|b| b.content.as_str()),
        Some("response-body")
    );
}

/// Request trailers are written to the request side, not to the response side.
#[tokio::test]
async fn request_trailers_are_stored_on_the_request() {
    let state = CoreState::new(None).await;
    let flow = create_test_flow("http://example.com/upload", "POST");
    let flow_id = flow.id.to_string();
    state.upsert_flow(Box::new(flow));
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    state.set_request_trailers(
        flow_id.clone(),
        vec![("x-checksum".to_string(), "abc".to_string())],
    );
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;

    let found = state
        .get_flow(flow_id)
        .await
        .expect("flow should be available");
    let Layer::Http(http) = found.layer else {
        panic!("expected http flow");
    };
    assert_eq!(
        http.request.trailers,
        vec![("x-checksum".to_string(), "abc".to_string())],
        "request trailers belong on the request"
    );
    assert!(
        http.response
            .as_ref()
            .is_none_or(|response| response.trailers.is_empty()),
        "the response side must not receive request trailers"
    );
}

/// A body captured while the exchange is open must survive the finished `Full` snapshot.
///
/// The proxy reports a tapped body as an incremental update, then sends the completed flow as a
/// `Full` snapshot that does not carry that body (the tap wrote it to the store, not to the proxy's
/// local copy). Replacing the stored flow wholesale erased the request body. It is visible on gRPC
/// because the request body is captured before the response, so the final `Full` lands on top of
/// it, while the response body arrives after the final `Full` and survives.
#[tokio::test]
async fn test_full_snapshot_after_body_update_keeps_the_body() {
    let state = CoreState::new(None).await;
    let mut flow = create_test_flow("http://example.com/pkg.Service/Method", "POST");
    if let Layer::Http(http) = &mut flow.layer {
        http.response = Some(HttpResponse {
            status: 200,
            status_text: "OK".to_string(),
            version: "HTTP/2.0".to_string(),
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
        });
    }
    let flow_id = flow.id.to_string();
    state.upsert_flow(Box::new(flow.clone()));
    tokio::time::sleep(Duration::from_millis(30)).await;

    state.update_http_body(
        flow_id.clone(),
        BodyData {
            encoding: "base64".to_string(),
            content: "AAAAAAVfZ3JwYw==".to_string(),
            size: 8,
            grpc: Some(relay_core_api::grpc::GrpcBody {
                messages: vec![relay_core_api::grpc::GrpcMessage {
                    index: 0,
                    length: 3,
                    compressed: false,
                    text: Some("req".to_string()),
                    decoded: None,
                }],
                unparsed_bytes: 0,
                schema_note: None,
            }),
        },
        Direction::ClientToServer,
    );
    tokio::time::sleep(Duration::from_millis(30)).await;

    // The proxy's final `Full` snapshot does not carry the tapped request body.
    state.upsert_flow(Box::new(flow));
    tokio::time::sleep(Duration::from_millis(30)).await;

    let found = state
        .get_flow(flow_id)
        .await
        .expect("flow should be available");
    let Layer::Http(http) = found.layer else {
        panic!("expected http flow");
    };
    let body = http
        .request
        .body
        .expect("the captured request body must survive the finished snapshot");
    assert_eq!(
        body.grpc.expect("gRPC framing must survive").messages[0]
            .text
            .as_deref(),
        Some("req")
    );
}

#[tokio::test]
async fn test_core_state_update_http_body_missing_flow_is_noop() {
    let state = CoreState::new(None).await;
    state.update_http_body(
        "missing-flow".to_string(),
        BodyData {
            encoding: "utf-8".to_string(),
            content: "ignored".to_string(),
            size: 7,
            grpc: None,
        },
        Direction::ClientToServer,
    );
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let found = state.get_flow("missing-flow".to_string()).await;
    assert!(found.is_none(), "missing flow should remain missing");
}

#[tokio::test]
async fn test_core_state_intercept_pending_and_resolve_missing_key() {
    let state = CoreState::new(None).await;
    let key = "flow-321:request_headers".to_string();
    let (tx, _rx) = oneshot::channel();
    state.register_intercept(key.clone(), tx).await;

    assert!(
        state.is_intercept_pending(key.clone()).await,
        "exact key should be reported pending"
    );
    assert!(
        !state
            .is_intercept_pending("flow-321:response_headers".to_string())
            .await,
        "different key should not be pending"
    );

    let missing = state
        .resolve_intercept("flow-321:missing".to_string(), InterceptionResult::Continue)
        .await;
    assert!(
        missing.is_err(),
        "resolving missing key should return error"
    );
}

#[tokio::test]
async fn test_core_state_metrics_reflect_flow_and_intercept_lifecycle() {
    let state = CoreState::new(None).await;

    let flow = create_test_flow("http://example.com/metrics", "GET");
    let flow_id = flow.id.to_string();
    state.upsert_flow(Box::new(flow));
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    let key = format!("{}:request_headers", flow_id);
    let (tx, _rx) = oneshot::channel();
    state.register_intercept(key.clone(), tx).await;
    state
        .set_pending_ws_message(
            key.clone(),
            WebSocketMessage {
                id: Uuid::new_v4(),
                timestamp: Utc::now(),
                direction: Direction::ClientToServer,
                content: BodyData {
                    encoding: "utf-8".to_string(),
                    content: "metric-msg".to_string(),
                    size: 10,
                    grpc: None,
                },
                opcode: "Text".to_string(),
            },
        )
        .await;

    let m1 = state.get_metrics().await;
    assert!(
        m1.flows_total >= 1,
        "flows_total should include upserted flow"
    );
    assert!(m1.flows_in_memory >= 1, "flow should be stored in memory");
    assert_eq!(m1.intercepts_pending, 1, "one intercept should be pending");
    assert_eq!(
        m1.ws_pending_messages, 1,
        "one pending websocket message should be tracked"
    );
    assert!(
        m1.oldest_intercept_age_ms.is_some(),
        "oldest intercept age should be present when pending intercept exists"
    );
    assert!(
        m1.oldest_ws_message_age_ms.is_some(),
        "oldest websocket pending age should be present when pending websocket message exists"
    );

    let resolved = state
        .resolve_intercept(key, InterceptionResult::Continue)
        .await;
    assert!(resolved.is_ok(), "intercept resolve should succeed");
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    let m2 = state.get_metrics().await;
    assert_eq!(m2.intercepts_pending, 0, "intercept should be cleared");
    assert_eq!(
        m2.ws_pending_messages, 0,
        "pending websocket message should be cleared with resolve"
    );
    assert!(
        m2.oldest_intercept_age_ms.is_none(),
        "oldest intercept age should be absent after pending intercept cleared"
    );
    assert!(
        m2.oldest_ws_message_age_ms.is_none(),
        "oldest websocket pending age should be absent after pending message cleared"
    );
}

#[tokio::test]
async fn test_core_state_metrics_initially_zeroed() {
    let state = CoreState::new(None).await;
    let m = state.get_metrics().await;
    assert_eq!(m.flows_total, 0);
    assert_eq!(m.flows_in_memory, 0);
    assert_eq!(m.flows_dropped, 0);
    assert_eq!(m.intercepts_pending, 0);
    assert_eq!(m.ws_pending_messages, 0);
    assert_eq!(m.oldest_intercept_age_ms, None);
    assert_eq!(m.oldest_ws_message_age_ms, None);
    assert_eq!(m.rule_exec_errors, 0);
    assert_eq!(m.audit_events_total, 0);
    assert_eq!(m.audit_events_failed, 0);
    assert_eq!(m.flow_events_lagged_total, 0);
    assert_eq!(m.audit_events_lagged_total, 0);
}

#[tokio::test]
async fn test_core_state_set_rules_replaces_previous_set() {
    let state = CoreState::new(None).await;
    let rule1 = Rule {
        id: "rule-old".to_string(),
        name: "old".to_string(),
        active: true,
        priority: 100,
        stage: RuleStage::RequestHeaders,
        filter: Filter::All,
        actions: vec![Action::AddRequestHeader {
            name: "x-old".to_string(),
            value: "1".to_string(),
        }],
        termination: RuleTermination::Continue,
        constraints: None,
    };
    let rule2 = Rule {
        id: "rule-new".to_string(),
        name: "new".to_string(),
        active: true,
        priority: 100,
        stage: RuleStage::RequestHeaders,
        filter: Filter::All,
        actions: vec![Action::AddRequestHeader {
            name: "x-new".to_string(),
            value: "1".to_string(),
        }],
        termination: RuleTermination::Continue,
        constraints: None,
    };

    state.set_rules(vec![rule1]).await;
    let first = state.get_rules().await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].id, "rule-old");

    state.set_rules(vec![rule2]).await;
    let second = state.get_rules().await;
    assert_eq!(second.len(), 1, "set_rules should replace existing rules");
    assert_eq!(second[0].id, "rule-new");
}

#[tokio::test]
async fn test_core_state_rule_engine_reflects_latest_rules() {
    let state = CoreState::new(None).await;
    let rule = Rule {
        id: "engine-rule".to_string(),
        name: "engine rule".to_string(),
        active: true,
        priority: 100,
        stage: RuleStage::RequestHeaders,
        filter: Filter::All,
        actions: vec![Action::AddRequestHeader {
            name: "x-engine".to_string(),
            value: "applied".to_string(),
        }],
        termination: RuleTermination::Continue,
        constraints: None,
    };
    state.set_rules(vec![rule]).await;

    let engine = state.get_rule_engine().await;
    let mut flow = create_test_flow("http://example.com/engine", "GET");
    let ctx = engine.execute(RuleStage::RequestHeaders, &mut flow).await;

    let Layer::Http(http) = &flow.layer else {
        panic!("expected http flow");
    };
    assert!(
        http.request
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-engine") && v == "applied"),
        "rule engine should apply latest rule set"
    );
    assert!(
        matches!(ctx.summary, RuleTraceSummary::Modified { .. }),
        "executing rule should mark flow as modified"
    );
}

#[tokio::test]
async fn test_intercept_orphan_cleanup_after_channel_drop() {
    let state = CoreState::new(None).await;
    let key = "flow-orphan:request_headers".to_string();
    let (tx, rx) = oneshot::channel();
    state.register_intercept(key.clone(), tx).await;

    assert!(
        state.is_intercept_pending(key.clone()).await,
        "key should be pending after register"
    );

    drop(rx);

    let result = state
        .resolve_intercept(key.clone(), InterceptionResult::Continue)
        .await;
    assert!(result.is_ok(), "orphan cleanup should succeed");

    assert!(
        !state.is_intercept_pending(key.clone()).await,
        "key should not be pending after cleanup"
    );

    let second = state
        .resolve_intercept(key.clone(), InterceptionResult::Continue)
        .await;
    assert!(
        second.is_err(),
        "second resolve should fail (key already cleaned)"
    );
}

/// `Action::MockWebSocketMessage` must replace the frame, not drop it.
///
/// The mocked frame is the message the stage appended, so routing the mock through the generic
/// HTTP-oriented termination path — which only produces a `MockResponse` for a WS layer when the
/// handshake response carries a real status — turned a mock into a silent frame drop.
#[tokio::test]
async fn test_rule_interceptor_mock_websocket_message_replaces_frame() {
    let state = Arc::new(CoreState::new(None).await);
    let rule = Rule {
        id: "ws-mock".to_string(),
        name: "ws mock".to_string(),
        active: true,
        priority: 100,
        stage: RuleStage::WebSocketMessage,
        filter: Filter::All,
        actions: vec![Action::MockWebSocketMessage {
            direction: WebSocketDirection::Incoming,
            message: "mocked-payload".to_string(),
        }],
        termination: RuleTermination::Stop,
        constraints: None,
    };
    state.set_rules(vec![rule]).await;

    let interceptor = RuleInterceptor::new(state.clone(), state.clone(), state.clone());
    let mut flow = create_test_flow("http://example.com/ws", "GET");
    // A WebSocket flow: handshake response present but with the default status the tunnel leaves.
    flow.layer = Layer::WebSocket(WebSocketLayer {
        handshake_request: match &flow.layer {
            Layer::Http(http) => http.request.clone(),
            _ => unreachable!(),
        },
        handshake_response: HttpResponse {
            status: 0,
            status_text: String::new(),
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
        },
        messages: vec![],
        closed: false,
    });

    let message = WebSocketMessage {
        id: Uuid::new_v4(),
        timestamp: Utc::now(),
        direction: Direction::ClientToServer,
        content: BodyData {
            encoding: "utf-8".to_string(),
            content: "original".to_string(),
            size: 8,
            grpc: None,
        },
        opcode: "Text".to_string(),
    };

    let action = interceptor
        .on_websocket_message(&mut flow, message)
        .await
        .expect("interceptor");

    match action {
        relay_core_lib::interceptor::WebSocketMessageAction::Continue(replaced) => {
            assert_eq!(replaced.content.content, "mocked-payload");
        }
        other => panic!("a mocked WS frame must be replaced, got {other:?}"),
    }
}

#[tokio::test]
async fn test_rule_interceptor_applies_request_header_rule() {
    let state = Arc::new(CoreState::new(None).await);
    let rule = Rule {
        id: "ri-rule".to_string(),
        name: "ri rule".to_string(),
        active: true,
        priority: 100,
        stage: RuleStage::RequestHeaders,
        filter: Filter::All,
        actions: vec![Action::AddRequestHeader {
            name: "x-rule-interceptor".to_string(),
            value: "yes".to_string(),
        }],
        termination: RuleTermination::Continue,
        constraints: None,
    };
    state.set_rules(vec![rule]).await;

    let interceptor = RuleInterceptor::new(state.clone(), state.clone(), state.clone());
    let mut flow = create_test_flow("http://example.com/ri", "GET");

    let result = interceptor.on_request_headers(&mut flow).await;
    assert!(
        matches!(result, InterceptionResult::Continue),
        "RuleInterceptor should return Continue for non-terminal rule"
    );

    let Layer::Http(http) = &flow.layer else {
        panic!("expected http flow");
    };
    assert!(
        http.request
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-rule-interceptor") && v == "yes"),
        "RuleInterceptor should apply AddRequestHeader action"
    );
    assert!(
        flow.matched_rules.contains(&"ri-rule".to_string()),
        "flow.matched_rules should contain ri-rule after execution"
    );
}

/// A rule that changes the wire must publish what it changed, through the real channel.
///
/// `subscribe_flow_updates` re-sends the whole `Flow`, so a consumer could see *that* something
/// changed but not which rule changed it nor which field — `FlowEvent::MutationApplied` exists to
/// answer exactly that, and nothing produced it.
#[tokio::test]
async fn a_matching_rule_publishes_a_mutation_event() {
    let state = Arc::new(CoreState::new(None).await);
    let mut policy = state.policy_snapshot();
    policy.body_observation = relay_core_api::body_plan::BodyObservation::Prefixed;
    state.update_policy(policy);
    let mut events = state.subscribe_flow_events();

    let rule = Rule {
        id: "rewrite-url".to_string(),
        name: "Rewrite URL".to_string(),
        active: true,
        stage: RuleStage::RequestHeaders,
        priority: 0,
        termination: RuleTermination::Continue,
        filter: Filter::All,
        actions: vec![Action::SetRequestUrl {
            url: "https://example.com/rewritten".to_string(),
        }],
        constraints: None,
    };
    state.set_rules(vec![rule]).await;

    let interceptor = RuleInterceptor::new(state.clone(), state.clone(), state.clone());
    let mut flow = create_test_flow("http://example.com/original", "GET");
    let flow_id = flow.id;

    let result = interceptor.on_request_headers(&mut flow).await;
    assert!(matches!(result, InterceptionResult::Continue));

    let event = events
        .try_recv()
        .expect("a matching rule must publish a mutation event");

    match event {
        relay_core_api::event::FlowEvent::MutationApplied {
            flow_id: id,
            direction,
            actor,
            fields,
        } => {
            assert_eq!(id, flow_id);
            assert_eq!(direction, Direction::ClientToServer);
            assert_eq!(actor, "rule:rewrite-url");
            assert_eq!(fields, vec!["request.url".to_string()]);
        }
        other => panic!("expected a mutation event, got {other:?}"),
    }
}

/// A stage with no matching rule must report the evaluation but never a change: an event claiming
/// a change that did not happen is worse than no event at all.
#[tokio::test]
async fn a_stage_that_matches_nothing_reports_only_the_evaluation() {
    let state = Arc::new(CoreState::new(None).await);
    let mut policy = state.policy_snapshot();
    policy.body_observation = relay_core_api::body_plan::BodyObservation::Prefixed;
    state.update_policy(policy);
    let mut events = state.subscribe_flow_events();

    let rule = Rule {
        id: "post-only".to_string(),
        name: "POST only".to_string(),
        active: true,
        stage: RuleStage::RequestHeaders,
        priority: 0,
        termination: RuleTermination::Continue,
        filter: Filter::Method(relay_core_api::rule::StringMatcher::Exact(
            "POST".to_string(),
        )),
        actions: vec![Action::SetRequestUrl {
            url: "https://example.com/rewritten".to_string(),
        }],
        constraints: None,
    };
    state.set_rules(vec![rule]).await;

    let interceptor = RuleInterceptor::new(state.clone(), state.clone(), state.clone());
    let mut flow = create_test_flow("http://example.com/original", "GET");

    let result = interceptor.on_request_headers(&mut flow).await;
    assert!(matches!(result, InterceptionResult::Continue));

    let event = events
        .try_recv()
        .expect("a non-matching rule must still report that it was evaluated");
    match event {
        relay_core_api::event::FlowEvent::RuleEvaluated {
            rule_id,
            stage,
            matched,
            outcome,
            ..
        } => {
            assert_eq!(rule_id, "post-only");
            assert_eq!(stage, RuleStage::RequestHeaders);
            assert!(!matched);
            assert_eq!(outcome, relay_core_api::rule::RuleOutcome::NotMatched);
        }
        other => panic!("expected a rule evaluation, got {other:?}"),
    }
    assert!(
        events.try_recv().is_err(),
        "a non-matching rule changed nothing, so no mutation event may follow"
    );
}

/// A flow that recorded how it ended produces the matching terminal lifecycle event.
///
/// This is the join the whole chain depends on: the proxy states the reason on the Flow, and the
/// runtime turns it into `Completed`/`Errored`. Deriving the event from `end_time` alone would
/// report every upstream failure and policy drop as a success, and producing nothing would leave
/// `Started`/`Completed`/`Errored` — half the §4-4 model — with no producer.
#[tokio::test]
async fn a_flow_that_recorded_its_ending_publishes_a_terminal_event() {
    use relay_core_api::event::FlowEvent;
    use relay_core_api::flow::FlowUpdate;

    init_crypto();

    let state = Arc::new(CoreState::new(None).await);
    let mut policy = state.policy_snapshot();
    policy.body_observation = relay_core_api::body_plan::BodyObservation::Prefixed;
    state.update_policy(policy);
    let mut events = state.subscribe_flow_events();

    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let upstream_addr = upstream.local_addr().expect("upstream addr");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = upstream.accept().await {
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0u8; 4096];
                if stream.read(&mut buf).await.is_ok() {
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                }
            });
        }
    });

    let dir = std::env::temp_dir().join(format!("relay-core-events-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let config = relay_core_runtime::ProxyConfig::new(0, dir.join("ca.pem"), dir.join("ca.key"));

    // Reserve a port, then release it, so the proxy has a real port to bind.
    let reserved = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("reserve port");
    let port = reserved.local_addr().expect("port").port();
    drop(reserved);
    let mut config = config;
    config.port = port;

    let (sink, mut sink_rx) = tokio::sync::mpsc::channel::<FlowUpdate>(64);
    state
        .spawn_proxy(config, sink, None)
        .expect("the proxy should start");
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

    // Drive one exchange through the proxy.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut client = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .expect("connect proxy");
    let request =
        format!("GET http://{upstream_addr}/probe HTTP/1.1\r\nHost: {upstream_addr}\r\n\r\n");
    client
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut buf = vec![0u8; 4096];
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut buf)).await;

    // The runtime must also forward the flow itself; wait for that before judging the event.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut saw_terminal_flow = false;
    let mut observed: Vec<FlowEvent> = Vec::new();
    while tokio::time::Instant::now() < deadline && !saw_terminal_flow {
        if let Ok(Some(FlowUpdate::Full(flow))) =
            tokio::time::timeout(std::time::Duration::from_millis(200), sink_rx.recv()).await
            && flow.close_reason.is_some()
        {
            saw_terminal_flow = true;
        }
    }
    assert!(
        saw_terminal_flow,
        "the proxy must emit a flow carrying its close reason"
    );

    // The event is published in the pump that drains that same channel, so it is already queued.
    while let Ok(event) = events.try_recv() {
        observed.push(event);
    }

    let terminal: Vec<&FlowEvent> = observed.iter().filter(|e| e.is_terminal()).collect();
    assert_eq!(
        terminal.len(),
        1,
        "one finished exchange must produce exactly one terminal event, got {observed:?}"
    );
    match terminal[0] {
        FlowEvent::Completed { .. } => {}
        other => panic!("a successful exchange must complete, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// The exported metric surface must not advertise capabilities that do not exist.
///
/// `relay_core_proxy_invalid_method_total` and `relay_core_proxy_retry_total` were exported while
/// nothing could ever increment them: `ProxyPolicy::allow_fallback_method` and the retry fields are
/// read by no code path. A Prometheus series that can never move reads as "healthy" rather than as
/// "not implemented", so they are gone; `proxy_invalid_status_total` is kept because it does have a
/// producer.
#[tokio::test]
async fn the_metric_surface_only_advertises_what_can_move() {
    let state = Arc::new(CoreState::new(None).await);
    let text = state.get_metrics_prometheus_text().await;

    for absent in [
        "relay_core_proxy_invalid_method_total",
        "relay_core_proxy_retry_total",
    ] {
        assert!(
            !text.contains(absent),
            "{absent} counts an event no code path can produce and must not be exported"
        );
    }

    assert!(
        text.contains("relay_core_proxy_invalid_status_total"),
        "a metric with a real producer must stay exported"
    );
}

/// Dropped flows inside the proxy were counted at ~20 sites and readable by nobody.
#[tokio::test]
async fn proxy_side_dropped_flows_are_exported() {
    let state = Arc::new(CoreState::new(None).await);

    let before = state.get_metrics_prometheus_text().await;
    let read = |text: &str| -> u64 {
        text.lines()
            .find_map(|line| {
                line.strip_prefix("relay_core_proxy_flows_dropped_total ")
                    .and_then(|v| v.trim().parse().ok())
            })
            .unwrap_or_else(|| panic!("counter must be exported, metrics were:\n{text}"))
    };
    let before_value = read(&before);

    relay_core_lib::metrics::inc_flows_dropped();

    let after = state.get_metrics_prometheus_text().await;
    assert_eq!(
        read(&after),
        before_value + 1,
        "the exported counter must reflect what the proxy actually dropped"
    );
}

/// A request to an endpoint the host excluded must be forwarded but not recorded.
///
/// A desktop host whose UI talks to its own API through the proxy otherwise fills the flow list
/// with its own traffic — noise for the person reading it, and it buries the traffic they care
/// about. This drives a real proxy so the whole path is exercised, not a copy of the filter.
#[tokio::test]
async fn an_excluded_endpoint_is_forwarded_but_not_recorded() {
    init_crypto();

    // An upstream to send the excluded request to.
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let upstream_addr = upstream.local_addr().expect("upstream addr");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = upstream.accept().await {
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0u8; 4096];
                if stream.read(&mut buf).await.is_ok() {
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                }
            });
        }
    });

    let state = Arc::new(CoreState::new(None).await);
    // The upstream itself is the excluded endpoint, which is the shape of the real problem: the
    // host's own API port is just another local endpoint to the proxy.
    state.update_policy(ProxyPolicy {
        capture_exclude: vec![upstream_addr.to_string()],
        ..Default::default()
    });

    let dir = std::env::temp_dir().join(format!("relay-core-exclude-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let reserved = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("reserve port");
    let port = reserved.local_addr().expect("port").port();
    drop(reserved);

    let config = relay_core_runtime::ProxyConfig::new(port, dir.join("ca.pem"), dir.join("ca.key"));
    let (sink, mut sink_rx) = tokio::sync::mpsc::channel::<FlowUpdate>(64);
    state
        .spawn_proxy(config, sink, None)
        .expect("the proxy should start");
    tokio::time::sleep(Duration::from_millis(250)).await;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut client = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .expect("connect proxy");
    client
        .write_all(
            format!(
                "GET http://{upstream_addr}/internal HTTP/1.1\r\nHost: {upstream_addr}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("write request");
    let mut response = vec![0u8; 4096];
    let read = tokio::time::timeout(Duration::from_secs(5), client.read(&mut response))
        .await
        .expect("the request must be answered")
        .expect("read");
    let response = String::from_utf8_lossy(&response[..read]).to_string();
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "an excluded endpoint must still be proxied, got {response:?}"
    );

    tokio::time::sleep(Duration::from_millis(150)).await;

    let recorded: Vec<String> = std::iter::from_fn(|| sink_rx.try_recv().ok())
        .filter_map(|u| match u {
            FlowUpdate::Full(flow) => Some(flow.id.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        recorded.is_empty(),
        "an excluded endpoint must not be recorded, but these flows arrived: {recorded:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A loopback target that is not on the exclude list must be recorded.
///
/// The daemon excludes its own API, MCP, and proxy ports. A local service on any other port is
/// the only upstream available in a restricted environment, so dropping it would make an
/// end-to-end check impossible. This is a different rule from `capture_exclude`: that list names
/// endpoints, and a loopback address by itself is not one.
#[tokio::test]
async fn a_loopback_target_outside_the_exclude_list_is_recorded() {
    init_crypto();

    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let upstream_addr = upstream.local_addr().expect("upstream addr");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = upstream.accept().await {
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0u8; 4096];
                if stream.read(&mut buf).await.is_ok() {
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                }
            });
        }
    });

    let state = Arc::new(CoreState::new(None).await);
    // The shape `exclude_own_endpoints` writes: loopback, but not this upstream's port.
    state.update_policy(ProxyPolicy {
        capture_exclude: vec![
            "127.0.0.1:8082".to_string(),
            "localhost:8082".to_string(),
            "127.0.0.1:18083".to_string(),
            "localhost:18083".to_string(),
        ],
        ..Default::default()
    });

    let dir = std::env::temp_dir().join(format!("relay-core-loopback-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let reserved = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("reserve port");
    let port = reserved.local_addr().expect("port").port();
    drop(reserved);

    let config = relay_core_runtime::ProxyConfig::new(port, dir.join("ca.pem"), dir.join("ca.key"));
    let (sink, mut sink_rx) = tokio::sync::mpsc::channel::<FlowUpdate>(64);
    state
        .spawn_proxy(config, sink, None)
        .expect("the proxy should start");
    tokio::time::sleep(Duration::from_millis(250)).await;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for target in [
        format!("127.0.0.1:{}", upstream_addr.port()),
        format!("localhost:{}", upstream_addr.port()),
    ] {
        let mut client = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .expect("connect proxy");
        client
            .write_all(
                format!("GET http://{target}/health HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .expect("write request");
        let mut response = vec![0u8; 4096];
        let read = tokio::time::timeout(Duration::from_secs(5), client.read(&mut response))
            .await
            .expect("the request must be answered")
            .expect("read");
        let response = String::from_utf8_lossy(&response[..read]).to_string();
        assert!(
            response.starts_with("HTTP/1.1 200"),
            "a loopback target must still be proxied, got {response:?}"
        );
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut urls = Vec::new();
    while tokio::time::Instant::now() < deadline && urls.len() < 2 {
        if let Ok(Some(FlowUpdate::Full(flow))) =
            tokio::time::timeout(Duration::from_millis(200), sink_rx.recv()).await
            && let Layer::Http(http) = &flow.layer
        {
            let url = http.request.url.to_string();
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
    }
    assert!(
        urls.iter().any(|url| url.contains("127.0.0.1")),
        "127.0.0.1 must be recorded, got {urls:?}"
    );
    assert!(
        urls.iter().any(|url| url.contains("localhost")),
        "localhost must be recorded, got {urls:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_grpc_status_trailer_is_on_the_summary() {
    let state = CoreState::new(None).await;
    let mut flow = create_test_flow("http://example.com/pkg.Svc/Call", "POST");
    if let Layer::Http(http) = &mut flow.layer {
        http.response = Some(HttpResponse {
            status: 200,
            status_text: "OK".to_string(),
            version: "HTTP/2".to_string(),
            headers: vec![],
            cookies: vec![],
            body: None,
            trailers: vec![
                ("grpc-status".to_string(), "14".to_string()),
                ("grpc-message".to_string(), "unavailable%20now".to_string()),
            ],
            timing: ResponseTiming {
                time_to_first_byte: None,
                time_to_last_byte: None,
                connect_time_ms: None,
                ssl_time_ms: None,
            },
            sse_events: vec![],
            upstream_certificates: Vec::new(),
        });
    }
    state.upsert_flow(Box::new(flow));
    tokio::time::sleep(Duration::from_millis(40)).await;

    let page = state.search_flows(FlowQuery::default()).await;
    let summary = page
        .iter()
        .find(|item| item.path == "/pkg.Svc/Call")
        .expect("the call is listed");
    assert_eq!(summary.grpc_status, Some(14));
    assert_eq!(summary.grpc_message.as_deref(), Some("unavailable now"));
    assert!(summary.has_error);
}

/// The three typed events that had no producer (roadmap §4-4) are now declared by the proxy and
/// translated by the runtime.
///
/// The distinction this test protects is *who establishes the fact*. The proxy declares a stage where
/// it reaches it and the runtime translates that declaration; §24.8 forbids the alternative — reading
/// "it started" or "headers arrived" out of which fields a later snapshot happens to have populated,
/// which is exactly the inference the typed model exists to remove. So a proxy that stopped declaring
/// stages must make this test fail rather than have the events quietly resume being derived.
#[tokio::test]
async fn an_exchange_declares_its_stages_and_its_body() {
    use relay_core_api::event::FlowEvent;
    use relay_core_api::flow::{Direction, FlowUpdate};

    init_crypto();

    let state = Arc::new(CoreState::new(None).await);
    let mut policy = state.policy_snapshot();
    policy.body_observation = relay_core_api::body_plan::BodyObservation::Prefixed;
    state.update_policy(policy);
    let mut events = state.subscribe_flow_events();

    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let upstream_addr = upstream.local_addr().expect("upstream addr");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = upstream.accept().await {
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0u8; 4096];
                if stream.read(&mut buf).await.is_ok() {
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                }
            });
        }
    });

    let dir = std::env::temp_dir().join(format!("relay-core-stages-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let reserved = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("reserve port");
    let port = reserved.local_addr().expect("port").port();
    drop(reserved);

    let mut config =
        relay_core_runtime::ProxyConfig::new(0, dir.join("ca.pem"), dir.join("ca.key"));
    config.port = port;

    let (sink, mut sink_rx) = tokio::sync::mpsc::channel::<FlowUpdate>(64);
    state
        .spawn_proxy(config, sink, None)
        .expect("the proxy should start");
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut client = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .expect("connect proxy");
    let request =
        format!("GET http://{upstream_addr}/probe HTTP/1.1\r\nHost: {upstream_addr}\r\n\r\n");
    client
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut buf = vec![0u8; 4096];
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut buf)).await;

    // Drain the flow channel so the pump keeps running, and give the events a moment to arrive.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut observed: Vec<FlowEvent> = Vec::new();
    while tokio::time::Instant::now() < deadline {
        while let Ok(update) = sink_rx.try_recv() {
            let _ = update;
        }
        while let Ok(event) = events.try_recv() {
            observed.push(event);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let started = observed
        .iter()
        .filter(|e| matches!(e, FlowEvent::Started { .. }))
        .count();
    assert_eq!(
        started, 1,
        "one exchange must declare that it started exactly once: {observed:?}"
    );

    let directions: Vec<Direction> = observed
        .iter()
        .filter_map(|e| match e {
            FlowEvent::HeadersReceived { direction, .. } => Some(direction.clone()),
            _ => None,
        })
        .collect();
    assert!(
        directions.contains(&Direction::ClientToServer),
        "the request head is known as soon as the flow exists: {observed:?}"
    );
    assert!(
        directions.contains(&Direction::ServerToClient),
        "the response head is a separate stage, declared when the upstream answered: {observed:?}"
    );

    let bodies: Vec<(Direction, u64, bool)> = observed
        .iter()
        .filter_map(|e| match e {
            FlowEvent::BodyChunk {
                direction,
                observed_bytes,
                truncated,
                ..
            } => Some((direction.clone(), *observed_bytes, *truncated)),
            _ => None,
        })
        .collect();
    assert!(
        !bodies.is_empty(),
        "the response body is a declared fact, so a chunk event must follow it: {observed:?}"
    );
    assert!(
        bodies.iter().all(|(_, bytes, _)| *bytes > 0),
        "a chunk event must carry the observed size, not a placeholder: {bodies:?}"
    );

    // And the chain still ends where it did before: adding stages must not disturb the terminal event.
    assert!(
        observed.iter().any(|e| e.is_terminal()),
        "the terminal event must still be published: {observed:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_detail_read_decodes_protobuf_and_the_stored_flow_does_not() {
    let dir = tempfile::tempdir().expect("proto dir");
    std::fs::write(
        dir.path().join("greeter.proto"),
        r#"syntax = "proto3";
package demo.v1;
service Greeter {
  rpc SayHello (HelloRequest) returns (HelloReply);
}
message HelloRequest { string name = 1; int32 id = 2; }
message HelloReply { string message = 1; }
"#,
    )
    .expect("proto");
    let previous = std::env::var_os("RELAY_PROTO_DIR");
    // The process environment is the schema-directory contract. Rust 2024 marks mutation unsafe
    // because other threads may be reading it; this test is the only reader of RELAY_PROTO_DIR.
    unsafe {
        std::env::set_var("RELAY_PROTO_DIR", dir.path());
    }
    struct Restore(Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                match self.0.take() {
                    Some(value) => std::env::set_var("RELAY_PROTO_DIR", value),
                    None => std::env::remove_var("RELAY_PROTO_DIR"),
                }
            }
        }
    }
    let _restore = Restore(previous);

    let state = CoreState::new(None).await;
    let mut flow = create_test_flow("http://grpc.local/demo.v1.Greeter/SayHello", "POST");
    let payload = [0x0a, 0x05, b'r', b'e', b'l', b'a', b'y', 0x10, 0x07];
    let mut framed = vec![0u8];
    framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    framed.extend_from_slice(&payload);
    let headers = vec![("content-type".to_string(), "application/grpc".to_string())];
    let (encoding, content, grpc) =
        relay_core_lib::proxy::body_codec::process_body_with_framing(&framed, &headers);
    if let Layer::Http(http) = &mut flow.layer {
        http.request.headers = headers;
        http.request.body = Some(BodyData {
            encoding,
            content,
            size: framed.len() as u64,
            grpc,
        });
    }
    let id = flow.id.to_string();
    state.upsert_flow(Box::new(flow));
    tokio::time::sleep(Duration::from_millis(40)).await;

    let stored = state.get_flow(id.clone()).await.expect("stored flow");
    let Layer::Http(stored_http) = &stored.layer else {
        panic!("http");
    };
    assert!(
        stored_http
            .request
            .body
            .as_ref()
            .unwrap()
            .grpc
            .as_ref()
            .unwrap()
            .messages[0]
            .decoded
            .is_none(),
        "the stored capture does not carry a protobuf view"
    );

    let detail = relay_core_runtime::services::FlowReadService::get_flow_detail(&state, &id)
        .await
        .expect("detail");
    let Layer::Http(http) = &detail.layer else {
        panic!("http");
    };
    let decoded = http
        .request
        .body
        .as_ref()
        .unwrap()
        .grpc
        .as_ref()
        .unwrap()
        .messages[0]
        .decoded
        .as_ref()
        .expect("detail read decodes the payload");
    assert_eq!(
        decoded.value,
        Some(serde_json::json!({ "name": "relay", "id": 7 }))
    );
}
