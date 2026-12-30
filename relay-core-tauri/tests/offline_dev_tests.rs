use chrono::Utc;
use relay_core_api::flow::{
    BodyData, Direction, Flow, HttpLayer, HttpRequest, HttpResponse, Layer, NetworkInfo,
    ResponseTiming, TransportProtocol, WebSocketLayer, WebSocketMessage,
};
use relay_core_lib::InterceptionResult;
use relay_core_lib::rule::{
    Action, Filter, Rule, RuleOutcome, RuleStage, RuleTermination, RuleTraceSummary, StringMatcher,
    TerminalReason, WebSocketDirection,
};
use relay_core_lib::rule_engine::RuleEngine;
use relay_core_tauri::RelayCoreState;
use relay_core_tauri::commands::{Modification, resume_flow_impl, set_intercept_rule_impl};
use relay_core_tauri::interceptor::InterceptRule;
use std::collections::HashMap;
use tokio::sync::oneshot;
use url::Url;
use uuid::Uuid;

// Helper to create a dummy flow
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
                url: Url::parse(url).unwrap(),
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

fn create_ws_flow(url: &str) -> Flow {
    let mut flow = create_test_flow(url, "GET");
    flow.layer = Layer::WebSocket(WebSocketLayer {
        handshake_request: HttpRequest {
            method: "GET".to_string(),
            url: Url::parse(url).unwrap(),
            version: "HTTP/1.1".to_string(),
            headers: vec![("Upgrade".to_string(), "websocket".to_string())],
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
            body: None,
            trailers: vec![],
            timing: ResponseTiming {
                time_to_first_byte: None,
                time_to_last_byte: None,
                connect_time_ms: None,
                ssl_time_ms: None,
            },
            cookies: vec![],
            sse_events: vec![],
            upstream_certificates: Vec::new(),
        },
        messages: vec![],
        closed: false,
    });
    flow
}

#[test]
fn test_rule_matching_logic() {
    let rule = InterceptRule {
        id: "rule-1".to_string(),
        active: true,
        url_pattern: "example.com".to_string(),
        method: Some("POST".to_string()),
        phase: "request".to_string(),
    };

    // Case 1: Match
    let flow_match = create_test_flow("http://example.com/api", "POST");
    assert!(rule.matches(&flow_match, "request"));

    // Case 2: Mismatch URL
    let flow_mismatch_url = create_test_flow("http://google.com/api", "POST");
    assert!(!rule.matches(&flow_mismatch_url, "request"));

    // Case 3: Mismatch Method
    let flow_mismatch_method = create_test_flow("http://example.com/api", "GET");
    assert!(!rule.matches(&flow_mismatch_method, "request"));

    // Case 4: Mismatch Phase
    assert!(!rule.matches(&flow_match, "response"));

    // Case 5: Regex Match
    let regex_rule = InterceptRule {
        id: "rule-2".to_string(),
        active: true,
        url_pattern: r".*/api/v\d/.*".to_string(), // Matches /api/v1/, /api/v2/
        method: None,
        phase: "both".to_string(),
    };

    let flow_v1 = create_test_flow("http://test.com/api/v1/users", "GET");
    assert!(regex_rule.matches(&flow_v1, "request"));
    assert!(regex_rule.matches(&flow_v1, "response"));

    let flow_v3 = create_test_flow("http://test.com/api/v3/users", "GET");
    assert!(regex_rule.matches(&flow_v3, "request"));

    let flow_no_match = create_test_flow("http://test.com/api/users", "GET");
    assert!(!regex_rule.matches(&flow_no_match, "request"));
}

