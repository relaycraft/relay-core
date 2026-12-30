use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc::Sender, watch};
use tracing::{error, info};
use uuid::Uuid;

use crate::capture::CaptureSource;
use crate::capture::loop_detection::LoopDetector;
use crate::interceptor::{ConnectAction, ConnectionInfo, ENGINE_INDEX, Interceptor};
use crate::proxy::circuit_breaker::CircuitBreaker;
use crate::proxy::http::handle_request;
use crate::proxy::http_utils::{ExchangeOrigin, HttpsClient};
use crate::proxy::outbound::{
    DirectConnector, HttpUpstreamConnector, HttpsUpstreamConnector, OutboundConnector,
};
use crate::proxy::reverse::ProxyMode;
use crate::rule::engine::executor::{ConnectOverride, RuleEngine};
use crate::tls::CertificateAuthority;
use chrono::Utc;
use relay_core_api::flow::{Flow, FlowUpdate, Layer, NetworkInfo, TcpLayer, TransportProtocol};
use relay_core_api::policy::ProxyPolicy;
use relay_core_api::rule::RuleStage;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use url::Url;

static CONN_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Start the HTTP Proxy Server in regular forward/transparent mode.
#[allow(clippy::too_many_arguments)]
pub async fn start_proxy<S>(
    source: S,
    on_flow: Sender<FlowUpdate>,
    interceptor: Arc<dyn Interceptor>,
    ca: Arc<CertificateAuthority>,
    policy: watch::Receiver<ProxyPolicy>,
    client: Option<Arc<HttpsClient>>,
    shutdown_rx: Option<tokio::sync::oneshot::Receiver<()>>,
    rule_engine: Option<Arc<RuleEngine>>,
) -> crate::error::Result<()>
where
    S: CaptureSource + Send + 'static,
    S::IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    start_proxy_with_mode(
        source,
        on_flow,
        interceptor,
        ca,
        policy,
        client,
        shutdown_rx,
        rule_engine,
        ProxyMode::Forward,
    )
    .await
}

