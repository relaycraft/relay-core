use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::{mpsc::Sender, watch};

use crate::capture::loop_detection::LoopDetector;
use crate::interceptor::{
    BoxError, HttpBody, InterceptionResult, Interceptor, RequestAction, ResponseAction,
};
use crate::proxy::body_plan::{
    buffer_body_within_budget, headers_for_direction, record_decoded_body_on_flow,
};
use crate::proxy::circuit_breaker::CircuitBreaker;
use crate::proxy::http_utils::{
    ExchangeOrigin, body_data_to_bytes, build_client_response_head,
    build_forward_request_with_body_override, create_error_response, create_initial_flow,
    mock_to_response, parse_request_meta, reframe_response_headers_for_replaced_body,
    request_body_from_flow_len, update_flow_with_response_headers,
};
use crate::proxy::outbound::OutboundConnector;
use crate::proxy::reverse::{REVERSE_TAG, ReverseProxyConfig, apply_reverse_target};
use crate::proxy::tap::ObservedBody;
use crate::proxy::tap::TapBody;
use crate::proxy::tunnel;
use crate::proxy::websocket::handle_websocket_handshake;
use crate::tls::CertificateAuthority;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Bytes, Incoming};
use hyper::{Method, Request, Response, StatusCode};
use relay_core_api::event::CloseReason;
use relay_core_api::flow::{
    CONNECT_TAG, Direction, ExchangeStage, Flow, FlowUpdate, HttpLayer, HttpRequest, HttpResponse,
    Layer, NetworkInfo, ResilienceTrace, ResponseTiming, TransportProtocol, http_protocol_stack,
};
use relay_core_api::policy::ProxyPolicy;
use url::Url;
use uuid::Uuid;

/// Main entry point for HTTP Proxy handling
#[allow(clippy::too_many_arguments)]
pub async fn handle_request(
    req: Request<Incoming>,
    client_addr: SocketAddr,
    origin: ExchangeOrigin,
    on_flow: Sender<FlowUpdate>,
    ca: Arc<CertificateAuthority>,
    connector: Arc<dyn OutboundConnector>,
    interceptor: Arc<dyn Interceptor>,
    target_addr: Option<SocketAddr>,
    policy_rx: watch::Receiver<ProxyPolicy>,
    loop_detector: Arc<LoopDetector>,
    circuit_breaker: Arc<CircuitBreaker>,
    reverse: Option<Arc<ReverseProxyConfig>>,
) -> Result<Response<HttpBody>, Infallible> {
    if req.method() == Method::CONNECT {
        if reverse.is_some() {
            return Ok(create_error_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "CONNECT is not supported on a reverse proxy listener",
            ));
        }
        // Handle CONNECT (HTTPS Tunnel)
        // Extract host from authority
        let host = if let Some(authority) = req.uri().authority() {
            authority.to_string()
        } else {
            // Fallback: try to get from Host header
            req.headers()
                .get("Host")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        };

        if host == "unknown" {
            return Ok(create_error_response(
                StatusCode::BAD_REQUEST,
                "CONNECT must have authority",
            ));
        }

        // The CONNECT instruction is an exchange in its own right: it is recorded, so that the
        // requests inside the tunnel can point back at it (`parent_flow_id`) and so that the tunnel's
        // own lifetime, target and outcome are in the capture. It carries [`CONNECT_TAG`], which is
        // the key a host filters on — recording it and listing it in a request list are separate
        // decisions (see `docs/decisions/0010`).
        let mut connect = connect_flow(&req, &host, client_addr, origin.connection_id);

        // Decide from the CONNECT authority, before the upgrade: `drop` has to be answerable as a
        // status code, and a passthrough tunnel must not be terminated even for one byte.
        let decision = {
            let policy = policy_rx.borrow();
            crate::proxy::tls::decide(&host, &policy.tls)
        };

        if decision == crate::proxy::tls::TlsDecision::Drop {
            crate::metrics::inc_proxy_tls_dropped();
            connect.tags.push("tls-blocked".to_string());
            connect.end_time = Some(chrono::Utc::now());
            connect.close_reason = Some(CloseReason::PolicyDrop {
                detail: "TLS interception refused by policy".to_string(),
            });
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(connect))).await {
                tracing::warn!("Could not publish the blocked CONNECT flow: {e}");
            }
            return Ok(create_error_response(
                StatusCode::FORBIDDEN,
                "TLS interception is disabled for this host",
            ));
        }

        if decision == crate::proxy::tls::TlsDecision::Passthrough {
            crate::metrics::inc_proxy_tls_passthrough();
            connect.tags.push("tls-passthrough".to_string());
        }

        let tunnel_origin = origin.inside_tunnel(connect.id);
        let finish_on = on_flow.clone();
        if let Err(e) = on_flow
            .send(FlowUpdate::Full(Box::new(connect.clone())))
            .await
        {
            tracing::warn!("Could not publish the CONNECT flow: {e}");
        }

        let loop_detector = loop_detector.clone();
        let policy_rx = policy_rx.clone();

        tokio::task::spawn(async move {
            let outcome = match hyper::upgrade::on(req).await {
                Ok(upgraded) if decision == crate::proxy::tls::TlsDecision::Passthrough => {
                    tunnel::handle_passthrough_tunnel(upgraded, host, connector)
                        .await
                        .map_err(|e| e.to_string())
                }
                Ok(upgraded) => tunnel::handle_tunnel(
                    upgraded,
                    host,
                    client_addr,
                    tunnel_origin,
                    ca,
                    on_flow,
                    connector,
                    interceptor,
                    policy_rx,
                    target_addr,
                    loop_detector,
                    circuit_breaker,
                )
                .await
                .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };

            // The tunnel has ended, so the CONNECT flow can be closed with a real duration and a
            // reason. Until this landed there was nowhere for a tunnel's outcome to be recorded at
            // all: it is not a request/response pair, and nothing else outlives `handle_tunnel`.
            match &outcome {
                Ok(()) => {
                    connect.end_time = Some(chrono::Utc::now());
                    connect.close_reason = Some(CloseReason::Completed);
                }
                Err(reason) => {
                    tracing::error!("Tunnel error: {reason}");
                    connect.end_time = Some(chrono::Utc::now());
                    // A passthrough tunnel never parses anything, so its failures are connect/splice
                    // failures — reporting them as `ParserError` would blame a parser that never ran.
                    connect.close_reason =
                        Some(if decision == crate::proxy::tls::TlsDecision::Passthrough {
                            CloseReason::UpstreamClosed
                        } else {
                            CloseReason::ParserError {
                                detail: reason.clone(),
                            }
                        });
                    if let Layer::Http(http) = &mut connect.layer {
                        http.error = Some(reason.clone());
                    }
                }
            }
            let _ = finish_on.send(FlowUpdate::Full(Box::new(connect))).await;
        });
        return Ok(Response::new(
            Full::new(Bytes::new()).map_err(|e| e.into()).boxed(),
        ));
    }

    // Handle Standard HTTP / WebSocket
    handle_http_request(
        req,
        client_addr,
        origin,
        on_flow,
        connector,
        interceptor,
        false,
        policy_rx,
        target_addr,
        loop_detector,
        circuit_breaker,
        None,
        reverse,
    )
    .await
}