#[tokio::test]
async fn test_interception_workflow() {
    // 1. Setup State
    let state = RelayCoreState::new_async().await;

    // 2. Add Rule
    let rule = InterceptRule {
        id: "rule-1".to_string(),
        active: true,
        url_pattern: "example.com".to_string(),
        method: None,
        phase: "request".to_string(),
    };
    set_intercept_rule_impl(&state, rule).await.unwrap();

    // 3. Simulate Flow Arrival & Interception
    let flow = create_test_flow("http://example.com/target", "GET");
    let flow_id = flow.id.to_string();

    // Manually register flow in state (simulating proxy loop)
    state.core.upsert_flow(Box::new(flow.clone()));

    // Check if it should match (using the rule logic directly for now, simulating Interceptor::on_request)
    // We already tested rule matching logic above, so we assume the interceptor would catch it.
    // We manually trigger the "Pause" state.

    let (tx, rx) = oneshot::channel();
    let intercept_key = format!("{}:request", flow_id);

    state
        .core
        .register_intercept(intercept_key.clone(), tx)
        .await;

    // 4. Simulate Frontend Resume with Modification
    let mods = Modification {
        method: Some("DELETE".to_string()),
        url: None,
        request_headers: None,
        request_body: None,
        status_code: None,
        response_headers: None,
        response_body: None,
        message_content: None,
    };

    let resume_res = resume_flow_impl(
        &state,
        intercept_key.clone(),
        "continue".to_string(),
        Some(mods),
    )
    .await;
    assert!(resume_res.is_ok());

    // 5. Verify Interceptor received the result
    let result = rx.await.unwrap();
    match result {
        InterceptionResult::ModifiedRequest(req) => {
            assert_eq!(req.method, "DELETE");
        }
        _ => panic!("Expected ModifiedRequest"),
    }

    // 6. Verify pending map is cleared
    let is_pending = state.core.is_intercept_pending(intercept_key.clone()).await;
    assert!(!is_pending);
}

#[tokio::test]
async fn test_websocket_interception_workflow() {
    // 1. Setup State
    let state = RelayCoreState::new_async().await;

    // 2. Add Rule (WebSocket Message Phase)
    let rule = InterceptRule {
        id: "ws-rule".to_string(),
        active: true,
        url_pattern: "socket".to_string(),
        method: None,
        phase: "ws_message".to_string(),
    };
    set_intercept_rule_impl(&state, rule.clone()).await.unwrap();

    // 3. Create WS Flow and Message
    let flow = create_ws_flow("ws://example.com/socket");
    let flow_id = flow.id.to_string();

    // Insert flow first
    state.core.upsert_flow(Box::new(flow.clone()));

    // Verify rule matches
    assert!(rule.matches(&flow, "ws_message"));

    let msg = WebSocketMessage {
        id: Uuid::new_v4(),
        timestamp: Utc::now(),
        direction: Direction::ClientToServer,
        content: BodyData {
            encoding: "text".to_string(),
            content: "ping".to_string(),
            size: 4,
            grpc: None,
        },
        opcode: "Text".to_string(),
    };
    let msg_id = msg.id.to_string();
    let intercept_key = format!("{}:ws_msg:{}", flow_id, msg_id);

    // 4. Simulate Pause State
    let (tx, rx) = oneshot::channel();
    state
        .core
        .register_intercept(intercept_key.clone(), tx)
        .await;

    // Also set pending ws message
    state
        .core
        .set_pending_ws_message(intercept_key.clone(), msg.clone())
        .await;

    // 5. Resume with Modification
    let mods = Modification {
        method: None,
        url: None,
        request_headers: None,
        request_body: None,
        status_code: None,
        response_headers: None,
        response_body: None,
        message_content: Some("pong-modified".to_string()),
    };

    let resume_res = resume_flow_impl(
        &state,
        intercept_key.clone(),
        "continue".to_string(),
        Some(mods),
    )
    .await;
    assert!(resume_res.is_ok());

    // 6. Verify Result
    let result = rx.await.unwrap();
    match result {
        InterceptionResult::ModifiedMessage(new_msg) => {
            assert_eq!(new_msg.content.content, "pong-modified");
        }
        _ => panic!("Expected ModifiedMessage"),
    }
}