/// Start the HTTP Proxy Server with an explicit listener [`ProxyMode`] (forward or reverse).
#[allow(clippy::too_many_arguments)]
pub async fn start_proxy_with_mode<S>(
    mut source: S,
    on_flow: Sender<FlowUpdate>,
    interceptor: Arc<dyn Interceptor>,
    ca: Arc<CertificateAuthority>,
    policy: watch::Receiver<ProxyPolicy>,
    client: Option<Arc<HttpsClient>>,
    shutdown_rx: Option<tokio::sync::oneshot::Receiver<()>>,
    rule_engine: Option<Arc<RuleEngine>>,
    mode: ProxyMode,
) -> crate::error::Result<()>
where
    S: CaptureSource + Send + 'static,
    S::IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let reverse_config = mode.reverse_config().cloned().map(Arc::new);
    tracing::debug!("RelayCore proxy engine starting");
    info!("CA Loaded. Root cert:\n{}", ca.get_ca_cert_pem());
    let startup_policy = policy.borrow().clone();
    info!("Proxy Policy: {:?}", startup_policy);

    // Initialize the outbound HTTP client from the policy. An explicitly injected client wins:
    // tests and embedders use that to control trust themselves, and a policy that silently ignored
    // the injected client would make the parameter meaningless.
    let injected_client = client.is_some();
    let mut current_client = match client {
        Some(client) => client,
        None => Arc::new(
            crate::proxy::upstream_tls::build_upstream_client_with_key_log(
                &startup_policy.upstream_tls,
                startup_policy.tls.key_log_path.as_deref(),
            )
            .map_err(crate::error::RelayError::Proxy)?,
        ),
    };

    // Initialize OutboundConnector based on ProxyPolicy.upstream.
    // Later changes to `upstream` or `upstream_tls` replace it; each accepted connection reads the
    // current one.
    let connector = match build_outbound(
        startup_policy.upstream.as_ref(),
        current_client.clone(),
        &startup_policy.upstream_tls,
    )
    .await
    {
        Ok(connector) => connector,
        Err(error) => {
            tracing::error!("{error}, aborting startup (fail_open=false)");
            return Err(crate::error::RelayError::Proxy(error));
        }
    };
    let (connector_tx, connector_rx) = watch::channel(connector);
    {
        let mut policy_updates = policy.clone();
        tokio::spawn(async move {
            let mut applied_upstream = policy_updates.borrow().upstream.clone();
            let mut applied_upstream_tls = policy_updates.borrow().upstream_tls.clone();
            let mut applied_key_log = policy_updates.borrow().tls.key_log_path.clone();
            loop {
                if policy_updates.changed().await.is_err() {
                    break;
                }
                let (next_upstream, next_upstream_tls, next_key_log) = {
                    let policy = policy_updates.borrow();
                    (
                        policy.upstream.clone(),
                        policy.upstream_tls.clone(),
                        policy.tls.key_log_path.clone(),
                    )
                };
                let upstream_changed = upstream_config_changed(&applied_upstream, &next_upstream);
                let tls_changed =
                    applied_upstream_tls != next_upstream_tls || applied_key_log != next_key_log;
                if !upstream_changed && !tls_changed {
                    continue;
                }

                // A new verification policy means a new client: hyper's connection pool is part of
                // the client, and reusing it would keep serving connections built under the old
                // trust settings — exactly when an operator tightened them.
                let next_client = if injected_client {
                    current_client.clone()
                } else if tls_changed {
                    match crate::proxy::upstream_tls::build_upstream_client_with_key_log(
                        &next_upstream_tls,
                        next_key_log.as_deref(),
                    ) {
                        Ok(client) => Arc::new(client),
                        Err(error) => {
                            tracing::error!(
                                "upstream TLS policy was not applied ({error}); the previous client \
                                 and connector stay in use"
                            );
                            continue;
                        }
                    }
                } else {
                    current_client.clone()
                };

                match build_outbound(
                    next_upstream.as_ref(),
                    next_client.clone(),
                    &next_upstream_tls,
                )
                .await
                {
                    Ok(connector) => {
                        applied_upstream = next_upstream;
                        applied_upstream_tls = next_upstream_tls;
                        applied_key_log = next_key_log;
                        current_client = next_client;
                        let _ = connector_tx.send(connector);
                    }
                    Err(error) => {
                        tracing::error!(
                            "upstream proxy was not replaced ({error}); the previous connector stays in use"
                        );
                    }
                }
            }
        });
    }

    // Initialize Loop Detector
    let listen_addrs = source.listen_addrs().into_iter().collect();
    let loop_detector = Arc::new(LoopDetector::new(listen_addrs));
    {
        let loop_detector_bg = loop_detector.clone();
        tokio::spawn(async move {
            // Prime local interface cache at startup.
            loop_detector_bg.refresh_local_addrs().await;
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            loop {
                ticker.tick().await;
                loop_detector_bg.refresh_local_addrs().await;
            }
        });
    }

    // Initialize Circuit Breaker (P3) from policy: its threshold and backoff decide how a transient
    // upstream blip is amplified, so they are configuration rather than constants.
    let circuit_breaker = Arc::new(CircuitBreaker::from_policy(&startup_policy.circuit_breaker));

    // When configured as an HTTPS inbound reverse proxy, build and validate the TlsAcceptor
    // before entering the accept loop so bad certificates fail fast at listener startup.
    let inbound_tls_acceptor = match reverse_config
        .as_ref()
        .and_then(|cfg| cfg.inbound_tls.as_ref())
    {
        Some(tls_cfg) => Some(
            crate::proxy::reverse::build_inbound_tls_acceptor(tls_cfg, &ca)
                .await
                .map_err(crate::error::RelayError::Proxy)?,
        ),
        None => None,
    };

    let mut shutdown_rx = shutdown_rx;

    loop {
        // Accept connection from abstract source or handle shutdown
        let connection_result = tokio::select! {
            res = source.accept() => res,
            _ = async {
                if let Some(rx) = shutdown_rx.as_mut() {
                    rx.await.ok();
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                info!("RelayCore Proxy received shutdown signal");
                break;
            }
        };

        let connection = match connection_result {
            Ok(conn) => conn,
            Err(e) => {
                error!("Error accepting connection: {}", e);
                continue;
            }
        };

        let stream = connection.stream;
        let client_addr = connection.client_addr;
        let target_addr = connection.target_addr;

        let conn_id = Uuid::new_v4();
        let conn_info = ConnectionInfo {
            id: conn_id,
            client_addr,
            server_addr: target_addr,
            // TODO: extract SNI from TLS ClientHello (requires pre-rustls intercept)
            tls_sni: None,
        };

        match interceptor.on_connect(&conn_info).await {
            ConnectAction::Drop { reason } => {
                info!("Connection {} dropped by onConnect: {}", conn_id, reason);
                interceptor
                    .on_disconnect(&conn_info, &Default::default())
                    .await;
                continue;
            }
            ConnectAction::Allow => {}
        }

        let mut connect_target = target_addr;
        if let Some(ref engine) = rule_engine
            && engine.has_rules_for_stage(RuleStage::Connect)
        {
            let mut flow = Flow {
                id: conn_id,
                start_time: Utc::now(),
                end_time: None,
                close_reason: None,
                network: NetworkInfo {
                    client_ip: client_addr.ip().to_string(),
                    client_port: client_addr.port(),
                    server_ip: target_addr.map(|a| a.ip().to_string()).unwrap_or_default(),
                    server_port: target_addr.map(|a| a.port()).unwrap_or(0),
                    server_host: None,
                    protocol: TransportProtocol::TCP,
                    tls: false,
                    tls_version: None,
                    sni: None,
                    alpn: None,
                },
                layer: Layer::Tcp(TcpLayer {
                    bytes_up: 0,
                    bytes_down: 0,
                }),
                tags: vec![],
                meta: HashMap::new(),
                resilience_trace: None,
                rule_variables: HashMap::new(),
                matched_rules: vec![],
                // The Connect stage runs against a flow built for the connection itself, so it is
                // this connection's — and this is a TCP accept, nothing above it yet.
                connection_id: Some(conn_id.to_string()),
                parent_flow_id: None,
                protocol_stack: vec!["tcp".to_string()],
            };
            let ctx = engine.execute(RuleStage::Connect, &mut flow).await;
            if ctx.is_terminated() {
                info!("Connection {} terminated by Connect stage rule", conn_id);
                interceptor
                    .on_disconnect(&conn_info, &Default::default())
                    .await;
                continue;
            }
            if let Some(conn_override) = &ctx.connect_override {
                match conn_override {
                    ConnectOverride::ForwardPort { host, port } => {
                        // The rule may name a host, not just a port. Previously the host was
                        // discarded and only the port was honoured, which sent traffic to the
                        // original destination's IP on a new port instead of to the named host.
                        match resolve_forward_port_target(host, *port, target_addr.map(|a| a.ip()))
                        {
                            Some(addr) => {
                                connect_target = Some(addr);
                                tracing::debug!("Connect stage ForwardPort -> {}", addr);
                            }
                            None => {
                                tracing::warn!(
                                    "Connect stage ForwardPort has no resolvable target; leaving the \
                                     connection target unchanged"
                                );
                            }
                        }
                    }
                    ConnectOverride::RedirectIp { ip } => {
                        let port = connect_target.map(|a| a.port()).unwrap_or(0);
                        connect_target = Some(SocketAddr::new(*ip, port));
                        tracing::debug!("Connect stage RedirectIp -> {}", ip);
                    }
                    ConnectOverride::SetTtl { ttl } => {
                        // Socket-level TTL application requires access to the raw
                        // TcpStream before it enters the hyper HTTP stack, which is
                        // not feasible with the current connection model.
                        // Deferred to 1.x.
                        tracing::warn!(
                            "Connect stage SetTtl({}) is not yet implemented; TTL unchanged",
                            ttl
                        );
                    }
                }
            }
        }

        let target_addr = connect_target;

        let on_flow = on_flow.clone();
        let ca = ca.clone();
        let connector_rx = connector_rx.clone();
        let interceptor = interceptor.clone();
        let policy = policy.clone();
        let loop_detector = loop_detector.clone();

        let circuit_breaker = circuit_breaker.clone();
        let reverse_config = reverse_config.clone();
        let inbound_tls_acceptor = inbound_tls_acceptor.clone();

        let engine_index = CONN_COUNTER.fetch_add(1, Ordering::Relaxed);

        let conn_info_2 = conn_info.clone();
        let interceptor_2 = interceptor.clone();
        let conn_meter = crate::metrics::ConnectionMeter::new();
        tokio::task::spawn(ENGINE_INDEX.scope(engine_index, async move {
            let conn_start = Instant::now();
            let origin = ExchangeOrigin::new(conn_id);
            let flows = origin.flows.clone();
            let result = if let Some(acceptor) = inbound_tls_acceptor {
                match acceptor.accept(stream).await {
                    Ok(tls_stream) => {
                        let handshake = {
                            let (_, conn) = tls_stream.get_ref();
                            crate::proxy::tls::TlsHandshake {
                                sni: conn.server_name().map(str::to_string),
                                alpn: conn
                                    .alpn_protocol()
                                    .map(|p| String::from_utf8_lossy(p).into_owned()),
                                version: conn.protocol_version().map(|v| match v {
                                    rustls::ProtocolVersion::TLSv1_2 => "TLSv1.2".to_string(),
                                    rustls::ProtocolVersion::TLSv1_3 => "TLSv1.3".to_string(),
                                    other => format!("{other:?}"),
                                }),
                            }
                        };
                        let mut builder = hyper_util::server::conn::auto::Builder::new(
                            hyper_util::rt::TokioExecutor::new(),
                        );
                        builder
                            .http1()
                            .timer(hyper_util::rt::TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(10))
                            .preserve_header_case(true)
                            .title_case_headers(true);
                        builder
                            .serve_connection_with_upgrades(
                                TokioIo::new(tls_stream),
                                service_fn(move |req| {
                                    let connector = connector_rx.borrow().clone();
                                    let origin = origin.clone();
                                    let on_flow = on_flow.clone();
                                    let interceptor = interceptor.clone();
                                    let policy = policy.clone();
                                    let loop_detector = loop_detector.clone();
                                    let circuit_breaker = circuit_breaker.clone();
                                    let reverse_config = reverse_config.clone();
                                    let handshake = handshake.clone();
                                    async move {
                                        if req.method() == hyper::Method::CONNECT {
                                            return Ok(
                                                crate::proxy::http_utils::create_error_response(
                                                    hyper::StatusCode::METHOD_NOT_ALLOWED,
                                                    "CONNECT is not supported on a reverse proxy listener",
                                                ),
                                            );
                                        }
                                        crate::proxy::http::handle_http_request(
                                            req,
                                            client_addr,
                                            origin,
                                            on_flow,
                                            connector,
                                            interceptor,
                                            true,
                                            policy,
                                            target_addr,
                                            loop_detector,
                                            circuit_breaker,
                                            Some(handshake),
                                            reverse_config,
                                        )
                                        .await
                                    }
                                }),
                            )
                            .await
                    }
                    Err(e) => {
                        tracing::warn!(
                            client = %client_addr,
                            error = %e,
                            "inbound reverse TLS handshake failed"
                        );
                        Ok(())
                    }
                }
            } else {
                // Both protocols on the plaintext listener, detected from the connection preface. An
                // H2 client that speaks plaintext (h2c, "prior knowledge") is how gRPC is used inside a
                // network that does not terminate TLS; serving only HTTP/1.1 meant those requests were
                // parsed as HTTP/1.1 or rejected outright, so they could not be captured at all.
                // H1 clients are unaffected: `auto` only chooses H2 when it sees the H2 preface.
                let mut builder = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .http1_only();
                builder
                    .http1()
                    .timer(hyper_util::rt::TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(10))
                    .preserve_header_case(true)
                    .title_case_headers(true);
                builder
                    .serve_connection_with_upgrades(
                        TokioIo::new(stream),
                        service_fn(move |req| {
                            let connector = connector_rx.borrow().clone();
                            handle_request(
                                req,
                                client_addr,
                                origin.clone(),
                                on_flow.clone(),
                                ca.clone(),
                                connector,
                                interceptor.clone(),
                                target_addr,
                                policy.clone(),
                                loop_detector.clone(),
                                circuit_breaker.clone(),
                                reverse_config.clone(),
                            )
                        }),
                    )
                    .await
            };

            let stats = crate::interceptor::ConnectionStats {
                duration_ms: conn_start.elapsed().as_millis() as u64,
                bytes_sent: conn_meter.snapshot_bytes_sent(),
                bytes_received: conn_meter.snapshot_bytes_recv(),
                flows_count: flows.load(Ordering::Relaxed),
            };
            interceptor_2.on_disconnect(&conn_info_2, &stats).await;

            if let Err(err) = result {
                error!("Error serving connection: {:?}", err);
            }
        }));
    }

    Ok(())
}

