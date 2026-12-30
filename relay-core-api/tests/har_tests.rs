//! HAR 1.2 fidelity tests (roadmap §13-6, §24.7).
//!
//! HAR distinguishes "this phase took no time" (`0`) from "this phase was not measured" (`-1`). The
//! exporter used `unwrap_or(0)` for `wait`/`receive` and a fixed `-1` for `connect`/`ssl`/`dns`, so
//! it claimed to have measured phases it never touched and reported real absences as zero durations —
//! exactly the "用固定 0 冒充实际 timing" failure the roadmap's Definition of Done forbids.

use relay_core_api::flow::{
    BodyData, Flow, HttpLayer, HttpRequest, HttpResponse, Layer, NetworkInfo, ResponseTiming,
    TransportProtocol,
};
use relay_core_api::har::flow_to_har_entry;
use serde_json::json;
use std::collections::HashMap;
use url::Url;
use uuid::Uuid;

fn flow_with_timing(timing: ResponseTiming) -> Flow {
    Flow {
        id: Uuid::new_v4(),
        start_time: chrono::Utc::now(),
        end_time: None,
        close_reason: None,
        network: NetworkInfo {
            client_ip: "127.0.0.1".to_string(),
            client_port: 12345,
            server_ip: "93.184.216.34".to_string(),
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
                url: Url::parse("http://example.com/a").expect("url"),
                version: "HTTP/1.1".to_string(),
                headers: vec![("host".to_string(), "example.com".to_string())],
                cookies: vec![],
                query: vec![],
                body: None,
                trailers: Vec::new(),
            },
            response: Some(HttpResponse {
                status: 200,
                status_text: "OK".to_string(),
                version: "HTTP/1.1".to_string(),
                headers: vec![("content-type".to_string(), "text/plain".to_string())],
                cookies: vec![],
                body: Some(BodyData {
                    encoding: "utf-8".to_string(),
                    content: "hello".to_string(),
                    size: 5,
                    grpc: None,
                }),
                trailers: vec![],
                timing,
                sse_events: vec![],
                upstream_certificates: Vec::new(),
            }),
            error: None,
        }),
        tags: vec![],
        meta: HashMap::new(),
        resilience_trace: None,
        rule_variables: HashMap::new(),
        matched_rules: vec![],
        connection_id: None,
        parent_flow_id: None,
        protocol_stack: vec![],
    }
}

fn timing_with(
    ttfb: Option<u64>,
    ttlb: Option<u64>,
    connect: Option<u64>,
    ssl: Option<u64>,
) -> ResponseTiming {
    ResponseTiming {
        time_to_first_byte: ttfb,
        time_to_last_byte: ttlb,
        connect_time_ms: connect,
        ssl_time_ms: ssl,
    }
}

/// Phases that were measured must report their measurement, including a genuine zero.
#[test]
fn measured_phases_are_reported_as_measured() {
    let flow = flow_with_timing(timing_with(Some(12), Some(30), Some(3), Some(8)));
    let har = flow_to_har_entry(&flow);
    let timings = &har["timings"];

    assert_eq!(timings["wait"], json!(12), "wait is time to first byte");
    assert_eq!(timings["receive"], json!(18), "receive is the remainder");
    assert_eq!(
        timings["connect"],
        json!(3),
        "a measured connect must be reported"
    );
    assert_eq!(
        timings["ssl"],
        json!(8),
        "a measured TLS handshake must be reported"
    );
}

/// A phase nobody measured must be `-1`, not `0`: zero means "instantaneous", which is a claim the
/// exporter cannot support.
#[test]
fn unmeasured_phases_are_minus_one_not_zero() {
    let flow = flow_with_timing(timing_with(None, None, None, None));
    let har = flow_to_har_entry(&flow);
    let timings = &har["timings"];

    for phase in ["wait", "receive", "connect", "ssl", "dns", "blocked"] {
        assert_eq!(
            timings[phase],
            json!(-1),
            "{phase} was not measured, so HAR requires -1 rather than a fabricated measurement"
        );
    }
}

