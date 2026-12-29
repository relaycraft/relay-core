//! Wire-level E2E tests for reverse proxy mode (roadmap §9 M1-4, decision 0015).
//!
//! Every test drives a real TCP client against a reverse proxy listener backed by a real recording
//! upstream and asserts on the exact bytes that cross the sockets.

use relay_core_api::flow::{FlowUpdate, Layer, WebSocketMessage};
use relay_core_api::policy::ProxyPolicy;
use relay_core_api::rule::{Action, Filter, Rule, RuleStage, RuleTermination, StringMatcher};
use relay_core_lib::engine::TcpCaptureSource;
use relay_core_lib::interceptor::{
    BoxError, HttpBody, InterceptionResult, Interceptor, NoOpInterceptor, RequestAction,
    ResponseAction, WebSocketMessageAction,
};
use relay_core_lib::rule::RuleEngine;
use relay_core_lib::tls::CertificateAuthority;
use relay_core_lib::{ProxyMode, REVERSE_TAG, ReverseProxyConfig, start_proxy_with_mode};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

static INIT: Once = Once::new();

fn init_crypto() {
    INIT.call_once(|| {
        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .ok();
    });
}

async fn spawn_recording_upstream(response_body: &'static str) -> (SocketAddr, Arc<Mutex<String>>) {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind upstream");
    let addr = listener.local_addr().expect("upstream addr");
    let recorded = Arc::new(Mutex::new(String::new()));
    let recorded_bg = recorded.clone();

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let recorded = recorded_bg.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                if let Ok(n) = stream.read(&mut buf).await {
                    let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                    *recorded.lock().unwrap() = raw;
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        response_body.len(),
                        response_body
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                }
            });
        }
    });

    (addr, recorded)
}

async fn start_reverse_listener(
    cfg: ReverseProxyConfig,
    interceptor: Arc<dyn Interceptor>,
    policy: ProxyPolicy,
) -> (u16, tokio::sync::mpsc::Receiver<FlowUpdate>) {
    init_crypto();
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind reverse listener");
    let port = listener.local_addr().expect("listener addr").port();
    let (flow_tx, flow_rx) = tokio::sync::mpsc::channel::<FlowUpdate>(128);
    let (_policy_tx, policy_rx) = tokio::sync::watch::channel(policy);
    let ca = Arc::new(CertificateAuthority::new().expect("CA"));

    tokio::spawn(async move {
        let _ = start_proxy_with_mode(
            TcpCaptureSource::new(listener),
            flow_tx,
            interceptor,
            ca,
            policy_rx,
            None,
            None,
            None,
            ProxyMode::Reverse(cfg),
        )
        .await;
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    (port, flow_rx)
}

async fn send_raw(port: u16, raw_request: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .expect("connect reverse listener");
    stream
        .write_all(raw_request.as_bytes())
        .await
        .expect("write request");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut buf))
        .await
        .expect("response timeout")
        .expect("read response");
    String::from_utf8_lossy(&buf).to_string()
}