/// Resolve a `ForwardPort` connect override to a concrete address.
///
/// `host` may be empty (keep the original IP, change only the port), an IP literal, or a hostname.
/// Returns `None` when nothing can be resolved, so the caller leaves the target unchanged rather
/// than dialling `0.0.0.0`.
pub(crate) fn resolve_forward_port_target(
    host: &str,
    port: u16,
    original_ip: Option<IpAddr>,
) -> Option<SocketAddr> {
    let ip = match host {
        "" => original_ip,
        host => match host.parse::<IpAddr>() {
            Ok(ip) => Some(ip),
            Err(_) => match std::net::ToSocketAddrs::to_socket_addrs(&(host, port)) {
                Ok(mut addrs) => addrs.next().map(|a| a.ip()),
                Err(e) => {
                    tracing::warn!("ForwardPort could not resolve {}: {}", host, e);
                    None
                }
            },
        },
    };

    ip.or(original_ip).map(|ip| SocketAddr::new(ip, port))
}

fn upstream_config_changed(
    left: &Option<relay_core_api::policy::UpstreamProxyConfig>,
    right: &Option<relay_core_api::policy::UpstreamProxyConfig>,
) -> bool {
    match (left, right) {
        (None, None) => false,
        (Some(left), Some(right)) => {
            left.proxy_url != right.proxy_url
                || left.bypass_hosts != right.bypass_hosts
                || left.fail_open != right.fail_open
                || upstream_auth_changed(left.auth.as_ref(), right.auth.as_ref())
        }
        _ => true,
    }
}