#[tokio::test]
async fn test_rule_engine_full_link_assertion() {
    // 1. Setup Rule (Modify Header)
    let rule = Rule {
        id: "rule-full-link".to_string(),
        name: "Full Link Test".to_string(),
        active: true,
        stage: RuleStage::RequestHeaders,
        priority: 1,
        termination: RuleTermination::Continue,
        filter: Filter::Url(StringMatcher::Contains("example.com".to_string())),
        actions: vec![Action::AddRequestHeader {
            name: "X-Trace-Test".to_string(),
            value: "verified".to_string(),
        }],
        constraints: None,
    };

    // 2. Setup Engine
    let engine = RuleEngine::new(vec![rule], vec![], None, None);

    // 3. Setup Flow
    let mut flow = create_test_flow("http://example.com/api/test", "GET");
    let flow_id = flow.id;

    // 4. Execute
    let ctx = engine.execute(RuleStage::RequestHeaders, &mut flow).await;

    // 5. Verify Flow Mutation
    if let Layer::Http(http) = &flow.layer {
        let header_val = http
            .request
            .headers
            .iter()
            .find(|(k, _)| k == "X-Trace-Test")
            .map(|(_, v)| v.as_str());
        assert_eq!(
            header_val,
            Some("verified"),
            "Flow mutation failed: Header not found or incorrect"
        );
    } else {
        panic!("Invalid flow layer");
    }

    // 6. Verify Trace (Full Link Assertion)
    // Expect: 1 event, Rule Match, Action Executed, Outcome Success
    assert_eq!(ctx.trace.len(), 1, "Expected 1 trace event");
    let event = &ctx.trace[0];
    assert_eq!(event.rule_id, "rule-full-link");
    assert_eq!(event.stage, RuleStage::RequestHeaders);

    if let RuleOutcome::MatchedAndExecuted = &event.outcome {
        // Success
    } else {
        panic!("Rule execution failed: {:?}", event.outcome);
    }

    match &ctx.summary {
        RuleTraceSummary::Modified { rule_ids } => {
            assert_eq!(rule_ids.len(), 1);
            assert_eq!(rule_ids[0], "rule-full-link");
        }
        _ => panic!("Expected Modified summary, got {:?}", ctx.summary),
    }

    println!(
        "Offline Link Assertion Passed: Flow mutated and Trace verified for Flow ID {}",
        flow_id
    );
}

#[tokio::test]
async fn test_rule_engine_binary_websocket_mock() {
    // 1. Setup Rule (Mock WS Message)
    let rule = Rule {
        id: "rule-ws-mock".to_string(),
        name: "WS Mock Test".to_string(),
        active: true,
        stage: RuleStage::WebSocketMessage,
        priority: 1,
        termination: RuleTermination::Stop,
        filter: Filter::WebSocketMessage(StringMatcher::Contains("base64_content".to_string())),
        actions: vec![Action::MockWebSocketMessage {
            direction: WebSocketDirection::Incoming,
            message: "mocked_text".to_string(),
        }],
        constraints: None,
    }; // 2. Setup Engine
    let engine = RuleEngine::new(vec![rule], vec![], None, None);

    // 2. Setup WS Flow with Binary Message
    let mut flow = create_ws_flow("ws://example.com/socket");
    if let Layer::WebSocket(ws) = &mut flow.layer {
        ws.messages.push(WebSocketMessage {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            direction: Direction::ServerToClient,
            content: BodyData {
                encoding: "base64".to_string(),
                content: "base64_content".to_string(),
                size: 14,
                grpc: None,
            },
            opcode: "Binary".to_string(),
        });
    }

    // 3. Execute
    let ctx = engine.execute(RuleStage::WebSocketMessage, &mut flow).await;

    // 4. Verify Flow Mutation
    if let Layer::WebSocket(ws) = &flow.layer {
        let msg = ws.messages.last().unwrap();
        assert_eq!(msg.content.content, "mocked_text");
        assert_eq!(msg.content.encoding, "utf-8");
        assert_eq!(msg.opcode, "Text", "Opcode should be updated to Text");
    } else {
        panic!("Invalid flow layer");
    }

    // 5. Verify Trace
    assert_eq!(ctx.trace.len(), 1);
    let event = &ctx.trace[0];
    if let RuleOutcome::MatchedAndTerminated = &event.outcome {
        // Outcome is correct
    } else {
        panic!("Rule execution failed: {:?}", event.outcome);
    }

    match &ctx.summary {
        RuleTraceSummary::Terminated { reason, .. } => {
            assert_eq!(reason, &TerminalReason::Mock);
        }
        _ => panic!("Expected Terminated summary, got {:?}", ctx.summary),
    }
}