/// The total must not claim a duration when nothing was measured.
#[test]
fn total_time_reflects_only_measured_values() {
    let unmeasured = flow_to_har_entry(&flow_with_timing(timing_with(None, None, None, None)));
    assert_eq!(
        unmeasured["time"],
        json!(-1),
        "an unmeasured exchange must not report a zero total"
    );

    let measured = flow_to_har_entry(&flow_with_timing(timing_with(
        Some(5),
        Some(20),
        None,
        None,
    )));
    assert_eq!(measured["time"], json!(20));
}

/// A measured zero is still a measurement, so `wait` reports `0` when the first byte was immediate
/// while an unmeasured phase stays `-1`.
#[test]
fn a_measured_zero_is_distinguishable_from_an_absence() {
    let flow = flow_with_timing(timing_with(Some(0), Some(0), None, None));
    let timings = &flow_to_har_entry(&flow)["timings"];

    assert_eq!(
        timings["wait"],
        json!(0),
        "an immediate first byte is a real zero"
    );
    assert_eq!(
        timings["connect"],
        json!(-1),
        "connect was never measured and must stay unknown"
    );
}

/// A non-HTTP flow has no HAR timing to report, and must not pretend otherwise.
#[test]
fn a_flow_without_http_reports_no_fabricated_timings() {
    let mut flow = flow_with_timing(timing_with(Some(1), Some(2), None, None));
    flow.layer = Layer::Unknown;

    let har = flow_to_har_entry(&flow);
    assert_eq!(har["timings"], json!({}));
    assert_eq!(har["time"], json!(-1));
}

/// A binary body is stored base64. Without `content.encoding`, every consumer reads the base64 text
/// as if it were the payload — the same "documented shape that is not what was recorded" failure the
/// timing tests above cover.
#[test]
fn a_base64_body_is_exported_with_its_encoding() {
    let mut flow = flow_with_timing(ResponseTiming {
        time_to_first_byte: None,
        time_to_last_byte: None,
        connect_time_ms: None,
        ssl_time_ms: None,
    });
    if let Layer::Http(http) = &mut flow.layer {
        http.response.as_mut().expect("response").body = Some(BodyData {
            encoding: "base64".to_string(),
            content: "AAEC".to_string(),
            size: 3,
            grpc: None,
        });
    }

    let har = flow_to_har_entry(&flow);
    assert_eq!(har["response"]["content"]["encoding"], "base64");
    assert_eq!(
        har["response"]["content"]["text"], "AAEC",
        "the stored base64 must be exported as-is, with the encoding saying so"
    );
}

/// A textual body must not grow an `encoding` key: HAR's default is literal text.
#[test]
fn a_text_body_has_no_encoding_key() {
    let flow = flow_with_timing(ResponseTiming {
        time_to_first_byte: None,
        time_to_last_byte: None,
        connect_time_ms: None,
        ssl_time_ms: None,
    });
    let har = flow_to_har_entry(&flow);
    assert!(
        har["response"]["content"].get("encoding").is_none(),
        "utf-8 text needs no encoding marker"
    );
}

