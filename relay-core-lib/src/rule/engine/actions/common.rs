use crate::rule::engine::actions::ActionOutcome;
use crate::rule::engine::actions::utils::substitute_variables;
use crate::rule::engine::executor::ExecutionContext;
use crate::rule::model::{Action, FaultKind, TerminalReason};
use data_encoding::BASE64;
use relay_core_api::flow::{BodyData, Flow, HttpResponse, Layer, ResponseTiming};
use std::net::IpAddr;
use url::{Host, Url};

/// SplitMix64 mixing function for deterministic, zero-dependency fault & jitter draws.
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

async fn deterministic_u64(
    seed: Option<u64>,
    namespace: &str,
    flow: &Flow,
    ctx: &ExecutionContext,
) -> u64 {
    match seed {
        Some(s) => {
            let seq = ctx
                .state_store
                .increment_counter(
                    &format!("{namespace}:{s}"),
                    std::time::Duration::from_secs(86_400),
                )
                .await;
            splitmix64(s ^ splitmix64(seq))
        }
        None => {
            let raw = flow.id.as_u128();
            splitmix64((raw as u64) ^ ((raw >> 64) as u64))
        }
    }
}

fn u64_to_unit_f64(bits: u64) -> f64 {
    // Upper 53 bits -> uniform in [0.0, 1.0).
    ((bits >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}

fn truncate_body_data(body: &BodyData, max_bytes: usize) -> BodyData {
    if body.encoding.eq_ignore_ascii_case("base64") {
        let Ok(mut raw) = BASE64.decode(body.content.as_bytes()) else {
            return body.clone();
        };
        if raw.len() > max_bytes {
            raw.truncate(max_bytes);
        }
        let len = raw.len() as u64;
        return BodyData {
            encoding: "base64".to_string(),
            content: BASE64.encode(&raw),
            size: len,
            grpc: None,
        };
    }

    let raw = body.content.as_bytes();
    if raw.len() <= max_bytes {
        return body.clone();
    }
    // Slice raw bytes to exact `max_bytes`. If valid UTF-8, preserve utf-8; otherwise store base64
    // so the wire sender emits exact `max_bytes` bytes without panicking on a split codepoint.
    let slice = &raw[..max_bytes];
    match std::str::from_utf8(slice) {
        Ok(text) => BodyData {
            encoding: "utf-8".to_string(),
            content: text.to_string(),
            size: slice.len() as u64,
            grpc: None,
        },
        Err(_) => BodyData {
            encoding: "base64".to_string(),
            content: BASE64.encode(slice),
            size: slice.len() as u64,
            grpc: None,
        },
    }
}

fn authority_for_host_header(url: &Url) -> Option<String> {
    let host = url.host()?;
    let host_part = match host {
        Host::Domain(d) => d.to_string(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => format!("[{}]", ip),
    };
    let authority = match url.port() {
        Some(port) => format!("{}:{}", host_part, port),
        None => host_part,
    };
    Some(authority)
}

fn upsert_host_header(headers: &mut Vec<(String, String)>, authority: &str) {
    let mut out = Vec::with_capacity(headers.len() + 1);
    let mut inserted = false;
    for (k, v) in headers.drain(..) {
        if k.eq_ignore_ascii_case("host") {
            if !inserted {
                out.push(("Host".to_string(), authority.to_string()));
                inserted = true;
            }
        } else {
            out.push((k, v));
        }
    }
    if !inserted {
        out.push(("Host".to_string(), authority.to_string()));
    }
    *headers = out;
}

fn remap_url_origin(original: &Url, target_origin: &Url) -> Result<Url, String> {
    let mut mapped = original.clone();
    mapped
        .set_scheme(target_origin.scheme())
        .map_err(|_| "MapRemote failed to set scheme".to_string())?;
    mapped
        .set_host(target_origin.host_str())
        .map_err(|_| "MapRemote failed to set host".to_string())?;
    mapped
        .set_port(target_origin.port())
        .map_err(|_| "MapRemote failed to set port".to_string())?;
    Ok(mapped)
}

fn parse_map_remote_target(substituted: &str) -> Result<Url, String> {
    if !substituted.contains("://") {
        return Err("MapRemote url must be absolute with scheme://host".to_string());
    }
    let u = Url::parse(substituted).map_err(|e| format!("MapRemote invalid url: {}", e))?;
    if u.host_str().is_none() {
        return Err("MapRemote url must include host".to_string());
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("MapRemote url must not include userinfo".to_string());
    }
    match u.scheme() {
        "http" | "https" | "ws" | "wss" => Ok(u),
        other => Err(format!(
            "MapRemote unsupported scheme: {} (allowed: http, https, ws, wss)",
            other
        )),
    }
}

pub async fn execute(
    action: &Action,
    flow: &mut Flow,
    ctx: &mut ExecutionContext,
) -> ActionOutcome {
    match action {
        Action::Drop => ActionOutcome::Terminated(TerminalReason::Drop),
        Action::Abort => ActionOutcome::Terminated(TerminalReason::Abort),
        Action::Inspect => ActionOutcome::Terminated(TerminalReason::Inspect),
        Action::Delay {
            ms,
            jitter_ms,
            seed,
        } => {
            let extra = match jitter_ms {
                Some(j) if *j > 0 => {
                    let draw = deterministic_u64(*seed, "delay", flow, ctx).await;
                    draw % (*j + 1)
                }
                _ => 0,
            };
            let total_ms = ms.saturating_add(extra);
            tokio::time::sleep(tokio::time::Duration::from_millis(total_ms)).await;
            ActionOutcome::Continue
        }
        Action::FaultInject {
            probability,
            fault,
            seed,
        } => {
            let triggered = if *probability <= 0.0 {
                false
            } else if *probability >= 1.0 {
                true
            } else {
                let draw = deterministic_u64(*seed, "fault", flow, ctx).await;
                u64_to_unit_f64(draw) < *probability
            };
            if !triggered {
                return ActionOutcome::Continue;
            }
            match fault {
                FaultKind::Drop => {
                    flow.tags.push("fault:drop".to_string());
                    ActionOutcome::Terminated(TerminalReason::Drop)
                }
                FaultKind::Abort => {
                    flow.tags.push("fault:abort".to_string());
                    ActionOutcome::Terminated(TerminalReason::Abort)
                }
                FaultKind::TruncateBody { max_bytes } => {
                    if let Layer::Http(http) = &mut flow.layer
                        && let Some(res) = &mut http.response
                        && let Some(body) = &res.body
                    {
                        res.body = Some(truncate_body_data(body, *max_bytes));
                        flow.tags.push("fault:truncated-body".to_string());
                    }
                    ActionOutcome::Continue
                }
                FaultKind::HttpError { status, body } => {
                    if let Layer::Http(http) = &mut flow.layer {
                        let body_text = body.clone().unwrap_or_default();
                        let body_data = if body_text.is_empty() {
                            None
                        } else {
                            Some(BodyData {
                                encoding: "utf-8".to_string(),
                                size: body_text.len() as u64,
                                content: body_text,
                                grpc: None,
                            })
                        };
                        http.response = Some(HttpResponse {
                            status: *status,
                            status_text: format!("Injected Fault {status}"),
                            version: "HTTP/1.1".to_string(),
                            headers: vec![
                                ("Content-Type".to_string(), "text/plain".to_string()),
                                ("X-RelayCore-Fault".to_string(), "http_error".to_string()),
                            ],
                            cookies: vec![],
                            body: body_data,
                            trailers: vec![],
                            timing: ResponseTiming {
                                time_to_first_byte: Some(0),
                                time_to_last_byte: Some(0),
                                connect_time_ms: None,
                                ssl_time_ms: None,
                            },
                            sse_events: Vec::new(),
                            upstream_certificates: Vec::new(),
                        });
                    }
                    flow.tags.push(format!("fault:http-{status}"));
                    ActionOutcome::Terminated(TerminalReason::Mock)
                }
            }
        }
        Action::SetVariable { name, value } => {
            let val = substitute_variables(value, flow, ctx, None);
            ctx.variables.insert(name.clone(), val);
            ActionOutcome::Continue
        }
        Action::Tag { key, value } => {
            let val = substitute_variables(value, flow, ctx, None);
            flow.tags.push(format!("{}:{}", key, val));
            ActionOutcome::Continue
        }
        Action::RateLimit {
            key,
            limit,
            window_ms,
        } => {
            let key = substitute_variables(key, flow, ctx, None);
            let count = ctx
                .state_store
                .increment_counter(&key, std::time::Duration::from_millis(*window_ms))
                .await;
            if count > *limit as u64 {
                ActionOutcome::Terminated(TerminalReason::RateLimited)
            } else {
                ActionOutcome::Continue
            }
        }
        Action::RedirectIp { .. } | Action::SetTtl { .. } | Action::ForwardPort { .. } => {
            use crate::rule::engine::executor::ConnectOverride;
            match action {
                Action::ForwardPort {
                    target_host,
                    target_port,
                } => {
                    let host = substitute_variables(target_host, flow, ctx, None);
                    let port = *target_port;
                    ctx.connect_override = Some(ConnectOverride::ForwardPort { host, port });
                    ActionOutcome::Continue
                }
                Action::RedirectIp { target } => {
                    let ip_str = substitute_variables(target, flow, ctx, None);
                    match ip_str.parse::<IpAddr>() {
                        Ok(ip) => {
                            ctx.connect_override = Some(ConnectOverride::RedirectIp { ip });
                            ActionOutcome::Continue
                        }
                        Err(e) => {
                            ActionOutcome::Failed(format!("Invalid IP for RedirectIp: {}", e))
                        }
                    }
                }
                Action::SetTtl { ttl } => {
                    ctx.connect_override = Some(ConnectOverride::SetTtl { ttl: *ttl });
                    ActionOutcome::Continue
                }
                _ => unreachable!(),
            }
        }
        Action::MapRemote { url, preserve_host } => {
            let substituted = substitute_variables(url, flow, ctx, None);
            let target_origin = match parse_map_remote_target(&substituted) {
                Ok(u) => u,
                Err(e) => return ActionOutcome::Failed(e),
            };

            match &mut flow.layer {
                Layer::Http(http) => {
                    let mapped = match remap_url_origin(&http.request.url, &target_origin) {
                        Ok(u) => u,
                        Err(e) => return ActionOutcome::Failed(e),
                    };
                    http.request.url = mapped;
                    if !*preserve_host
                        && let Some(authority) = authority_for_host_header(&http.request.url)
                    {
                        upsert_host_header(&mut http.request.headers, &authority);
                    }
                    ActionOutcome::Continue
                }
                Layer::WebSocket(ws) => {
                    let mapped = match remap_url_origin(&ws.handshake_request.url, &target_origin) {
                        Ok(u) => u,
                        Err(e) => return ActionOutcome::Failed(e),
                    };
                    ws.handshake_request.url = mapped;
                    if !*preserve_host
                        && let Some(authority) =
                            authority_for_host_header(&ws.handshake_request.url)
                    {
                        upsert_host_header(&mut ws.handshake_request.headers, &authority);
                    }
                    ActionOutcome::Continue
                }
                _ => ActionOutcome::Failed(
                    "MapRemote only supports HTTP/WebSocket flows".to_string(),
                ),
            }
        }
        Action::Throttle { kbps } => {
            let rate_kbps = *kbps;
            if rate_kbps == 0 {
                return ActionOutcome::Failed("Throttle kbps must be > 0".to_string());
            }

            // Bandwidth throttling — store rate in flow.meta so the HTTP body
            // pipeline applies ThrottleBody wrapping for true streaming flow control.
            // Do NOT sleep here: ThrottleBody already throttles byte-by-byte;
            // sleeping here would cause double rate-limiting.
            let bytes_per_sec = rate_kbps * 125; // kbps → bytes/sec
            flow.meta.insert(
                "throttle_bytes_per_sec".to_string(),
                bytes_per_sec.to_string(),
            );

            ctx.throttle_bytes_per_sec = Some(bytes_per_sec);
            ActionOutcome::Continue
        }
        _ => ActionOutcome::Failed(format!(
            "Action {:?} not supported in common handler",
            action
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::execute;
    use crate::rule::engine::actions::ActionOutcome;
    use crate::rule::engine::executor::ExecutionContext;
    use crate::rule::engine::state::InMemoryRuleStateStore;
    use crate::rule::model::{Action, RuleTraceSummary};
    use chrono::Utc;
    use relay_core_api::flow::{
        BodyData, Flow, HttpLayer, HttpRequest, HttpResponse, Layer, NetworkInfo, ResponseTiming,
        TransportProtocol, WebSocketLayer,
    };
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::time::Instant;
    use url::Url;
    use uuid::Uuid;

    fn sample_flow_with_request_body(size: u64) -> Flow {
        Flow {
            id: Uuid::new_v4(),
            start_time: Utc::now(),
            end_time: None,
            close_reason: None,
            network: NetworkInfo {
                client_ip: "127.0.0.1".to_string(),
                client_port: 12345,
                server_ip: "1.1.1.1".to_string(),
                server_port: 443,
                server_host: None,
                protocol: TransportProtocol::TCP,
                tls: true,
                tls_version: Some("TLS1.3".to_string()),
                sni: Some("example.com".to_string()),
                alpn: None,
            },
            layer: Layer::Http(HttpLayer {
                request: HttpRequest {
                    method: "POST".to_string(),
                    url: Url::parse("https://example.com/upload").expect("url"),
                    version: "HTTP/1.1".to_string(),
                    headers: vec![],
                    cookies: vec![],
                    query: vec![],
                    body: Some(BodyData {
                        encoding: "utf-8".to_string(),
                        content: "x".repeat(size as usize),
                        size,
                        grpc: None,
                    }),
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

    fn sample_ctx() -> ExecutionContext {
        ExecutionContext {
            trace: vec![],
            variables: HashMap::new(),
            policy: None,
            summary: RuleTraceSummary::NoMatch,
            state_store: Arc::new(InMemoryRuleStateStore::new()),
            throttle_bytes_per_sec: None,
            connect_override: None,
            mutations: vec![],
        }
    }

    fn sample_ws_flow() -> Flow {
        Flow {
            id: Uuid::new_v4(),
            start_time: Utc::now(),
            end_time: None,
            close_reason: None,
            network: NetworkInfo {
                client_ip: "127.0.0.1".to_string(),
                client_port: 12345,
                server_ip: "1.1.1.1".to_string(),
                server_port: 443,
                server_host: None,
                protocol: TransportProtocol::TCP,
                tls: true,
                tls_version: Some("TLS1.3".to_string()),
                sni: Some("example.com".to_string()),
                alpn: None,
            },
            layer: Layer::WebSocket(WebSocketLayer {
                handshake_request: HttpRequest {
                    method: "GET".to_string(),
                    url: Url::parse("ws://old.example.com/socket?token=1").expect("url"),
                    version: "HTTP/1.1".to_string(),
                    headers: vec![("Host".to_string(), "old.example.com".to_string())],
                    cookies: vec![],
                    query: vec![],
                    body: None,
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
    async fn test_throttle_zero_kbps_fails() {
        let mut flow = sample_flow_with_request_body(1024);
        let mut ctx = sample_ctx();
        let outcome = execute(&Action::Throttle { kbps: 0 }, &mut flow, &mut ctx).await;
        match outcome {
            ActionOutcome::Failed(msg) => assert!(msg.contains("kbps must be > 0")),
            _ => panic!("expected failed outcome"),
        }
    }

    #[tokio::test]
    async fn test_throttle_stores_rate_in_meta() {
        let mut flow = sample_flow_with_request_body(1024);
        let mut ctx = sample_ctx();
        let outcome = execute(&Action::Throttle { kbps: 100 }, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        // 100 kbps = 12500 bytes/sec
        assert_eq!(flow.meta.get("throttle_bytes_per_sec").unwrap(), "12500");
    }

    #[tokio::test]
    async fn test_throttle_no_double_delay() {
        // Throttle no longer sleeps; ThrottleBody in the body pipeline handles it.
        // A known body size should not cause a delay in the action itself.
        let mut flow = sample_flow_with_request_body(1000);
        let mut ctx = sample_ctx();
        let start = Instant::now();
        let outcome = execute(&Action::Throttle { kbps: 1000 }, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        assert_eq!(flow.meta.get("throttle_bytes_per_sec").unwrap(), "125000");
        assert!(
            start.elapsed().as_millis() < 50,
            "throttle action should not sleep; body pipeline handles rate limiting"
        );
    }

    #[tokio::test]
    async fn test_map_remote_rewrites_origin_and_host_header() {
        let mut flow = sample_flow_with_request_body(0);
        if let Layer::Http(http) = &mut flow.layer {
            http.request.url = Url::parse("http://old.example.com:8080/api/v1?x=1").expect("url");
            http.request.headers = vec![("Host".to_string(), "old.example.com:8080".to_string())];
        }
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "https://new.example.com:8443".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));

        let Layer::Http(http) = flow.layer else {
            panic!("expected http layer");
        };
        assert_eq!(
            http.request.url.as_str(),
            "https://new.example.com:8443/api/v1?x=1"
        );
        let host = http
            .request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .expect("host header");
        assert_eq!(host, "new.example.com:8443");
    }

    #[tokio::test]
    async fn test_map_remote_preserve_host_keeps_original_header() {
        let mut flow = sample_flow_with_request_body(0);
        if let Layer::Http(http) = &mut flow.layer {
            http.request.url = Url::parse("http://old.example.com/path").expect("url");
            http.request.headers = vec![("Host".to_string(), "old.example.com".to_string())];
        }
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "https://new.example.com".to_string(),
            preserve_host: true,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));

        let Layer::Http(http) = flow.layer else {
            panic!("expected http layer");
        };
        assert_eq!(http.request.url.as_str(), "https://new.example.com/path");
        let host = http
            .request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .expect("host header");
        assert_eq!(host, "old.example.com");
    }

    #[tokio::test]
    async fn test_map_remote_invalid_url_fails() {
        let mut flow = sample_flow_with_request_body(0);
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "://bad-url".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        match outcome {
            ActionOutcome::Failed(msg) => assert!(msg.contains("invalid url")),
            _ => panic!("expected failed outcome"),
        }
    }

    #[tokio::test]
    async fn test_map_remote_rejects_non_http_like_layers() {
        let mut flow = sample_flow_with_request_body(0);
        flow.layer = Layer::Tcp(relay_core_api::flow::TcpLayer {
            bytes_up: 0,
            bytes_down: 0,
        });
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "https://new.example.com".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        match outcome {
            ActionOutcome::Failed(msg) => assert!(msg.contains("only supports HTTP/WebSocket")),
            _ => panic!("expected failed outcome"),
        }
    }

    #[tokio::test]
    async fn test_map_remote_url_supports_variable_substitution() {
        let mut flow = sample_flow_with_request_body(0);
        if let Layer::Http(http) = &mut flow.layer {
            http.request.url = Url::parse("http://old.example.com/a").expect("url");
            http.request.headers = vec![("Host".to_string(), "old.example.com".to_string())];
        }
        let mut ctx = sample_ctx();
        ctx.variables
            .insert("upstream".to_string(), "new.example.com:9443".to_string());
        let action = Action::MapRemote {
            url: "https://{{upstream}}".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let Layer::Http(http) = flow.layer else {
            panic!("expected http layer");
        };
        assert_eq!(http.request.url.as_str(), "https://new.example.com:9443/a");
        let host = http
            .request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .expect("host header");
        assert_eq!(host, "new.example.com:9443");
    }

    #[tokio::test]
    async fn test_map_remote_inserts_host_header_when_missing() {
        let mut flow = sample_flow_with_request_body(0);
        if let Layer::Http(http) = &mut flow.layer {
            http.request.url = Url::parse("http://old.example.com/p").expect("url");
            http.request.headers.clear();
        }
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "https://api.example.com".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let Layer::Http(http) = flow.layer else {
            panic!("expected http layer");
        };
        let host_values: Vec<_> = http
            .request
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .collect();
        assert_eq!(host_values, vec!["api.example.com".to_string()]);
    }

    #[tokio::test]
    async fn test_map_remote_deduplicates_multiple_host_headers() {
        let mut flow = sample_flow_with_request_body(0);
        if let Layer::Http(http) = &mut flow.layer {
            http.request.url = Url::parse("http://old.example.com/p").expect("url");
            http.request.headers = vec![
                ("Host".to_string(), "old.example.com".to_string()),
                ("host".to_string(), "old2.example.com".to_string()),
                ("X-Test".to_string(), "1".to_string()),
            ];
        }
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "https://api.example.com:9443".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let Layer::Http(http) = flow.layer else {
            panic!("expected http layer");
        };
        let host_values: Vec<_> = http
            .request
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .collect();
        assert_eq!(host_values, vec!["api.example.com:9443".to_string()]);
        assert!(
            http.request
                .headers
                .iter()
                .any(|(k, v)| k == "X-Test" && v == "1")
        );
    }

    #[tokio::test]
    async fn test_map_remote_formats_ipv6_host_header_authority() {
        let mut flow = sample_flow_with_request_body(0);
        if let Layer::Http(http) = &mut flow.layer {
            http.request.url = Url::parse("http://old.example.com/p").expect("url");
            http.request.headers = vec![("Host".to_string(), "old.example.com".to_string())];
        }
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "https://[2001:db8::1]:9443".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let Layer::Http(http) = flow.layer else {
            panic!("expected http layer");
        };
        let host = http
            .request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .expect("host header");
        assert_eq!(host, "[2001:db8::1]:9443");
    }

    #[tokio::test]
    async fn test_map_remote_websocket_formats_ipv6_host_header_authority() {
        let mut flow = sample_ws_flow();
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "wss://[2001:db8::3]:9443".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let Layer::WebSocket(ws) = flow.layer else {
            panic!("expected websocket layer");
        };
        let host = ws
            .handshake_request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .expect("host header");
        assert_eq!(host, "[2001:db8::3]:9443");
    }

    #[tokio::test]
    async fn test_map_remote_rewrites_websocket_handshake_origin_and_host() {
        let mut flow = sample_ws_flow();
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "wss://new.example.com:9443".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let Layer::WebSocket(ws) = flow.layer else {
            panic!("expected websocket layer");
        };
        assert_eq!(
            ws.handshake_request.url.as_str(),
            "wss://new.example.com:9443/socket?token=1"
        );
        let host = ws
            .handshake_request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .expect("host header");
        assert_eq!(host, "new.example.com:9443");
    }

    #[tokio::test]
    async fn test_map_remote_websocket_preserve_host_keeps_original() {
        let mut flow = sample_ws_flow();
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "wss://new.example.com".to_string(),
            preserve_host: true,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let Layer::WebSocket(ws) = flow.layer else {
            panic!("expected websocket layer");
        };
        assert_eq!(
            ws.handshake_request.url.as_str(),
            "wss://new.example.com/socket?token=1"
        );
        let host = ws
            .handshake_request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .expect("host header");
        assert_eq!(host, "old.example.com");
    }

    #[tokio::test]
    async fn test_map_remote_websocket_url_supports_variable_substitution() {
        let mut flow = sample_ws_flow();
        let mut ctx = sample_ctx();
        ctx.variables.insert(
            "ws_upstream".to_string(),
            "new.example.com:9555".to_string(),
        );
        let action = Action::MapRemote {
            url: "wss://{{ws_upstream}}".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let Layer::WebSocket(ws) = flow.layer else {
            panic!("expected websocket layer");
        };
        assert_eq!(
            ws.handshake_request.url.as_str(),
            "wss://new.example.com:9555/socket?token=1"
        );
        let host = ws
            .handshake_request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .expect("host header");
        assert_eq!(host, "new.example.com:9555");
    }

    #[tokio::test]
    async fn test_map_remote_websocket_inserts_host_when_missing() {
        let mut flow = sample_ws_flow();
        if let Layer::WebSocket(ws) = &mut flow.layer {
            ws.handshake_request.headers.clear();
        }
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "wss://api.example.com".to_string(),
            preserve_host: false,
        };

        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let Layer::WebSocket(ws) = flow.layer else {
            panic!("expected websocket layer");
        };
        let host_values: Vec<_> = ws
            .handshake_request
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone())
            .collect();
        assert_eq!(host_values, vec!["api.example.com".to_string()]);
    }

    #[tokio::test]
    async fn test_map_remote_rejects_url_without_host() {
        let mut flow = sample_flow_with_request_body(0);
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "ws:missing-host".to_string(),
            preserve_host: false,
        };
        let outcome = execute(&action, &mut flow, &mut ctx).await;
        match outcome {
            ActionOutcome::Failed(msg) => assert!(msg.contains("scheme://host")),
            _ => panic!("expected failed outcome"),
        }
    }

    #[tokio::test]
    async fn test_map_remote_rejects_unsupported_scheme() {
        let mut flow = sample_flow_with_request_body(0);
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "ftp://example.com/resource".to_string(),
            preserve_host: false,
        };
        let outcome = execute(&action, &mut flow, &mut ctx).await;
        match outcome {
            ActionOutcome::Failed(msg) => assert!(msg.contains("unsupported scheme")),
            _ => panic!("expected failed outcome"),
        }
    }

    #[tokio::test]
    async fn test_map_remote_rejects_userinfo() {
        let mut flow = sample_flow_with_request_body(0);
        let mut ctx = sample_ctx();
        let action = Action::MapRemote {
            url: "https://user:pass@example.com/path".to_string(),
            preserve_host: false,
        };
        let outcome = execute(&action, &mut flow, &mut ctx).await;
        match outcome {
            ActionOutcome::Failed(msg) => assert!(msg.contains("must not include userinfo")),
            _ => panic!("expected failed outcome"),
        }
    }

    #[tokio::test]
    async fn test_forward_port_sets_override() {
        use crate::rule::engine::executor::ConnectOverride;
        let mut flow = sample_flow_with_request_body(0);
        let mut ctx = sample_ctx();
        let action = Action::ForwardPort {
            target_host: "example.com".to_string(),
            target_port: 8443,
        };
        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let ov = ctx
            .connect_override
            .expect("connect_override should be set");
        assert!(
            matches!(ov, ConnectOverride::ForwardPort { host, port } if host == "example.com" && port == 8443)
        );
    }

    #[tokio::test]
    async fn test_forward_port_substitutes_variables() {
        use crate::rule::engine::executor::ConnectOverride;
        let mut flow = sample_flow_with_request_body(0);
        let mut ctx = sample_ctx();
        ctx.variables
            .insert("custom_host".to_string(), "alt.example.com".to_string());
        let action = Action::ForwardPort {
            target_host: "{{custom_host}}".to_string(),
            target_port: 9090,
        };
        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let ov = ctx
            .connect_override
            .expect("connect_override should be set");
        assert!(
            matches!(ov, ConnectOverride::ForwardPort { host, port } if host == "alt.example.com" && port == 9090)
        );
    }

    #[tokio::test]
    async fn test_redirect_ip_sets_override() {
        use crate::rule::engine::executor::ConnectOverride;
        use std::net::IpAddr;
        let mut flow = sample_flow_with_request_body(0);
        let mut ctx = sample_ctx();
        let action = Action::RedirectIp {
            target: "10.0.0.1".to_string(),
        };
        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let ov = ctx
            .connect_override
            .expect("connect_override should be set");
        assert!(
            matches!(ov, ConnectOverride::RedirectIp { ip } if ip == "10.0.0.1".parse::<IpAddr>().unwrap())
        );
    }

    #[tokio::test]
    async fn test_redirect_ip_rejects_invalid_ip() {
        let mut flow = sample_flow_with_request_body(0);
        let mut ctx = sample_ctx();
        let action = Action::RedirectIp {
            target: "not-an-ip".to_string(),
        };
        let outcome = execute(&action, &mut flow, &mut ctx).await;
        match outcome {
            ActionOutcome::Failed(msg) => assert!(msg.contains("Invalid IP")),
            _ => panic!("expected failed outcome for invalid IP"),
        }
    }

    #[tokio::test]
    async fn test_set_ttl_sets_override() {
        use crate::rule::engine::executor::ConnectOverride;
        let mut flow = sample_flow_with_request_body(0);
        let mut ctx = sample_ctx();
        let action = Action::SetTtl { ttl: 64 };
        let outcome = execute(&action, &mut flow, &mut ctx).await;
        assert!(matches!(outcome, ActionOutcome::Continue));
        let ov = ctx
            .connect_override
            .expect("connect_override should be set");
        assert!(matches!(ov, ConnectOverride::SetTtl { ttl } if ttl == 64));
    }
}