#[tokio::test]
async fn test_rule_engine_websocket_modification() {
    use relay_core_lib::rule::WebSocketDirection;

    // 1. Setup Rule (Mock WS Message)
    let rule = Rule {
        id: "rule-ws-mod".to_string(),
        name: "WS Modification Test".to_string(),
        active: true,
        stage: RuleStage::WebSocketMessage,
        priority: 1,
        termination: RuleTermination::Continue,
        filter: Filter::Url(StringMatcher::Contains("socket".to_string())),
        actions: vec![Action::MockWebSocketMessage {
            direction: WebSocketDirection::Outgoing,
            message: "mocked-message".to_string(),
        }],
        constraints: None,
    };

    // 2. Setup Engine
    let engine = RuleEngine::new(vec![rule], vec![], None, None);

    // 3. Setup Flow
    let mut flow = create_ws_flow("ws://example.com/socket");
    let flow_id = flow.id;

    // Add a message to be modified
    let msg = WebSocketMessage {
        id: Uuid::new_v4(),
        timestamp: Utc::now(),
        direction: Direction::ClientToServer,
        content: BodyData {
            encoding: "text".to_string(),
            content: "original".to_string(),
            size: 8,
            grpc: None,
        },
        opcode: "Text".to_string(),
    };
    if let Layer::WebSocket(ws) = &mut flow.layer {
        ws.messages.push(msg);
    }

    // 4. Execute
    let ctx = engine.execute(RuleStage::WebSocketMessage, &mut flow).await;

    // 5. Verify Flow Mutation
    if let Layer::WebSocket(ws) = &flow.layer {
        let last_msg = ws.messages.last().unwrap();
        assert_eq!(last_msg.content.content, "mocked-message");
        // Direction should be ClientToServer (Outgoing)
        matches!(last_msg.direction, Direction::ClientToServer);
    } else {
        panic!("Invalid flow layer");
    }

    // 6. Verify Trace
    assert_eq!(ctx.trace.len(), 1, "Expected 1 trace event");
    let event = &ctx.trace[0];
    assert_eq!(event.rule_id, "rule-ws-mod");

    if let RuleOutcome::MatchedAndTerminated = &event.outcome {
        // Success
    } else {
        panic!("Rule execution failed: {:?}", event.outcome);
    }

    // Verify Termination Reason
    if let RuleTraceSummary::Terminated { reason, .. } = &ctx.summary {
        match reason {
            TerminalReason::Mock => {}
            _ => panic!("Expected Mock termination reason, got {:?}", reason),
        }
    } else {
        panic!("Expected Terminated summary, got {:?}", ctx.summary);
    }

    println!(
        "WebSocket Rule Engine Assertion Passed: Message mocked and Trace verified for Flow ID {}",
        flow_id
    );
}

#[tokio::test]
async fn test_rule_engine_websocket_mock() {
    use relay_core_lib::rule::WebSocketDirection;

    // 1. Setup Rule (Mock WS Message)
    let rule = Rule {
        id: "rule-ws-mock".to_string(),
        name: "WS Mock Test".to_string(),
        active: true,
        stage: RuleStage::WebSocketMessage,
        priority: 1,
        termination: RuleTermination::Stop,
        filter: Filter::WebSocketMessage(StringMatcher::Contains("ping".to_string())),
        actions: vec![Action::MockWebSocketMessage {
            direction: WebSocketDirection::Outgoing,
            message: "pong-mocked".to_string(),
        }],
        constraints: None,
    };

    // 2. Setup Engine
    let engine = RuleEngine::new(vec![rule], vec![], None, None);

    // 3. Setup Flow
    let mut flow = create_ws_flow("ws://example.com/socket");

    // Add a message to the flow
    if let Layer::WebSocket(ws) = &mut flow.layer {
        ws.messages.push(WebSocketMessage {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            direction: Direction::ClientToServer,
            content: BodyData {
                encoding: "text".to_string(),
                content: "ping-original".to_string(),
                size: 13,
                grpc: None,
            },
            opcode: "Text".to_string(),
        });
    }

    // 4. Execute
    let ctx = engine.execute(RuleStage::WebSocketMessage, &mut flow).await;

    // 5. Verify Flow Mutation
    if let Layer::WebSocket(ws) = &flow.layer {
        let msg = ws.messages.last().expect("Message should exist");
        assert_eq!(
            msg.content.content, "pong-mocked",
            "Message content mismatch"
        );
        assert_eq!(
            msg.direction,
            Direction::ClientToServer,
            "Message direction mismatch"
        ); // Outgoing -> ClientToServer
    } else {
        panic!("Invalid flow layer");
    }

    // 6. Verify Trace
    assert_eq!(ctx.trace.len(), 1, "Expected 1 trace event");
    let event = &ctx.trace[0];
    assert_eq!(event.rule_id, "rule-ws-mock");
    assert_eq!(event.stage, RuleStage::WebSocketMessage);

    match &ctx.summary {
        RuleTraceSummary::Terminated { rule_id, reason } => {
            assert_eq!(rule_id, "rule-ws-mock");
            assert_eq!(reason, &relay_core_lib::rule::TerminalReason::Mock);
        }
        _ => panic!("Expected Terminated(Mock) summary, got {:?}", ctx.summary),
    }

    println!("WS Mock Assertion Passed");
}