#[tokio::test]
async fn reverse_proxy_forwards_origin_form_and_rewrites_host_by_default() {
    let (upstream_addr, recorded) = spawn_recording_upstream("from-origin").await;
    let cfg = ReverseProxyConfig::new(Url::parse(&format!("http://{upstream_addr}")).unwrap())
        .expect("valid config");
    let (port, mut flow_rx) =
        start_reverse_listener(cfg, Arc::new(NoOpInterceptor), ProxyPolicy::default()).await;

    let response = send_raw(
        port,
        "GET /orders/42?expand=items HTTP/1.1\r\nHost: public.example.test\r\nConnection: close\r\n\r\n",
    )
    .await;

    assert!(
        response.starts_with("HTTP/1.1 200 OK"),
        "expected 200 OK, got:\n{response}"
    );
    assert!(
        response.ends_with("from-origin"),
        "client must receive upstream body, got:\n{response}"
    );

    let upstream_req = recorded.lock().unwrap().clone();
    assert!(
        upstream_req.starts_with("GET /orders/42?expand=items HTTP/1.1\r\n"),
        "upstream must receive origin-form path and query, got:\n{upstream_req}"
    );
    let expected_host = format!("host: {upstream_addr}");
    assert!(
        upstream_req.to_ascii_lowercase().contains(&expected_host),
        "Host header must be rewritten to upstream authority by default, got:\n{upstream_req}"
    );

    let mut saw_reverse_flow = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(100), flow_rx.recv()).await {
            Ok(Some(FlowUpdate::Full(flow))) => {
                if let Layer::Http(http) = &flow.layer
                    && http.request.url.path() == "/orders/42"
                {
                    assert!(
                        flow.tags.iter().any(|t| t == REVERSE_TAG),
                        "reverse proxy flow must carry '{REVERSE_TAG}' tag, got {:?}",
                        flow.tags
                    );
                    assert_eq!(
                        http.request.url.as_str(),
                        format!("http://{upstream_addr}/orders/42?expand=items")
                    );
                    saw_reverse_flow = true;
                    break;
                }
            }
            Ok(Some(_)) | Err(_) => {}
            Ok(None) => break,
        }
    }
    assert!(saw_reverse_flow, "reverse exchange must be recorded");
}

