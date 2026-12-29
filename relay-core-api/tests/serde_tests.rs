use chrono::Utc;
use relay_core_api::flow::{
    BodyData, Direction, Flow, FlowUpdate, HttpLayer, HttpRequest, Layer, NetworkInfo,
    TransportProtocol, WebSocketMessage,
};
use relay_core_api::policy::{
    ProxyPolicy, ProxyPolicyPatch, QuicMode, RedactionPolicyPatch, TransparentLogLevel,
};
use relay_core_api::rule::{Action, Filter, Rule, RuleStage, RuleTermination, StringMatcher};
use serde_json::json;
use url::Url;
use uuid::Uuid;

fn sample_flow() -> Flow {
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
                url: Url::parse("http://example.com/api").expect("invalid url"),
                version: "HTTP/1.1".to_string(),
                headers: vec![("accept".to_string(), "application/json".to_string())],
                cookies: vec![],
                query: vec![("q".to_string(), "1".to_string())],
                body: None,
                trailers: Vec::new(),
            },
            response: None,
            error: None,
        }),
        tags: vec!["test".to_string()],
        meta: std::collections::HashMap::from([("internal".to_string(), "yes".to_string())]),
        resilience_trace: None,
        rule_variables: std::collections::HashMap::new(),
        matched_rules: vec![],
        connection_id: None,
        parent_flow_id: None,
        protocol_stack: vec![],
    }
}

#[test]
fn test_flow_roundtrip_and_meta_skip() {
    let flow = sample_flow();
    let serialized = serde_json::to_value(&flow).expect("serialize flow failed");

    assert!(
        serialized.get("meta").is_none(),
        "meta should be skipped in serialization"
    );

    let parsed: Flow = serde_json::from_value(serialized).expect("deserialize flow failed");
    match parsed.layer {
        Layer::Http(http) => {
            assert_eq!(http.request.method, "GET");
            assert_eq!(http.request.url.as_str(), "http://example.com/api");
        }
        _ => panic!("expected http layer"),
    }
}

#[test]
fn test_flow_update_tagged_serialization() {
    let update = FlowUpdate::HttpBody {
        flow_id: "flow-1".to_string(),
        direction: relay_core_api::flow::Direction::ClientToServer,
        truncated: false,
        body: BodyData {
            encoding: "utf-8".to_string(),
            content: "hello".to_string(),
            size: 5,
            grpc: None,
        },
    };

    let value = serde_json::to_value(update).expect("serialize FlowUpdate failed");
    assert_eq!(value["type"], "HttpBody");
    assert_eq!(value["data"]["flow_id"], "flow-1");
}

#[test]
fn test_flow_update_websocket_message_roundtrip() {
    let msg = WebSocketMessage {
        id: Uuid::new_v4(),
        timestamp: Utc::now(),
        direction: Direction::ServerToClient,
        content: BodyData {
            encoding: "utf-8".to_string(),
            content: "pong".to_string(),
            size: 4,
            grpc: None,
        },
        opcode: "Text".to_string(),
    };
    let update = FlowUpdate::WebSocketMessage {
        flow_id: "flow-ws-1".to_string(),
        message: msg.clone(),
    };

    let value = serde_json::to_value(&update).expect("serialize ws update failed");
    assert_eq!(value["type"], "WebSocketMessage");
    assert_eq!(value["data"]["flow_id"], "flow-ws-1");
    assert_eq!(value["data"]["message"]["content"]["content"], "pong");

    let parsed: FlowUpdate = serde_json::from_value(value).expect("deserialize ws update failed");
    match parsed {
        FlowUpdate::WebSocketMessage { flow_id, message } => {
            assert_eq!(flow_id, "flow-ws-1");
            assert_eq!(message.direction, Direction::ServerToClient);
            assert_eq!(message.content.content, "pong");
            assert_eq!(message.opcode, "Text");
            assert_eq!(message.content.size, msg.content.size);
        }
        other => panic!("expected websocket message update, got {:?}", other),
    }
}