#[test]
fn test_intercept_rule_conversion() {
    use relay_core_lib::rule::{Action, Filter, RuleStage, StringMatcher};
    use relay_core_runtime::rule::InterceptRule;

    let intercept_rule = InterceptRule {
        id: "legacy-rule-1".to_string(),
        active: true,
        url_pattern: "example.com".to_string(),
        method: Some("POST".to_string()),
        phase: "request".to_string(),
    };

    let rules = intercept_rule.to_rules();
    assert_eq!(rules.len(), 1);

    let rule = &rules[0];
    assert_eq!(rule.stage, RuleStage::RequestHeaders);
    assert_eq!(rule.actions.len(), 1);
    assert!(matches!(rule.actions[0], Action::Inspect));

    match &rule.filter {
        Filter::And(filters) => {
            assert_eq!(filters.len(), 2);
            // Check URL filter
            match &filters[0] {
                Filter::Url(StringMatcher::Regex(s)) => assert_eq!(s, "example.com"),
                _ => panic!("Expected URL Regex filter"),
            }
            // Check Method filter
            match &filters[1] {
                Filter::Method(StringMatcher::Exact(s)) => assert_eq!(s, "POST"),
                _ => panic!("Expected Method Exact filter"),
            }
        }
        _ => panic!("Expected And filter"),
    }
}

#[tokio::test]
async fn test_rule_engine_inspect_action() {
    use relay_core_lib::rule::{
        Action, Filter, Rule, RuleStage, RuleTermination, RuleTraceSummary, StringMatcher,
        TerminalReason,
    };
    use relay_core_lib::rule_engine::RuleEngine;

    // 1. Setup Rule (Inspect)
    let rule = Rule {
        id: "rule-inspect".to_string(),
        name: "Inspect Test".to_string(),
        active: true,
        stage: RuleStage::RequestHeaders,
        priority: 1,
        termination: RuleTermination::Continue, // Inspect usually terminates, but let's see engine behavior
        filter: Filter::Url(StringMatcher::Contains("example.com".to_string())),
        actions: vec![Action::Inspect],
        constraints: None,
    };

    // 2. Setup Engine
    let engine = RuleEngine::new(vec![rule], vec![], None, None);

    // 3. Setup Flow
    let mut flow = create_test_flow("http://example.com/api/test", "GET");

    // 4. Execute
    let ctx = engine.execute(RuleStage::RequestHeaders, &mut flow).await;

    // 5. Verify Termination
    match &ctx.summary {
        RuleTraceSummary::Terminated { rule_id, reason } => {
            assert_eq!(rule_id, "rule-inspect");
            assert_eq!(reason, &TerminalReason::Inspect);
        }
        _ => panic!(
            "Expected Terminated(Inspect) summary, got {:?}",
            ctx.summary
        ),
    }
}

#[tokio::test]
async fn test_tauri_har_import_export_and_inspect_roundtrip() {
    use relay_core_api::inspector::InspectedContent;
    use relay_core_tauri::commands::{
        clear_captured_flows_impl, export_har_impl, import_har_impl, inspect_flow_impl,
        search_flows_impl,
    };

    let state = RelayCoreState::new_async().await;
    let har = serde_json::json!({
        "log": {
            "version": "1.2",
            "creator": { "name": "test", "version": "1.0" },
            "entries": [{
                "startedDateTime": "2026-12-30T10:00:00Z",
                "time": 42,
                "request": {
                    "method": "POST",
                    "url": "https://api.example.com/graphql",
                    "httpVersion": "HTTP/1.1",
                    "headers": [{ "name": "Content-Type", "value": "application/json" }],
                    "queryString": [],
                    "cookies": [],
                    "postData": {
                        "mimeType": "application/json",
                        "text": "{\"operationName\":\"GetUser\",\"query\":\"query GetUser { user { id } }\",\"variables\":{\"id\":1}}"
                    }
                },
                "response": {
                    "status": 200,
                    "statusText": "OK",
                    "httpVersion": "HTTP/1.1",
                    "headers": [{ "name": "Content-Type", "value": "application/json" }],
                    "cookies": [],
                    "content": {
                        "size": 25,
                        "mimeType": "application/json",
                        "text": "{\"data\":{\"user\":{\"id\":1}}}"
                    }
                },
                "timings": { "wait": 30, "receive": 12 }
            }]
        }
    });

    let summary = import_har_impl(&state, &har)
        .await
        .expect("HAR import should succeed");
    assert_eq!(summary.imported, 1);
    assert_eq!(summary.skipped, 0);
    let flow_id = summary.flow_ids[0].clone();

    let found = search_flows_impl(&state, None).await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, flow_id);

    let inspected = inspect_flow_impl(&state, flow_id.clone())
        .await
        .expect("inspect_flow should succeed");
    assert_eq!(inspected.flow_id, flow_id);
    assert!(matches!(
        inspected.request.as_ref().map(|r| &r.content),
        Some(InspectedContent::GraphqlRequest { .. })
    ));
    assert!(matches!(
        inspected.response.as_ref().map(|r| &r.content),
        Some(InspectedContent::GraphqlResponse { has_data: true, .. })
    ));

    let exported = export_har_impl(&state, Some(flow_id.clone()), None)
        .await
        .expect("export_har should succeed");
    assert_eq!(exported["log"]["entries"].as_array().map(Vec::len), Some(1));

    let (removed_flows, _) = clear_captured_flows_impl(&state)
        .await
        .expect("clear_captured_flows should succeed");
    assert!(removed_flows >= 1 || search_flows_impl(&state, None).await.is_empty());
    assert!(search_flows_impl(&state, None).await.is_empty());
}