#[test]
fn har_export_and_import_round_trip_preserves_http_base64_and_timings() {
    let mut flow = flow_with_timing(timing_with(Some(14), Some(40), Some(3), Some(9)));
    if let Layer::Http(http) = &mut flow.layer {
        http.request.method = "POST".to_string();
        http.request.url = Url::parse("https://api.example.com/v1/items?page=2").unwrap();
        http.request
            .headers
            .push(("content-type".to_string(), "application/json".to_string()));
        http.request.body = Some(BodyData {
            encoding: "utf-8".to_string(),
            content: r#"{"name":"Ada"}"#.to_string(),
            size: 14,
            grpc: None,
        });
        http.response.as_mut().unwrap().body = Some(BodyData {
            encoding: "base64".to_string(),
            content: "AAEC".to_string(),
            size: 3,
            grpc: None,
        });
    }
    flow.tags.push("custom-tag".to_string());

    let exported = relay_core_api::har::flows_to_har_log(&[flow.clone()]);
    let parsed = relay_core_api::har::flows_from_har_log(
        &exported,
        &relay_core_api::har::HarImportLimits::default(),
    )
    .expect("round-trip HAR must parse");

    assert_eq!(parsed.skipped, 0);
    assert_eq!(parsed.flows.len(), 1);
    let imported = &parsed.flows[0];
    assert_ne!(
        imported.id, flow.id,
        "imported flow must receive a fresh UUID to avoid colliding with live captures"
    );
    assert!(
        imported
            .tags
            .iter()
            .any(|t| t == relay_core_api::har::IMPORTED_HAR_TAG)
    );
    assert!(imported.tags.iter().any(|t| t == "custom-tag"));
    assert!(imported.network.tls);
    assert_eq!(
        imported.network.server_host.as_deref(),
        Some("api.example.com:443")
    );

    let Layer::Http(http) = &imported.layer else {
        panic!("expected Http layer");
    };
    assert_eq!(http.request.method, "POST");
    assert_eq!(
        http.request.body.as_ref().unwrap().content,
        r#"{"name":"Ada"}"#
    );
    let resp = http.response.as_ref().expect("response");
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body.as_ref().unwrap().encoding, "base64");
    assert_eq!(resp.body.as_ref().unwrap().content, "AAEC");
    assert_eq!(resp.timing.time_to_first_byte, Some(14));
    assert_eq!(resp.timing.time_to_last_byte, Some(40));
    assert_eq!(resp.timing.connect_time_ms, Some(3));
    assert_eq!(resp.timing.ssl_time_ms, Some(9));
}

#[test]
fn har_import_enforces_limits_and_skips_malformed_entries_gracefully() {
    let har = json!({
        "log": {
            "version": "1.2",
            "entries": [
                { "request": { "method": "GET", "url": "not-a-valid-url" } },
                {
                    "startedDateTime": "2026-12-30T10:00:00Z",
                    "time": 12.4,
                    "request": {
                        "method": "get",
                        "url": "http://example.com/a?x=1",
                        "httpVersion": "h2",
                        "headers": [{ "name": "Accept", "value": "application/json" }]
                    },
                    "response": {
                        "status": 200,
                        "statusText": "OK",
                        "httpVersion": "h2",
                        "headers": [{ "name": "Content-Type", "value": "application/json" }],
                        "content": { "size": 11, "text": "{\"ok\":true}" }
                    },
                    "timings": { "wait": 5, "receive": -1, "connect": -1, "ssl": -1 }
                },
                {
                    "request": { "method": "GET", "url": "http://example.com/b" },
                    "response": { "status": 200, "content": { "text": "second" } }
                }
            ]
        }
    });

    let limits = relay_core_api::har::HarImportLimits {
        max_entries: 1,
        ..Default::default()
    };
    let parsed = relay_core_api::har::flows_from_har_log(&har, &limits).expect("parse HAR");
    assert_eq!(parsed.flows.len(), 1);
    assert_eq!(parsed.skipped, 2, "1 malformed + 1 over max_entries");
    assert!(parsed.warnings.len() >= 2);
    let Layer::Http(http) = &parsed.flows[0].layer else {
        panic!("expected HTTP");
    };
    assert_eq!(http.request.version, "HTTP/2.0");
    assert_eq!(http.request.query, vec![("x".to_string(), "1".to_string())]);
}

#[test]
fn flows_to_har_log_wraps_entries_in_har_1_2_envelope() {
    use relay_core_api::har::flows_to_har_log;

    let flow = flow_with_timing(ResponseTiming {
        time_to_first_byte: Some(5),
        time_to_last_byte: Some(10),
        connect_time_ms: None,
        ssl_time_ms: None,
    });
    let doc = flows_to_har_log(&[flow]);
    assert_eq!(doc["log"]["version"], "1.2");
    assert_eq!(doc["log"]["creator"]["name"], "RelayCore");
    assert_eq!(doc["log"]["creator"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(doc["log"]["entries"].as_array().map(Vec::len), Some(1));
}