#[test]
fn test_proxy_policy_defaults_via_deserialize() {
    let policy: ProxyPolicy = serde_json::from_value(json!({})).expect("deserialize policy failed");

    assert!(policy.strict_http_semantics);
    assert!(!policy.enable_retry);
    assert_eq!(policy.max_retries, 3);
    assert_eq!(policy.request_timeout_ms, 30_000);
    assert_eq!(policy.max_body_size, 10 * 1024 * 1024);
    assert_eq!(policy.transparent_log_level, TransparentLogLevel::Info);
    assert_eq!(policy.quic_mode, QuicMode::Downgrade);
    // Redaction is on by default: an omitted policy must not mean "serve credentials verbatim".
    assert!(
        policy.redaction.enabled,
        "a default policy must redact sensitive headers and query keys"
    );
    // Bodies stay opt-in, because redacting them changes payload content that rules and scripts may
    // legitimately need.
    assert!(!policy.redaction.redact_bodies);
    assert!(
        policy
            .redaction
            .sensitive_header_names
            .contains(&"authorization".to_string())
    );
    assert!(
        policy
            .redaction
            .sensitive_query_keys
            .contains(&"token".to_string())
    );
}

#[test]
fn test_proxy_policy_default_matches_empty_deserialize() {
    let from_default = ProxyPolicy::default();
    let from_deser: ProxyPolicy =
        serde_json::from_value(json!({})).expect("deserialize policy failed");

    assert_eq!(
        from_default.strict_http_semantics,
        from_deser.strict_http_semantics
    );
    assert_eq!(
        from_default.allow_fallback_method,
        from_deser.allow_fallback_method
    );
    assert_eq!(
        from_default.allow_fallback_status,
        from_deser.allow_fallback_status
    );
    assert_eq!(from_default.enable_retry, from_deser.enable_retry);
    assert_eq!(
        from_default.retry_idempotent_only,
        from_deser.retry_idempotent_only
    );
    assert_eq!(from_default.max_retries, from_deser.max_retries);
    assert_eq!(from_default.sandbox_root, from_deser.sandbox_root);
    assert_eq!(
        from_default.max_local_file_bytes,
        from_deser.max_local_file_bytes
    );
    assert_eq!(from_default.max_body_size, from_deser.max_body_size);
    assert_eq!(
        from_default.body_observation, from_deser.body_observation,
        "omitting body_observation in JSON must match ProxyPolicy::default() (Off)"
    );
    assert_eq!(
        from_deser.body_observation,
        relay_core_api::body_plan::BodyObservation::Off
    );
    assert_eq!(
        from_default.request_timeout_ms,
        from_deser.request_timeout_ms
    );
    assert_eq!(
        from_default.transparent_enabled,
        from_deser.transparent_enabled
    );
    assert_eq!(
        from_default.transparent_require_original_dst,
        from_deser.transparent_require_original_dst
    );
    assert_eq!(
        from_default.transparent_allow_host_fallback,
        from_deser.transparent_allow_host_fallback
    );
    assert_eq!(
        from_default.transparent_reject_loopback_target,
        from_deser.transparent_reject_loopback_target
    );
    assert_eq!(
        from_default.transparent_log_level,
        from_deser.transparent_log_level
    );
    assert_eq!(from_default.quic_mode, from_deser.quic_mode);
    assert_eq!(
        from_default.quic_downgrade_clear_cache,
        from_deser.quic_downgrade_clear_cache
    );
    assert_eq!(from_default.redaction, from_deser.redaction);
}

#[test]
fn test_proxy_policy_patch_deserialize_and_apply_redaction() {
    let patch: ProxyPolicyPatch = serde_json::from_value(json!({
        "redaction": {
            "enabled": true,
            "redact_bodies": true,
            "sensitive_query_keys": ["token", "secret"]
        }
    }))
    .expect("deserialize policy patch failed");

    let mut policy = ProxyPolicy::default();
    policy.apply_patch(patch);

    assert!(policy.redaction.enabled);
    assert!(policy.redaction.redact_bodies);
    assert_eq!(
        policy.redaction.sensitive_query_keys,
        vec!["token".to_string(), "secret".to_string()]
    );
}

#[test]
fn test_redaction_patch_partial_update_keeps_unspecified_fields() {
    let mut policy = ProxyPolicy::default();
    let original_headers = policy.redaction.sensitive_header_names.clone();
    policy.redaction.enabled = true;
    policy.redaction.redact_bodies = false;

    policy.apply_patch(ProxyPolicyPatch {
        redaction: Some(RedactionPolicyPatch {
            redact_bodies: Some(true),
            ..Default::default()
        }),
        tls: None,
        upstream_tls: None,
        upstream: None,
        retention: None,
    });

    assert!(policy.redaction.enabled);
    assert!(policy.redaction.redact_bodies);
    assert_eq!(policy.redaction.sensitive_header_names, original_headers);
}