#[tokio::test]
async fn test_tauri_explain_flow_rules_and_server_replay() {
    use relay_core_tauri::commands::{
        ServerReplayOptions, explain_flow_rules_impl, get_flow_rule_trace_impl, list_rules_impl,
        rollback_rule_transaction_impl, server_replay_flow_impl,
    };

    let state = RelayCoreState::new_async().await;
    let mut flow = create_test_flow("https://shop.example.com/v1/cart", "GET");
    if let Layer::Http(ref mut http) = flow.layer {
        http.response = Some(HttpResponse {
            status: 200,
            status_text: "OK".to_string(),
            version: "HTTP/1.1".to_string(),
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            cookies: vec![],
            body: Some(BodyData {
                encoding: "utf8".to_string(),
                content: "{\"items\":3}".to_string(),
                size: 11,
                grpc: None,
            }),
            trailers: vec![],
            timing: ResponseTiming {
                time_to_first_byte: Some(10),
                time_to_last_byte: Some(25),
                connect_time_ms: None,
                ssl_time_ms: None,
            },
            sse_events: vec![],
            upstream_certificates: vec![],
        });
    }
    let flow_id = flow.id.to_string();
    state.core.upsert_flow(Box::new(flow));
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    let candidate_rule = Rule {
        id: "dry-run-header".to_string(),
        name: "Dry Run Add Header".to_string(),
        active: true,
        stage: RuleStage::RequestHeaders,
        priority: 10,
        termination: RuleTermination::Continue,
        filter: Filter::Url(StringMatcher::Contains("/v1/cart".to_string())),
        actions: vec![Action::AddRequestHeader {
            name: "X-Dry-Run".to_string(),
            value: "1".to_string(),
        }],
        constraints: None,
    };

    let diff = explain_flow_rules_impl(&state, flow_id.clone(), Some(vec![candidate_rule]))
        .await
        .expect("explain_flow_rules should succeed");
    assert!(diff.dry_run);
    assert!(diff.has_changes);
    assert_eq!(diff.matched_rules, vec!["dry-run-header".to_string()]);

    let trace = get_flow_rule_trace_impl(&state, flow_id.clone())
        .await
        .expect("get_flow_rule_trace should succeed");
    assert!(trace.events.is_empty());

    let replay = server_replay_flow_impl(
        &state,
        flow_id.clone(),
        Some(ServerReplayOptions {
            temporary: true,
            ttl_secs: Some(120),
            ..Default::default()
        }),
    )
    .await
    .expect("server_replay_flow should succeed");
    assert!(replay.temporary);
    assert_eq!(replay.status, 200);
    let tx_id = replay
        .transaction_id
        .expect("temporary server replay should create a transaction");
    assert!(
        list_rules_impl(&state)
            .await
            .iter()
            .any(|r| r.id == replay.rule_id)
    );

    let rolled = rollback_rule_transaction_impl(&state, &tx_id)
        .await
        .expect("rollback should remove temporary server replay rule");
    assert!(rolled.removed_rule_ids.contains(&replay.rule_id));
    assert!(list_rules_impl(&state).await.is_empty());
}