/// Move what the outbound transport measured onto the response.
///
/// The connector writes into `Flow.meta` because the flow has no response yet at that point; this is
/// the first place a response exists. Fields stay `None`/empty when the handshake belonged to a
/// different (pooled) exchange, so the capture never presents stale measurements as this request's.
fn apply_upstream_handshake(flow: &mut Flow) {
    let connect_ms = flow
        .meta
        .get("upstream_connect_ms")
        .and_then(|value| value.parse::<u64>().ok());
    let ssl_ms = flow
        .meta
        .get("upstream_ssl_ms")
        .and_then(|value| value.parse::<u64>().ok());
    let certificates: Vec<String> = flow
        .meta
        .get("upstream_tls_certificates")
        .and_then(|value| serde_json::from_str(value).ok())
        .unwrap_or_default();

    let Layer::Http(http) = &mut flow.layer else {
        return;
    };
    let Some(response) = &mut http.response else {
        return;
    };
    response.timing.connect_time_ms = connect_ms;
    response.timing.ssl_time_ms = ssl_ms;
    response.upstream_certificates = certificates;
}

/// Classify an outbound failure from the error text hyper/h2 produced.
///
/// `UpstreamError` erases the hyper error into an `io::Error`, so the typed cause is gone by the
/// time the proxy decides how to end the flow. The text is the remaining evidence, and the two
/// outcomes it must separate are genuine: `RST_STREAM`/CANCEL means *this exchange* was refused by
/// a live peer, while a closed connection means the peer went away. Reporting both as
/// `UpstreamClosed` made "retry the request" and "the upstream is gone" indistinguishable.
///
/// This is deliberately conservative: unknown text stays `UpstreamClosed`, because inventing a
/// reset that did not happen is worse than a less specific true statement.
fn upstream_close_reason(error: &crate::proxy::outbound::UpstreamError) -> CloseReason {
    use crate::proxy::outbound::UpstreamError;
    match error {
        UpstreamError::Reset { .. } => return CloseReason::Reset,
        UpstreamError::GoAway { detail } => {
            return CloseReason::GoAway {
                detail: detail.clone(),
            };
        }
        UpstreamError::Tls(detail) => {
            return CloseReason::TlsError {
                detail: detail.clone(),
            };
        }
        _ => {}
    }
    let text = error.to_string().to_ascii_lowercase();
    if text.contains("stream error")
        || text.contains("rst_stream")
        || text.contains("reset")
        || text.contains("cancel")
    {
        CloseReason::Reset
    } else {
        CloseReason::UpstreamClosed
    }
}