#[test]
fn test_rule_priority_defaults_to_zero_when_missing() {
    let value = json!({
        "id": "rule-default-priority",
        "name": "Rule Default Priority",
        "active": true,
        "stage": "RequestHeaders",
        "termination": "Continue",
        "filter": {"type": "All"},
        "actions": []
    });
    let rule: Rule = serde_json::from_value(value).expect("deserialize rule failed");
    assert_eq!(rule.priority, 0, "priority should default to zero");
}

#[test]
fn test_rule_roundtrip_with_map_remote_action() {
    let rule = Rule {
        id: "rule-map-remote".to_string(),
        name: "Rule Map Remote".to_string(),
        active: true,
        stage: RuleStage::RequestHeaders,
        priority: 88,
        termination: RuleTermination::Stop,
        filter: Filter::Url(StringMatcher::Contains("example.com".to_string())),
        actions: vec![Action::MapRemote {
            url: "https://mirror.example.com:9443".to_string(),
            preserve_host: false,
        }],
        constraints: None,
    };

    let value = serde_json::to_value(&rule).expect("serialize rule failed");
    let parsed: Rule = serde_json::from_value(value).expect("deserialize rule failed");
    assert_eq!(parsed.id, "rule-map-remote");
    assert_eq!(parsed.priority, 88);
    match parsed.actions.first() {
        Some(Action::MapRemote { url, preserve_host }) => {
            assert_eq!(url, "https://mirror.example.com:9443");
            assert!(!preserve_host);
        }
        other => panic!("expected map remote action, got {:?}", other),
    }
}

#[test]
fn test_flow_custom_layer_deserializes_to_generic_protocol_layer() {
    let mut value = serde_json::to_value(sample_flow()).expect("serialize flow failed");
    value["layer"] = json!({
        "type": "Custom",
        "data": {
            "protocol": "mqtt",
            "data": {
                "topic": "hello/world",
                "qos": 1
            }
        }
    });

    let parsed: Flow = serde_json::from_value(value).expect("deserialize flow failed");
    match parsed.layer {
        Layer::Custom(layer) => {
            assert_eq!(layer.protocol_name(), "mqtt");
            assert_eq!(layer.to_json()["topic"], "hello/world");
            assert_eq!(layer.to_json()["qos"], 1);
        }
        _ => panic!("expected custom layer"),
    }
}

/// Adding the close reason must not change the JSON of a flow that does not have one.
///
/// Roadmap §4-5 keeps the existing `Flow` JSON additive: every consumer that already parses a flow
/// must keep seeing exactly the same payload, and the new field appears only when there is
/// something to say.
#[test]
fn a_flow_without_a_close_reason_serialises_unchanged() {
    let flow = sample_flow();
    let value = serde_json::to_value(&flow).expect("serialize flow");

    assert!(
        value.get("close_reason").is_none(),
        "an unrecorded ending must not appear in the payload, got {value}"
    );
}

/// A recorded ending must survive the wire in the unified vocabulary of roadmap §4-3, so a
/// consumer can tell an upstream failure from a normal completion.
#[test]
fn a_recorded_close_reason_round_trips() {
    use relay_core_api::event::CloseReason;

    let mut flow = sample_flow();
    flow.close_reason = Some(CloseReason::Timeout {
        kind: "total".to_string(),
    });

    let value = serde_json::to_value(&flow).expect("serialize flow");
    assert_eq!(value["close_reason"]["reason"], "timeout");
    assert_eq!(value["close_reason"]["kind"], "total");

    let decoded: Flow = serde_json::from_value(value).expect("deserialize flow");
    assert_eq!(decoded.close_reason, flow.close_reason);
}

/// Older payloads predate the field, so decoding them must keep working.
#[test]
fn a_flow_recorded_before_the_field_existed_still_decodes() {
    let mut value = serde_json::to_value(sample_flow()).expect("serialize flow");
    value
        .as_object_mut()
        .expect("flow serialises to an object")
        .remove("close_reason");

    let decoded: Flow = serde_json::from_value(value).expect("deserialize legacy flow");
    assert_eq!(
        decoded.close_reason, None,
        "an absent reason means unrecorded, not complete"
    );
}