#[tokio::test]
async fn reverse_proxy_preserve_host_keeps_client_host_verbatim() {
    let (upstream_addr, recorded) = spawn_recording_upstream("preserved").await;
    let cfg = ReverseProxyConfig::new(Url::parse(&format!("http://{upstream_addr}")).unwrap())
        .expect("valid config")
        .with_preserve_host(true);
    let (port, mut flow_rx) =
        start_reverse_listener(cfg, Arc::new(NoOpInterceptor), ProxyPolicy::default()).await;
    tokio::spawn(async move { while flow_rx.recv().await.is_some() {} });

    let response = send_raw(
        port,
        "GET /tenant HTTP/1.1\r\nHost: tenant-a.example.test\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(response.ends_with("preserved"));

    let upstream_req = recorded.lock().unwrap().clone();
    assert!(
        upstream_req
            .to_ascii_lowercase()
            .contains("host: tenant-a.example.test"),
        "preserve_host must keep the client's Host header, got:\n{upstream_req}"
    );
}

#[tokio::test]
async fn reverse_proxy_joins_upstream_base_path_prefix() {
    let (upstream_addr, recorded) = spawn_recording_upstream("prefixed").await;
    let cfg =
        ReverseProxyConfig::new(Url::parse(&format!("http://{upstream_addr}/api/v2")).unwrap())
            .expect("valid config");
    let (port, mut flow_rx) =
        start_reverse_listener(cfg, Arc::new(NoOpInterceptor), ProxyPolicy::default()).await;
    tokio::spawn(async move { while flow_rx.recv().await.is_some() {} });

    let response = send_raw(
        port,
        "GET /widgets?limit=5 HTTP/1.1\r\nHost: edge.local\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(response.ends_with("prefixed"));

    let upstream_req = recorded.lock().unwrap().clone();
    assert!(
        upstream_req.starts_with("GET /api/v2/widgets?limit=5 HTTP/1.1\r\n"),
        "base path prefix must be prepended cleanly, got:\n{upstream_req}"
    );
}

#[tokio::test]
async fn reverse_proxy_rejects_connect_with_405() {
    let (upstream_addr, _recorded) = spawn_recording_upstream("unused").await;
    let cfg = ReverseProxyConfig::new(Url::parse(&format!("http://{upstream_addr}")).unwrap())
        .expect("valid config");
    let (port, mut flow_rx) =
        start_reverse_listener(cfg, Arc::new(NoOpInterceptor), ProxyPolicy::default()).await;
    tokio::spawn(async move { while flow_rx.recv().await.is_some() {} });

    let response = send_raw(
        port,
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(
        response.starts_with("HTTP/1.1 405"),
        "reverse listener must refuse forward CONNECT tunnels with 405, got:\n{response}"
    );
}

/// Minimal rule-driven interceptor verifying that L7 rules run unchanged on reverse traffic.
struct RuleHeaderInterceptor(Arc<RuleEngine>);

#[async_trait::async_trait]
impl Interceptor for RuleHeaderInterceptor {
    async fn on_request_headers(
        &self,
        flow: &mut relay_core_api::flow::Flow,
    ) -> InterceptionResult {
        self.0.execute(RuleStage::RequestHeaders, flow).await;
        InterceptionResult::Continue
    }

    async fn on_request(
        &self,
        _flow: &mut relay_core_api::flow::Flow,
        body: HttpBody,
    ) -> Result<RequestAction, BoxError> {
        Ok(RequestAction::Continue(body))
    }

    async fn on_response_headers(
        &self,
        flow: &mut relay_core_api::flow::Flow,
    ) -> InterceptionResult {
        self.0.execute(RuleStage::ResponseHeaders, flow).await;
        InterceptionResult::Continue
    }

    async fn on_response(
        &self,
        _flow: &mut relay_core_api::flow::Flow,
        body: HttpBody,
    ) -> Result<ResponseAction, BoxError> {
        Ok(ResponseAction::Continue(body))
    }

    async fn on_websocket_message(
        &self,
        _flow: &mut relay_core_api::flow::Flow,
        message: WebSocketMessage,
    ) -> Result<WebSocketMessageAction, BoxError> {
        Ok(WebSocketMessageAction::Continue(message))
    }
}

#[tokio::test]
async fn reverse_proxy_runs_shared_rule_pipeline() {
    let (upstream_addr, recorded) = spawn_recording_upstream("ruled").await;
    let engine = Arc::new(RuleEngine::new(
        vec![
            Rule {
                id: "rev-req".to_string(),
                name: "inject request header".to_string(),
                active: true,
                priority: 10,
                stage: RuleStage::RequestHeaders,
                filter: Filter::Path(StringMatcher::Prefix("/hello".to_string())),
                actions: vec![Action::AddRequestHeader {
                    name: "X-Reverse-Rule".to_string(),
                    value: "applied".to_string(),
                }],
                termination: RuleTermination::Continue,
                constraints: None,
            },
            Rule {
                id: "rev-res".to_string(),
                name: "inject response header".to_string(),
                active: true,
                priority: 10,
                stage: RuleStage::ResponseHeaders,
                filter: Filter::Path(StringMatcher::Prefix("/hello".to_string())),
                actions: vec![Action::AddResponseHeader {
                    name: "X-Reverse-Out".to_string(),
                    value: "yes".to_string(),
                }],
                termination: RuleTermination::Continue,
                constraints: None,
            },
        ],
        vec![],
        None,
        None,
    ));

    let cfg = ReverseProxyConfig::new(Url::parse(&format!("http://{upstream_addr}")).unwrap())
        .expect("valid config");
    let (port, mut flow_rx) = start_reverse_listener(
        cfg,
        Arc::new(RuleHeaderInterceptor(engine)),
        ProxyPolicy::default(),
    )
    .await;
    tokio::spawn(async move { while flow_rx.recv().await.is_some() {} });

    let response = send_raw(
        port,
        "GET /hello HTTP/1.1\r\nHost: edge.test\r\nConnection: close\r\n\r\n",
    )
    .await;

    assert!(
        response.to_ascii_lowercase().contains("x-reverse-out: yes"),
        "response rule must reach the client on reverse traffic, got:\n{response}"
    );
    let upstream_req = recorded.lock().unwrap().clone();
    assert!(
        upstream_req
            .to_ascii_lowercase()
            .contains("x-reverse-rule: applied"),
        "request rule must reach the upstream on reverse traffic, got:\n{upstream_req}"
    );
}

#[tokio::test]
async fn https_reverse_proxy_auto_ca_terminates_tls_and_records_handshake_metadata() {
    init_crypto();
    let (upstream_addr, recorded) = spawn_recording_upstream("tls-reverse-ok").await;

    let ca = Arc::new(CertificateAuthority::new().expect("create CA"));
    let ca_der = ca.get_ca_cert_der();

    let cfg = ReverseProxyConfig::new(Url::parse(&format!("http://{upstream_addr}")).unwrap())
        .expect("valid config")
        .with_inbound_tls(relay_core_lib::InboundTlsConfig::AutoCa {
            domain: "localhost".to_string(),
        });

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind https reverse listener");
    let port = listener.local_addr().unwrap().port();
    let source = TcpCaptureSource::new(listener);
    let (flow_tx, mut flow_rx) = tokio::sync::mpsc::channel(64);
    let (_policy_tx, policy_rx) = tokio::sync::watch::channel(ProxyPolicy::default());

    tokio::spawn(async move {
        let _ = start_proxy_with_mode(
            source,
            flow_tx,
            Arc::new(NoOpInterceptor),
            ca,
            policy_rx,
            None,
            None,
            None,
            ProxyMode::Reverse(cfg),
        )
        .await;
    });

    // Build a real TLS client trusting only this proxy's CA.
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from(ca_der))
        .expect("add proxy CA");
    let mut client_cfg =
        rustls::ClientConfig::builder_with_provider(relay_core_lib::tls::default_crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
    client_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client_cfg));

    let tcp = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .expect("connect https reverse listener");
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let mut tls_stream = connector
        .connect(server_name, tcp)
        .await
        .expect("TLS handshake with HTTPS reverse proxy must succeed");

    tls_stream
        .write_all(b"GET /secure-ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write HTTPS request");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), tls_stream.read_to_end(&mut buf))
        .await
        .expect("HTTPS response timeout")
        .expect("read HTTPS response");
    let response = String::from_utf8_lossy(&buf).to_string();
    assert!(
        response.starts_with("HTTP/1.1 200") && response.ends_with("tls-reverse-ok"),
        "expected 200 tls-reverse-ok over HTTPS reverse proxy, got:\n{response}"
    );

    let upstream_req = recorded.lock().unwrap().clone();
    assert!(
        upstream_req.starts_with("GET /secure-ping HTTP/1.1\r\n"),
        "upstream must receive plaintext HTTP request, got:\n{upstream_req}"
    );

    // Inspect recorded flow metadata: TLS, SNI, ALPN, protocol_stack, and reverse tag.
    let mut matched_flow = None;
    for _ in 0..16 {
        match tokio::time::timeout(Duration::from_millis(200), flow_rx.recv()).await {
            Ok(Some(FlowUpdate::Full(f))) if f.end_time.is_some() => {
                matched_flow = Some(*f);
                break;
            }
            Ok(Some(_)) => continue,
            _ => break,
        }
    }
    let flow = matched_flow.expect("completed flow recorded");
    assert!(flow.network.tls, "HTTPS reverse flow must record tls=true");
    assert_eq!(flow.network.sni.as_deref(), Some("localhost"));
    assert_eq!(flow.network.alpn.as_deref(), Some("http/1.1"));
    assert!(flow.tags.iter().any(|t| t == REVERSE_TAG));
    assert_eq!(flow.protocol_stack, vec!["tcp", "tls", "h1"]);
}

#[tokio::test]
async fn https_reverse_proxy_rejects_unreadable_custom_pem_at_startup() {
    init_crypto();
    let cfg = ReverseProxyConfig::new(Url::parse("http://127.0.0.1:9999").unwrap())
        .expect("valid config")
        .with_inbound_tls(relay_core_lib::InboundTlsConfig::CustomPem {
            cert_path: std::path::PathBuf::from("/nonexistent/cert.pem"),
            key_path: std::path::PathBuf::from("/nonexistent/key.pem"),
        });

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind");
    let source = TcpCaptureSource::new(listener);
    let ca = Arc::new(CertificateAuthority::new().expect("CA"));
    let (flow_tx, _flow_rx) = tokio::sync::mpsc::channel(4);
    let (_policy_tx, policy_rx) = tokio::sync::watch::channel(ProxyPolicy::default());

    let err = start_proxy_with_mode(
        source,
        flow_tx,
        Arc::new(NoOpInterceptor),
        ca,
        policy_rx,
        None,
        None,
        None,
        ProxyMode::Reverse(cfg),
    )
    .await
    .expect_err("unreadable PEM must fail listener startup");
    assert!(
        err.to_string().contains("failed to read reverse TLS cert"),
        "unexpected error: {err}"
    );
}