#[tokio::test]
async fn test_tauri_rule_transactions_begin_commit_rollback() {
    use relay_core_tauri::commands::{
        begin_rule_transaction_impl, commit_rule_transaction_impl, delete_rule_impl,
        list_rule_transactions_impl, list_rules_impl, rollback_rule_transaction_impl,
        upsert_rule_impl,
    };

    let state = RelayCoreState::new_async().await;
    let base_rule = Rule {
        id: "r-base".to_string(),
        name: "Base".to_string(),
        active: true,
        stage: RuleStage::RequestHeaders,
        priority: 10,
        termination: RuleTermination::Continue,
        filter: Filter::Url(StringMatcher::Contains("example.com".to_string())),
        actions: vec![Action::Tag {
            key: "env".to_string(),
            value: "base".to_string(),
        }],
        constraints: None,
    };
    upsert_rule_impl(&state, base_rule.clone())
        .await
        .expect("upsert base rule");

    // 1. Begin temporary overwrite & rollback restores original
    let mut temp_override = base_rule.clone();
    temp_override.name = "Temporary Override".to_string();
    let tx = begin_rule_transaction_impl(
        &state,
        vec![temp_override],
        Some(60),
        Some("canary".to_string()),
    )
    .await
    .expect("begin tx");
    assert_eq!(list_rule_transactions_impl(&state).len(), 1);
    assert_eq!(list_rules_impl(&state).await[0].name, "Temporary Override");

    let rolled = rollback_rule_transaction_impl(&state, &tx.transaction_id)
        .await
        .expect("rollback tx");
    assert_eq!(rolled.restored_rule_ids, vec!["r-base".to_string()]);
    assert_eq!(list_rules_impl(&state).await[0].name, "Base");
    assert!(list_rule_transactions_impl(&state).is_empty());

    // 2. Begin temporary new rule & commit promotes it permanently
    let mut temp_new = base_rule;
    temp_new.id = "r-promoted".to_string();
    let tx2 = begin_rule_transaction_impl(&state, vec![temp_new], Some(60), None)
        .await
        .expect("begin tx2");
    commit_rule_transaction_impl(&state, &tx2.transaction_id)
        .await
        .expect("commit tx2");
    assert!(list_rule_transactions_impl(&state).is_empty());
    assert!(
        list_rules_impl(&state)
            .await
            .iter()
            .any(|r| r.id == "r-promoted")
    );
    assert!(
        delete_rule_impl(&state, "r-promoted")
            .await
            .expect("delete promoted rule")
    );
}

#[tokio::test]
async fn test_tauri_analyze_traffic_clusters_endpoints() {
    use relay_core_tauri::commands::analyze_traffic_impl;

    let state = RelayCoreState::new_async().await;
    for (path, status, ms) in [
        ("/v1/users/101", 200u16, 12i64),
        ("/v1/users/202", 503u16, 180i64),
        ("/v1/health", 200u16, 4i64),
    ] {
        let mut flow = create_test_flow(&format!("https://api.example.com{path}"), "GET");
        flow.end_time = Some(flow.start_time + chrono::Duration::milliseconds(ms));
        if let Layer::Http(ref mut http) = flow.layer {
            http.response = Some(HttpResponse {
                status,
                status_text: "OK".to_string(),
                version: "HTTP/1.1".to_string(),
                headers: vec![],
                cookies: vec![],
                body: None,
                trailers: vec![],
                timing: ResponseTiming {
                    time_to_first_byte: Some(ms as u64),
                    time_to_last_byte: Some(ms as u64),
                    connect_time_ms: None,
                    ssl_time_ms: None,
                },
                sse_events: vec![],
                upstream_certificates: vec![],
            });
        }
        state.core.upsert_flow(Box::new(flow));
    }
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;

    let analysis = analyze_traffic_impl(&state, None, None, Some(100), Some(10)).await;
    assert_eq!(analysis.total_flows, 3);
    assert_eq!(analysis.error_flows, 1);
    assert_eq!(analysis.status_buckets.s2xx, 2);
    assert_eq!(analysis.status_buckets.s5xx, 1);
    assert_eq!(analysis.top_failing_endpoints.len(), 1);
    assert_eq!(
        analysis.top_failing_endpoints[0].path_template,
        "/v1/users/{id}"
    );
    assert_eq!(analysis.top_failing_endpoints[0].count, 2);
}