fn upstream_auth_changed(
    left: Option<&relay_core_api::policy::UpstreamAuth>,
    right: Option<&relay_core_api::policy::UpstreamAuth>,
) -> bool {
    match (left, right) {
        (None, None) => false,
        (Some(left), Some(right)) => {
            left.username != right.username
                || secrecy::ExposeSecret::expose_secret(&left.password)
                    != secrecy::ExposeSecret::expose_secret(&right.password)
        }
        _ => true,
    }
}

async fn build_outbound(
    upstream: Option<&relay_core_api::policy::UpstreamProxyConfig>,
    client: Arc<HttpsClient>,
    tls_policy: &relay_core_api::policy::UpstreamTlsPolicy,
) -> Result<Arc<dyn OutboundConnector>, String> {
    let Some(upstream) = upstream else {
        return Ok(Arc::new(DirectConnector::new(client)));
    };
    let scheme = Url::parse(&upstream.proxy_url)
        .map(|url| url.scheme().to_string())
        .unwrap_or_else(|_| "http".to_string());
    let built = if scheme == "https" {
        HttpsUpstreamConnector::new(upstream, client.clone(), tls_policy)
            .await
            .map(|connector| Arc::new(connector) as Arc<dyn OutboundConnector>)
    } else {
        HttpUpstreamConnector::new(upstream, client.clone(), tls_policy)
            .await
            .map(|connector| Arc::new(connector) as Arc<dyn OutboundConnector>)
    };
    match built {
        Ok(connector) => Ok(connector),
        Err(error) if upstream.fail_open => {
            tracing::warn!(
                "Failed to create upstream connector: {:?}, falling back to direct (fail_open=true)",
                error
            );
            Ok(Arc::new(DirectConnector::new(client)))
        }
        Err(error) => Err(format!("upstream proxy configuration failed: {error}")),
    }
}