/// Declare one stage of an exchange's life, from the place that reached it.
///
/// A declaration rather than an inference (roadmap §4-4, §24.8): the typed event model exists so a
/// consumer stops working out what happened from which fields are populated, and synthesising these
/// from successive snapshots would put the guesswork straight back. `at` is the moment the proxy
/// reached the stage, so a consumer timing header arrival is not measuring its own latency.
async fn declare_stage(on_flow: &Sender<FlowUpdate>, flow: &Flow, stage: ExchangeStage) {
    if let Err(e) = on_flow
        .send(FlowUpdate::Stage {
            flow_id: flow.id.to_string(),
            stage,
            at: chrono::Utc::now(),
        })
        .await
    {
        // Not fatal: the snapshot stream still carries the exchange itself, and a consumer of stages
        // is a reader, not a participant.
        tracing::debug!("could not declare stage {stage:?} for {}: {e}", flow.id);
    }
}

/// Build the flow for one CONNECT instruction.
///
/// A tunnel is an exchange in its own right, and recording it is what lets the requests inside it
/// say which tunnel they came out of. The peers that model this agree on the shape and differ only in
/// presentation: mitmproxy creates an `HTTPFlow` for CONNECT and raises `http_connect` for it, and
/// Proxyman keeps connection detail in a panel of its own; Fiddler lists the tunnel as an ordinary
/// row and is asked how to turn that off. So this flow is tagged [`CONNECT_TAG`] — the engine records
/// the fact, and a host decides whether it belongs in a request list.
///
/// The CONNECT line carries no scheme, because establishing it is the whole point of the tunnel; the
/// target is therefore recorded with the scheme its own port implies, as mitmproxy represents a
/// client's `CONNECT example.com:443` as an https target. What was actually spoken appears on the
/// flows *inside* the tunnel, which observe the wire.
fn connect_flow(
    req: &Request<Incoming>,
    host: &str,
    client_addr: SocketAddr,
    connection_id: Uuid,
) -> Flow {
    let scheme = if host.ends_with(":80") {
        "http"
    } else {
        "https"
    };
    let url = Url::parse(&format!("{scheme}://{host}"))
        .unwrap_or_else(|_| Url::parse("http://unknown").unwrap());
    let version = format!("{:?}", req.version());

    let network = NetworkInfo {
        client_ip: client_addr.ip().to_string(),
        client_port: client_addr.port(),
        server_ip: "0.0.0.0".to_string(), // unknown: this engine does not dial on the client's behalf
        server_port: 0,
        server_host: Some(host.to_string()),
        protocol: TransportProtocol::TCP,
        // The CONNECT request itself is not TLS; the tunnel it opens may be, and the flows inside
        // record that for themselves.
        tls: false,
        tls_version: None,
        sni: None,
        alpn: None,
    };

    let request = HttpRequest {
        method: "CONNECT".to_string(),
        url,
        version: version.clone(),
        headers: req
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    value.to_str().unwrap_or_default().to_string(),
                )
            })
            .collect(),
        cookies: Vec::new(),
        query: Vec::new(),
        body: None,
        trailers: Vec::new(),
    };

    Flow {
        id: Uuid::new_v4(),
        start_time: chrono::Utc::now(),
        // The tunnel is still open; both are set when it ends.
        end_time: None,
        close_reason: None,
        network,
        layer: Layer::Http(HttpLayer {
            request,
            // `200 Connection Established` is the answer the client is given below, and it is the
            // reason the tunnel exists at all.
            response: Some(HttpResponse {
                status: 200,
                status_text: "Connection Established".to_string(),
                version,
                headers: Vec::new(),
                cookies: Vec::new(),
                body: None,
                trailers: Vec::new(),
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
        tags: vec![CONNECT_TAG.to_string()],
        meta: std::collections::HashMap::new(),
        resilience_trace: None,
        rule_variables: std::collections::HashMap::new(),
        matched_rules: Vec::new(),
        connection_id: Some(connection_id.to_string()),
        // A CONNECT has no parent: it *is* the parent.
        parent_flow_id: None,
        protocol_stack: http_protocol_stack(false, &format!("{:?}", req.version())),
    }
}

/// Frame observed bodies and report them, away from the connection task.
fn spawn_observed_body_reporter(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<ObservedBody>,
    on_flow: tokio::sync::mpsc::Sender<FlowUpdate>,
) {
    tokio::spawn(async move {
        while let Some(observed) = rx.recv().await {
            // Do not emit an empty HttpBody update: a TapBody dropped before polling (for example
            // when a response body is already buffered onto Flow or replaced by a rule) observes
            // 0 bytes, and sending an empty update would race with FlowUpdate::Full and wipe out
            // the recorded body in FlowStore.
            if observed.total_bytes == 0 && observed.bytes.is_empty() {
                continue;
            }
            let (encoding, content, grpc) = crate::proxy::body_codec::process_body_with_framing(
                &observed.bytes,
                &observed.headers,
            );
            let body = relay_core_api::flow::BodyData {
                encoding,
                content,
                size: observed.total_bytes,
                grpc,
            };
            let _ = on_flow.try_send(FlowUpdate::HttpBody {
                flow_id: observed.flow_id.clone(),
                direction: observed.direction.clone(),
                body,
                // Carried through from the observer, which is the only place that knows whether the
                // recorded prefix is all of it.
                truncated: observed.truncated,
            });
            if observed.truncated {
                crate::metrics::inc_proxy_body_degraded();
                crate::metrics::inc_proxy_stream_mode_degrade();
                let _ = on_flow.try_send(FlowUpdate::BodyBudgetExceeded {
                    flow_id: observed.flow_id,
                    direction: observed.direction,
                });
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_http_request<B>(
    req: Request<B>,
    client_addr: SocketAddr,
    origin: ExchangeOrigin,
    on_flow: Sender<FlowUpdate>,
    connector: Arc<dyn OutboundConnector>,
    interceptor: Arc<dyn Interceptor>,
    is_mitm: bool,
    policy_rx: watch::Receiver<ProxyPolicy>,
    target_addr: Option<SocketAddr>,
    loop_detector: Arc<LoopDetector>,
    circuit_breaker: Arc<CircuitBreaker>,
    tls: Option<crate::proxy::tls::TlsHandshake>,
    reverse: Option<Arc<ReverseProxyConfig>>,
) -> Result<Response<HttpBody>, Infallible>
where
    B: Body + Send + Sync + Unpin + 'static,
    B::Data: Send + Into<Bytes>,
    B::Error: Into<BoxError>,
{
    let policy = policy_rx.borrow().clone();

    // P1a: Track oversized requests for streaming-first pipeline.
    // Instead of hard-failing with PAYLOAD_TOO_LARGE, we allow the request
    // through and mark budget_exceeded so rules that need full body are skipped.
    let request_budget_exceeded = if let Some(cl) = req.headers().get(hyper::header::CONTENT_LENGTH)
        && let Ok(len) = cl.to_str().unwrap_or_default().parse::<usize>()
        && len > policy.max_body_size
    {
        true
    } else {
        false
    };

    // Create Flow
    let mut meta = parse_request_meta(&req, is_mitm);
    if let Some(ref rev) = reverse {
        apply_reverse_target(&mut meta, rev);
    }

    // Note: We don't read body here for streaming support
    let mut flow = create_initial_flow(
        meta,
        None,
        client_addr,
        is_mitm,
        false,
        &origin,
        tls.as_ref(),
    );
    if reverse.is_some() {
        flow.tags.push(REVERSE_TAG.to_string());
    }

    // P1a: Mark budget exceeded for oversized requests
    if request_budget_exceeded {
        flow.tags.push("budget-exceeded".to_string());
        flow.resilience_trace = Some(ResilienceTrace {
            budget_exceeded: true,
            ..flow.resilience_trace.clone().unwrap_or_default()
        });
    }

    // Check for WebSocket
    if hyper_tungstenite::is_upgrade_request(&req) {
        return handle_websocket_handshake(
            req,
            client_addr,
            origin,
            on_flow,
            connector,
            interceptor,
            is_mitm,
            policy_rx,
            target_addr,
            loop_detector,
            tls.clone(),
            reverse,
        )
        .await;
    }

    // Declare the two stages the request head establishes (roadmap §4-4). Declared from here because
    // this is the only place that knows the head was parsed: a consumer must not have to work out
    // "it started" from a field being non-empty, and §24.8 rules out synthesising it from snapshots.
    declare_stage(&on_flow, &flow, ExchangeStage::Started).await;
    declare_stage(&on_flow, &flow, ExchangeStage::RequestHeaders).await;

    if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
        tracing::error!("Failed to send flow update: {}", e);
    }

    // Phase 1: Request Headers Interception
    match interceptor.on_request_headers(&mut flow).await {
        InterceptionResult::Continue => {}
        InterceptionResult::Drop => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::PolicyDrop {
                detail: "request dropped by policy".to_string(),
            });
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on drop: {}", e);
            }
            return Ok(create_error_response(
                StatusCode::FORBIDDEN,
                "Request dropped by policy",
            ));
        }
        InterceptionResult::MockResponse(resp) => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::Completed);
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on mock: {}", e);
            }
            return Ok(mock_to_response(resp));
        }
        InterceptionResult::ModifiedRequest(_) => {}
        InterceptionResult::ModifiedResponse(res) => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::Completed);
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on modified response: {}", e);
            }
            return Ok(mock_to_response(res));
        }
        _ => {}
    }

    // Phase 2: Request Body Streaming & Interception
    let (_, body) = req.into_parts();
    let body: HttpBody = body
        .map_frame(|f| f.map_data(|d| d.into()))
        .map_err(|e| e.into())
        .boxed();

    // Wrap in TapBody for streaming visualization BEFORE interception
    let req_headers = if let Layer::Http(http) = &flow.layer {
        http.request.headers.clone()
    } else {
        vec![]
    };

    let observe_body = policy.body_observation != relay_core_api::body_plan::BodyObservation::Off;
    let observed_tx = if observe_body {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<ObservedBody>();
        spawn_observed_body_reporter(rx, on_flow.clone());
        Some(tx)
    } else {
        None
    };

    let tap_body = if observe_body {
        TapBody::new(
            body,
            flow.id.to_string(),
            on_flow.clone(),
            Direction::ClientToServer,
            policy.max_body_size,
            req_headers,
            observed_tx.clone(),
        )
    } else {
        TapBody::new_passthrough(
            body,
            flow.id.to_string(),
            on_flow.clone(),
            Direction::ClientToServer,
            req_headers,
        )
    };
    crate::metrics::inc_proxy_http_request();
    let mut current_body = tap_body.boxed();

    match interceptor.on_request(&mut flow, current_body).await {
        Ok(RequestAction::Continue(new_body)) => {
            current_body = new_body;
        }
        Ok(RequestAction::Drop) => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::PolicyDrop {
                detail: "request dropped by interceptor".to_string(),
            });
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on request drop: {}", e);
            }
            return Ok(create_error_response(
                StatusCode::FORBIDDEN,
                "Request dropped by interceptor",
            ));
        }
        Ok(RequestAction::MockResponse(res)) => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::Completed);
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on request mock: {}", e);
            }
            let (parts, body) = res.into_parts();
            return Ok(Response::from_parts(parts, body));
        }
        Err(e) => {
            tracing::error!("Interceptor error on_request: {}", e);
            return Ok(create_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Interceptor Error: {}", e),
            ));
        }
    }

    // RE2: Apply ThrottleBody if a Throttle rule set the rate in flow.meta
    if let Some(bps_str) = flow.meta.get("throttle_bytes_per_sec")
        && let Ok(bps) = bps_str.parse::<u64>()
        && bps > 0
    {
        current_body = crate::proxy::throttle::ThrottleBody::new(current_body, bps).boxed();
    }

    // Convergence: when an interceptor replaced the request body, the Flow holds the authoritative
    // plaintext bytes. Re-encode them symmetrically with the response path so an upstream expecting
    // gzip/deflate/br/zstd still receives valid compressed bytes, and drop Content-Encoding when
    // re-encoding is impossible (never lie about the wire encoding).
    // A body nobody replaced keeps streaming — buffering it would cost the streaming property
    // for nothing (roadmap §22).
    let flow_request_body = match request_body_from_flow_len(&flow) {
        Some(_) => match &flow.layer {
            Layer::Http(http) => http.request.body.clone(),
            _ => None,
        },
        None => None,
    };
    let mut request_encoding_applied: Option<String> = None;
    let mut request_wire_len: Option<usize> = None;
    if let Some(body_data) = &flow_request_body {
        let original_encoding = match &flow.layer {
            Layer::Http(http) => {
                crate::proxy::content_encoding::content_encoding_of(&http.request.headers)
            }
            _ => None,
        };
        let plain = body_data_to_bytes(Some(body_data));
        let (wire_bytes, encoding) = crate::proxy::content_encoding::encode_after_rewrite(
            &plain,
            original_encoding.as_deref(),
        );
        if encoding.is_none()
            && !crate::proxy::content_encoding::parse_encodings(original_encoding.as_deref())
                .is_empty()
        {
            flow.tags.push("body-encoding-dropped".to_string());
        }
        request_wire_len = Some(wire_bytes.len());
        request_encoding_applied = encoding;
        current_body = Full::new(Bytes::from(wire_bytes))
            .map_err(|e| -> BoxError { e.into() })
            .boxed();
    }

    let body_override = request_wire_len.map(|len| (len, request_encoding_applied.as_deref()));
    let forward_req = match build_forward_request_with_body_override(
        &mut flow,
        current_body,
        target_addr,
        &policy,
        &loop_detector,
        body_override,
    ) {
        Ok(req) => req,
        Err(res) => return Ok(res),
    };

    // P3: Circuit breaker check before upstream request.
    // When going through an upstream proxy, key on the proxy address so
    // that a failing upstream proxy isolates correctly from target hosts.
    let circuit_breaker_key = connector
        .upstream_proxy_url()
        .map(|u| u.to_string())
        .unwrap_or_else(|| {
            forward_req
                .uri()
                .authority()
                .map(|a| a.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        });
    if !circuit_breaker.allow_request(&circuit_breaker_key).await {
        // A request refused by an open circuit was never attempted, so it must not look like an
        // upstream failure. Counting it separately is what makes a breaker that fires on a transient
        // blip visible instead of leaving a healthy upstream looking broken.
        crate::metrics::inc_circuit_rejected();
        tracing::warn!(
            "Circuit breaker open for upstream {}, returning 503",
            circuit_breaker_key
        );
        // P4: Record circuit breaker open in resilience trace
        flow.resilience_trace = Some(ResilienceTrace {
            circuit_open: true,
            ..flow.resilience_trace.clone().unwrap_or_default()
        });
        // The exchange is finishing: record it so duration_ms can be computed.
        flow.end_time = Some(chrono::Utc::now());
        flow.close_reason = Some(CloseReason::PolicyDrop {
            detail: "circuit breaker open for upstream".to_string(),
        });
        if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
            tracing::error!("Failed to send flow update on circuit breaker: {}", e);
        }
        return Ok(create_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("Circuit breaker open for upstream {}", circuit_breaker_key),
        ));
    }

    // Send Request
    let upstream_start = std::time::Instant::now();
    let target_host = crate::proxy::outbound_client::host_without_brackets(
        forward_req.uri().host().unwrap_or("unknown"),
    )
    .to_string();
    let target_port = forward_req.uri().port_u16().unwrap_or(
        if forward_req.uri().scheme_str() == Some("https") {
            443
        } else {
            80
        },
    );
    let res = match tokio::time::timeout(
        std::time::Duration::from_millis(policy.request_timeout_ms),
        connector.send_request(forward_req, &target_host, target_port, &mut flow),
    )
    .await
    {
        Ok(Ok(res)) => {
            circuit_breaker.record_success(&circuit_breaker_key).await;
            res
        }
        Ok(Err(e)) => {
            circuit_breaker.record_failure(&circuit_breaker_key).await;
            tracing::error!("Upstream request failed: {}", e);
            // P4: Record upstream error in resilience trace
            flow.resilience_trace = Some(ResilienceTrace {
                upstream_errors: vec![format!("Upstream Error: {}", e)],
                ..flow.resilience_trace.clone().unwrap_or_default()
            });
            if let Layer::Http(http) = &mut flow.layer {
                http.error = Some(format!("Upstream Error: {}", e));
            }
            // The exchange is finishing: record it so duration_ms can be computed. A stream that
            // the peer reset is not the same event as a connection that closed, and the difference
            // is what tells a reader whether to retry, so it is classified rather than flattened.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(upstream_close_reason(&e));
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on upstream error: {}", e);
            }
            return Ok(create_error_response(
                StatusCode::BAD_GATEWAY,
                format!("Upstream Error: {}", e),
            ));
        }
        Err(_) => {
            circuit_breaker.record_failure(&circuit_breaker_key).await;
            tracing::error!("Upstream request timed out");
            // Record timeout in resilience trace
            // We use a single tokio::time::timeout wrapping the entire upstream
            // request, so we cannot reliably distinguish connect vs read.
            // Mark as "total" rather than guessing.
            flow.resilience_trace = Some(ResilienceTrace {
                upstream_errors: vec!["Upstream Request Timed Out".to_string()],
                timeout_type: Some("total".to_string()),
                ..flow.resilience_trace.clone().unwrap_or_default()
            });
            if let Layer::Http(http) = &mut flow.layer {
                http.error = Some("Upstream Request Timed Out".to_string());
            }
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::Timeout {
                kind: "total".to_string(),
            });
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on upstream timeout: {}", e);
            }
            return Ok(create_error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "Upstream Request Timed Out",
            ));
        }
    };

    // Phase 3: Response Headers Interception
    let (mut res_parts, res_body) = res.into_parts();

    let mut res_body: HttpBody = res_body
        .map_frame(|f| f.map_data(|d| d))
        .map_err(|e| e.into())
        .boxed();

    // Apply QUIC Downgrade
    apply_quic_downgrade(&mut res_parts, &mut flow, &policy);

    update_flow_with_response_headers(
        &mut flow,
        res_parts.status,
        res_parts.version,
        &res_parts.headers,
    );
    apply_upstream_handshake(&mut flow);
    declare_stage(&on_flow, &flow, ExchangeStage::ResponseHeaders).await;

    // Decide the response body's plan from two explicit inputs: whether a stage will inspect it
    // (declared by the rule engine during the request phase, because at this header moment it is too
    // late to retain anything) and how much the host wants to observe. `PassThrough` keeps
    // streaming, so an exchange nobody inspects and nobody displays pays nothing (roadmap §22).
    // A response rule or script publishes this during the request. The stored number is that
    // caller's budget; cap it at the policy so a script asking for "whatever the host allows"
    // cannot buffer without a limit. Absent means nobody rewrites, so observation decides.
    let declared_body_budget = crate::rule::stage_guard::response_body_budget(&flow);
    let response_body_plan =
        relay_core_api::body_plan::decide(relay_core_api::body_plan::BodyPlanInputs {
            has_body_stage_rules: declared_body_budget.is_some(),
            has_body_hook_script: false,
            has_body_intercept: false,
            observation: policy.body_observation,
            budget: declared_body_budget
                .map(|n| n.min(policy.rule_body_inspect_budget))
                .unwrap_or(policy.rule_body_inspect_budget),
        });

    // An open response (no Content-Length, or an event stream) must not be read to completion
    // before the client sees the headers. A rewrite that needs the whole body is skipped; the
    // bytes keep streaming. The mark is applied again after header hooks, which drop `meta`.
    let response_streams = response_must_stream(&res_parts.headers);
    let buffer_for_rewrite = !response_streams
        && matches!(
            response_body_plan,
            relay_core_api::body_plan::BodyPlan::Buffer { .. }
        );

    if let relay_core_api::body_plan::BodyPlan::Buffer { limit: budget } = response_body_plan
        && buffer_for_rewrite
    {
        let taken = std::mem::replace(
            &mut res_body,
            Full::new(Bytes::new())
                .map_err(|e| -> BoxError { e.into() })
                .boxed(),
        );
        match buffer_body_within_budget(taken, budget).await {
            Ok((snapshot, forwarded)) => {
                if snapshot.truncated {
                    flow.tags.push("rule_skipped:body_truncated".to_string());
                } else {
                    let headers = headers_for_direction(&flow, Direction::ServerToClient);
                    // Record decoded: the response body stage runs immediately after this, and a
                    // filter on a gzip/br/zstd body must see plaintext (roadmap §24.3).
                    record_decoded_body_on_flow(
                        &mut flow,
                        Direction::ServerToClient,
                        &snapshot.bytes,
                        snapshot.total_bytes,
                        &headers,
                    );
                    // Tell later interceptors the body is already on the flow.
                    crate::rule::stage_guard::mark_body_captured(&mut flow);
                }
                res_body = forwarded;
            }
            Err(e) => {
                // Never let inspection failure break traffic; the bytes were consumed while being
                // read, so the honest outcome is an empty body plus a warning.
                tracing::warn!("Failed to retain response body for rule inspection: {}", e);
            }
        }
    }

    let ttfbs_ms = upstream_start.elapsed().as_millis() as u64;
    if let Layer::Http(http) = &mut flow.layer
        && let Some(response) = &mut http.response
    {
        response.timing.time_to_first_byte = Some(ttfbs_ms);
    }

    match interceptor.on_response_headers(&mut flow).await {
        InterceptionResult::Continue => {}
        InterceptionResult::Drop => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::PolicyDrop {
                detail: "response dropped by policy".to_string(),
            });
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on response drop: {}", e);
            }
            return Ok(create_error_response(
                StatusCode::FORBIDDEN,
                "Response dropped by policy",
            ));
        }
        InterceptionResult::MockResponse(resp) => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::Completed);
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on response mock: {}", e);
            }
            return Ok(mock_to_response(resp));
        }
        InterceptionResult::ModifiedResponse(resp) => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::Completed);
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on response modification: {}", e);
            }
            return Ok(mock_to_response(resp));
        }
        _ => {}
    }

    if response_streams {
        // Header hooks replace the flow from JSON and drop this mark. Put it back before the
        // body hook, which would otherwise read the stream until it ended.
        crate::rule::stage_guard::mark_response_streaming(&mut flow);
        if matches!(
            response_body_plan,
            relay_core_api::body_plan::BodyPlan::Buffer { .. }
        ) && !flow
            .tags
            .iter()
            .any(|tag| tag == "rule_skipped:streaming_body")
        {
            flow.tags.push("rule_skipped:streaming_body".to_string());
        }
    }

    // Phase 4: Response Body Streaming & Interception (body boxed and retained in Phase 3)
    // Wrap in TapBody for streaming visualization BEFORE interception
    let res_headers = if let Layer::Http(http) = &flow.layer {
        http.response
            .as_ref()
            .map(|r| r.headers.clone())
            .unwrap_or_default()
    } else {
        vec![]
    };

    // A `text/event-stream` response is parsed as it streams (roadmap §7.2): the events are pushed
    // as they complete, rather than making a reader wait for a body that may never end. Every other
    // content type skips the parser entirely.
    //
    // When Phase 3 already materialized the response body onto `flow` (e.g. `BodyObservation::Full`
    // or a body-stage rule), do not install a second capturing tap that would be dropped unpolled
    // when the buffered body is reframed below.
    let response_body_already_captured = matches!(
        &flow.layer,
        Layer::Http(http) if http.response.as_ref().and_then(|r| r.body.as_ref()).is_some()
    );
    let tap_res_body = if observe_body && !response_body_already_captured {
        TapBody::new(
            res_body,
            flow.id.to_string(),
            on_flow.clone(),
            Direction::ServerToClient,
            policy.max_body_size,
            res_headers,
            observed_tx.clone(),
        )
        .tap_event_stream()
    } else {
        TapBody::new_passthrough(
            res_body,
            flow.id.to_string(),
            on_flow.clone(),
            Direction::ServerToClient,
            res_headers,
        )
        .tap_event_stream()
    };
    let mut current_res_body = tap_res_body.boxed();

    match interceptor.on_response(&mut flow, current_res_body).await {
        Ok(ResponseAction::Continue(new_body)) => {
            current_res_body = new_body;
        }
        Ok(ResponseAction::Drop) => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::PolicyDrop {
                detail: "response dropped by interceptor".to_string(),
            });
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!("Failed to send flow update on response body drop: {}", e);
            }
            return Ok(create_error_response(
                StatusCode::FORBIDDEN,
                "Response dropped by interceptor",
            ));
        }
        Ok(ResponseAction::ModifiedResponse(res)) => {
            // The exchange is finishing: record it so duration_ms can be computed.
            flow.end_time = Some(chrono::Utc::now());
            flow.close_reason = Some(CloseReason::Completed);
            if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
                tracing::error!(
                    "Failed to send flow update on response body modification: {}",
                    e
                );
            }
            let (parts, body) = res.into_parts();
            return Ok(Response::from_parts(parts, body));
        }
        Err(e) => {
            tracing::error!("Interceptor error on_response: {}", e);
            return Ok(create_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Interceptor Error: {}", e),
            ));
        }
    }

    // RE2: Apply ThrottleBody to response if a Throttle rule set the rate in flow.meta
    if let Some(bps_str) = flow.meta.get("throttle_bytes_per_sec")
        && let Ok(bps) = bps_str.parse::<u64>()
        && bps > 0
    {
        current_res_body = crate::proxy::throttle::ThrottleBody::new(current_res_body, bps).boxed();
    }

    // Convergence: the Flow is the single source of truth for the response head, so mutations made
    // by any interceptor reach the client.
    let mut res_parts = build_client_response_head(&flow, &res_parts);

    // A replaced response body makes the Flow authoritative for the body too: discard the upstream
    // stream and reframe, exactly as the request direction does.
    if let Some(body_data) = match &flow.layer {
        Layer::Http(http) => http.response.as_ref().and_then(|r| r.body.clone()),
        _ => None,
    } {
        // The replacement is plaintext authored by a rule/script/interceptor, while the upstream
        // reply may have been compressed. Re-encode to match what the client expects where we can,
        // and otherwise drop the header — never send plaintext while claiming it is compressed.
        let original_encoding = res_parts
            .headers
            .get(hyper::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let plain = body_data_to_bytes(Some(&body_data));
        let (wire_bytes, encoding) = crate::proxy::content_encoding::encode_after_rewrite(
            &plain,
            original_encoding.as_deref(),
        );
        if encoding.is_none() && original_encoding.is_some() {
            flow.tags.push("body-encoding-dropped".to_string());
        }

        let new_len = wire_bytes.len();
        current_res_body = Full::new(Bytes::from(wire_bytes))
            .map_err(|e| -> BoxError { e.into() })
            .boxed();

        // Rebuild the head so framing describes the replacement rather than the upstream stream.
        let reframed = reframe_response_headers_for_replaced_body(
            &res_parts
                .headers
                .iter()
                .map(|(k, v)| {
                    (
                        k.to_string(),
                        String::from_utf8_lossy(v.as_bytes()).to_string(),
                    )
                })
                .collect::<Vec<_>>(),
            new_len,
        );
        let mut headers = hyper::HeaderMap::new();
        for (k, v) in &reframed {
            if let (Ok(name), Ok(value)) = (
                hyper::header::HeaderName::from_bytes(k.as_bytes()),
                hyper::header::HeaderValue::from_str(v),
            ) {
                headers.insert(name, value);
            }
        }
        // State the encoding actually applied, if any.
        if let Some(encoding) = encoding
            && let Ok(value) = hyper::header::HeaderValue::from_str(&encoding)
        {
            headers.insert(hyper::header::CONTENT_ENCODING, value);
        }
        res_parts.headers = headers;
    }

    // Record time-to-last-byte as total upstream-to-client latency
    if let Layer::Http(http) = &mut flow.layer
        && let Some(response) = &mut http.response
    {
        response.timing.time_to_last_byte = Some(upstream_start.elapsed().as_millis() as u64);
    }

    // Mark the exchange complete. Without this, `FlowSummary.duration_ms` — derived solely from
    // `end_time` — was always null, and consumers could not distinguish a finished exchange from a
    // stalled one. It is set after the timing fields so the emitted flow carries the full record.
    flow.end_time = Some(chrono::Utc::now());
    flow.close_reason = Some(CloseReason::Completed);
    if let Err(e) = on_flow.send(FlowUpdate::Full(Box::new(flow.clone()))).await {
        tracing::error!("Failed to send final flow update: {}", e);
    }

    Ok(Response::from_parts(res_parts, current_res_body))
}

/// A response whose body has no declared end, or that is an event stream.
///
/// Waiting for that body before the response headers leaves the client with nothing to read.
fn response_must_stream(headers: &hyper::HeaderMap) -> bool {
    let event_stream = headers
        .get(hyper::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("text/event-stream")
        });
    event_stream || !headers.contains_key(hyper::header::CONTENT_LENGTH)
}

pub(crate) fn apply_quic_downgrade(
    parts: &mut hyper::http::response::Parts,
    flow: &mut relay_core_api::flow::Flow,
    policy: &ProxyPolicy,
) {
    use relay_core_api::policy::QuicMode;
    if policy.quic_mode == QuicMode::Downgrade {
        if parts.headers.remove("Alt-Svc").is_some() {
            flow.tags.push("quic-downgraded".to_string());
        }
        if policy.quic_downgrade_clear_cache {
            parts.headers.insert(
                "Clear-Site-Data",
                hyper::header::HeaderValue::from_static("\"cache\""),
            );
        }
    }
}

#[cfg(test)]
mod http_tests;