#[tokio::test]
async fn test_tauri_managed_listeners_start_list_conflict_stop() {
    use relay_core_runtime::services::{ListenerMode, ListenerStartRequest, ListenerState};
    use relay_core_tauri::commands::{
        list_listeners_impl, start_listener_impl, stop_listener_impl,
    };

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let dir = tempfile::tempdir().expect("tempdir");
    let state = RelayCoreState::new_async().await;
    assert!(list_listeners_impl(&state).is_empty());

    let started = start_listener_impl(
        &state,
        ListenerStartRequest {
            id: "desktop-rev".to_string(),
            port: 0,
            mode: ListenerMode::Reverse {
                upstream: "http://127.0.0.1:9999".to_string(),
                preserve_host: true,
                tls: false,
                tls_domain: None,
                tls_cert: None,
                tls_key: None,
            },
            ca_cert: Some(dir.path().join("ca_cert.pem")),
            ca_key: Some(dir.path().join("ca_key.pem")),
        },
    )
    .await
    .expect("start_listener should succeed");
    assert_eq!(started.id, "desktop-rev");
    assert_eq!(started.state, ListenerState::Running);
    assert!(started.port > 0);
    assert_eq!(list_listeners_impl(&state).len(), 1);

    // Duplicate id rejected
    let dup = start_listener_impl(
        &state,
        ListenerStartRequest {
            id: "desktop-rev".to_string(),
            port: 0,
            mode: ListenerMode::Forward,
            ca_cert: Some(dir.path().join("ca_cert.pem")),
            ca_key: Some(dir.path().join("ca_key.pem")),
        },
    )
    .await;
    assert!(dup.is_err(), "duplicate listener id must be rejected");

    let stopped = stop_listener_impl(&state, "desktop-rev").expect("stop_listener should succeed");
    assert_eq!(stopped.state, ListenerState::Stopped);
}

#[tokio::test]
async fn test_tauri_policy_supports_mtls_and_tls_key_log() {
    use relay_core_api::policy::{ClientCertRule, ProxyPolicyPatch, TlsPolicy, UpstreamTlsPolicy};
    use relay_core_lib::tls::CertificateAuthority;
    use relay_core_tauri::commands::{get_policy_impl, patch_policy_impl};
    use std::path::PathBuf;

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let state = RelayCoreState::new_async().await;

    // 1. Missing PEM files must be rejected explicitly rather than silently dropped.
    let bad = patch_policy_impl(
        &state,
        ProxyPolicyPatch {
            redaction: None,
            tls: None,
            upstream_tls: Some(UpstreamTlsPolicy {
                client_certs: vec![ClientCertRule {
                    host: "*.corp.internal".to_string(),
                    cert_path: PathBuf::from("/nonexistent/client.pem"),
                    key_path: PathBuf::from("/nonexistent/client-key.pem"),
                }],
                ..Default::default()
            }),
            upstream: None,
            retention: None,
        },
    );
    assert!(bad.is_err(), "missing mTLS PEM paths must fail validation");

    // 2. Valid PEM cert/key pair + TLS key_log_path round-trip cleanly.
    let dir = tempfile::tempdir().expect("tempdir");
    let cert_path = dir.path().join("client.pem");
    let key_path = dir.path().join("client-key.pem");
    let _ca = CertificateAuthority::load_or_create(&cert_path, &key_path)
        .expect("generate valid test PEM pair");

    let key_log = dir.path().join("sslkeylog.txt");
    patch_policy_impl(
        &state,
        ProxyPolicyPatch {
            redaction: None,
            tls: Some(TlsPolicy {
                passthrough_hosts: vec!["pinned.example.com".to_string()],
                drop_hosts: vec![],
                key_log_path: Some(key_log.clone()),
            }),
            upstream_tls: Some(UpstreamTlsPolicy {
                client_certs: vec![ClientCertRule {
                    host: "*.corp.internal".to_string(),
                    cert_path,
                    key_path,
                }],
                ..Default::default()
            }),
            upstream: None,
            retention: None,
        },
    )
    .expect("valid mTLS + TLS key log patch should succeed");

    let policy = get_policy_impl(&state);
    assert_eq!(policy.tls.key_log_path, Some(key_log));
    assert_eq!(policy.upstream_tls.client_certs.len(), 1);
    assert_eq!(policy.upstream_tls.client_certs[0].host, "*.corp.internal");
}