#[cfg(test)]
mod forward_port_tests {
    use super::resolve_forward_port_target;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    #[test]
    fn empty_host_keeps_the_original_ip_and_changes_only_the_port() {
        let original = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
        assert_eq!(
            resolve_forward_port_target("", 8443, Some(original)),
            Some(SocketAddr::new(original, 8443))
        );
    }

    #[test]
    fn ip_literal_is_used_directly() {
        assert_eq!(
            resolve_forward_port_target("127.0.0.1", 9443, None),
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9443))
        );
    }

    #[test]
    fn hostname_is_resolved_rather_than_ignored() {
        // "localhost" must resolve to a loopback address; before the fix the host was discarded
        // entirely and the original IP was reused.
        let resolved =
            resolve_forward_port_target("localhost", 8081, None).expect("localhost should resolve");
        assert!(resolved.ip().is_loopback(), "got {}", resolved.ip());
        assert_eq!(resolved.port(), 8081);
    }

    #[test]
    fn unresolvable_host_falls_back_to_the_original_ip() {
        let original = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9));
        let resolved =
            resolve_forward_port_target("this-host-does-not-exist.invalid", 8080, Some(original));
        assert_eq!(resolved, Some(SocketAddr::new(original, 8080)));
    }

    #[test]
    fn nothing_to_resolve_yields_none_instead_of_a_wildcard_address() {
        assert_eq!(
            resolve_forward_port_target("this-host-does-not-exist.invalid", 8080, None),
            None
        );
    }
}
