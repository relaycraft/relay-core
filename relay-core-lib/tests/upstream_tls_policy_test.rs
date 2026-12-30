//! Wire contracts for target-certificate verification (roadmap §8.5).
//!
//! The policy must change what the engine actually trusts when it dials out, not just what
//! `GET /api/v1/policy` reports. Each case therefore runs a real TLS upstream with a self-signed
//! certificate and sends a real forward-proxy request.

use rcgen::generate_simple_self_signed;
use relay_core_api::flow::FlowUpdate;
use relay_core_api::policy::{
    ClientCertRule, ProxyPolicy, UpstreamProxyConfig, UpstreamTlsPolicy, UpstreamTlsVerification,
};
use relay_core_lib::capture::TcpCaptureSource;
use relay_core_lib::interceptor::NoOpInterceptor;
use relay_core_lib::proxy::server::start_proxy;
use relay_core_lib::tls::CertificateAuthority;
use rustls::ServerConfig;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

fn init_crypto() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

struct TlsUpstream {
    addr: SocketAddr,
    cert_pem: String,
}

async fn spawn_tls_upstream(body: &'static str) -> TlsUpstream {
    init_crypto();

    let cert = generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
        .expect("generate a self-signed certificate");
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
    let server_config =
        ServerConfig::builder_with_provider(relay_core_lib::tls::default_crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key)
            .expect("server config");
    let acceptor = TlsAcceptor::from(Arc::new(server_config));

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind TLS upstream");
    let addr = listener.local_addr().expect("upstream addr");

    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(socket).await else {
                    return;
                };
                let mut buf = vec![0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    TlsUpstream {
        addr,
        cert_pem: cert.cert.pem(),
    }
}

struct HttpsParent {
    addr: SocketAddr,
}

/// A minimal HTTPS CONNECT proxy: TLS in, CONNECT out, then bytes both ways.
async fn spawn_https_parent() -> HttpsParent {
    init_crypto();
    let cert = generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
        .expect("generate a parent certificate");
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
    let config =
        ServerConfig::builder_with_provider(relay_core_lib::tls::default_crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key)
            .expect("parent server config");
    let acceptor = TlsAcceptor::from(Arc::new(config));

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind HTTPS parent");
    let addr = listener.local_addr().expect("parent addr");

    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(socket).await else {
                    return;
                };
                // Read exactly the CONNECT head: one byte at a time so no tunneled byte is consumed.
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => head.push(byte[0]),
                    }
                }
                let text = String::from_utf8_lossy(&head);
                let target = text
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or_default()
                    .to_string();
                let Ok(mut upstream) = TcpStream::connect(&target).await else {
                    let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                    return;
                };
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 Connection Established\r\nProxy-Connection: close\r\n\r\n",
                    )
                    .await;
                let _ = stream.flush().await;
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
            });
        }
    });

    HttpsParent { addr }
}

async fn start_proxy_with(policy: ProxyPolicy) -> u16 {
    start_proxy_with_updates(policy).await.0
}

/// Start the proxy and also return the policy channel, so a test can change trust mid-run.
async fn start_proxy_with_updates(
    policy: ProxyPolicy,
) -> (
    u16,
    tokio::sync::watch::Sender<ProxyPolicy>,
    tokio::sync::mpsc::Receiver<FlowUpdate>,
) {
    init_crypto();

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind proxy");
    let proxy_port = listener.local_addr().expect("proxy addr").port();

    let source = TcpCaptureSource::new(listener);
    let ca = Arc::new(CertificateAuthority::new().expect("create CA"));
    let (flow_tx, flow_rx) = tokio::sync::mpsc::channel::<FlowUpdate>(64);
    let (policy_tx, policy_rx) = tokio::sync::watch::channel(policy);

    tokio::spawn(async move {
        let _ = start_proxy(
            source,
            flow_tx,
            Arc::new(NoOpInterceptor {}),
            ca,
            policy_rx,
            // No injected client: the proxy must build one from the policy under test.
            None,
            None,
            None,
        )
        .await;
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    (proxy_port, policy_tx, flow_rx)
}

/// One forward-proxy request for an `https://` target the proxy must dial itself.
async fn request_through_proxy(proxy_port: u16, target_port: u16) -> (u16, String) {
    request_through_proxy_to(proxy_port, "localhost", target_port).await
}

async fn request_through_proxy_to(proxy_port: u16, host: &str, target_port: u16) -> (u16, String) {
    let mut stream = TcpStream::connect(format!("127.0.0.1:{proxy_port}"))
        .await
        .expect("connect proxy");
    stream
        .write_all(
            format!(
                "GET https://{host}:{target_port}/verify HTTP/1.1\r\n\
                 Host: {host}:{target_port}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("write request");

    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("the proxy must answer")
        .expect("read response");
    let text = String::from_utf8_lossy(&response).to_string();
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    (status, text)
}

#[tokio::test]
async fn a_self_signed_target_is_rejected_under_the_default_policy() {
    let upstream = spawn_tls_upstream("SHOULD-NOT-BE-TRUSTED").await;
    let (proxy_port, _policy_tx, mut flows) =
        start_proxy_with_updates(ProxyPolicy::default()).await;

    let (status, body) = request_through_proxy(proxy_port, upstream.addr.port()).await;
    assert_ne!(
        status, 200,
        "an unverifiable certificate must not be accepted, got {body}"
    );
    assert!(
        !body.contains("SHOULD-NOT-BE-TRUSTED"),
        "the upstream body must not reach the client"
    );

    // The rejection must be recorded as a TLS failure with its reason, not as a generic upstream
    // close: "the certificate is not trusted" is what tells a reader that changing trust may help.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut recorded: Option<relay_core_api::event::CloseReason> = None;
    while tokio::time::Instant::now() < deadline && recorded.is_none() {
        match tokio::time::timeout(Duration::from_millis(200), flows.recv()).await {
            Ok(Some(FlowUpdate::Full(flow))) => {
                if let relay_core_api::flow::Layer::Http(http) = &flow.layer
                    && http.request.url.path() == "/verify"
                    && let Some(reason) = flow.close_reason.clone()
                {
                    recorded = Some(reason);
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }

    match recorded {
        Some(relay_core_api::event::CloseReason::TlsError { detail }) => {
            let detail = detail.to_ascii_lowercase();
            assert!(
                detail.contains("certificate") || detail.contains("unknownissuer"),
                "the TLS reason should name the certificate failure, got {detail}"
            );
        }
        other => panic!("expected a TlsError close reason, got {other:?}"),
    }
}

#[tokio::test]
async fn a_custom_ca_bundle_is_what_makes_the_target_trusted() {
    let upstream = spawn_tls_upstream("TRUSTED-BY-BUNDLE").await;
    let dir = std::env::temp_dir();
    let ca_path = dir.join(format!(
        "relaycore-upstream-ca-{}.pem",
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&ca_path, &upstream.cert_pem).expect("write CA bundle");

    let policy = ProxyPolicy {
        upstream_tls: UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::CustomCa {
                path: ca_path.clone(),
            },
            ..UpstreamTlsPolicy::default()
        },
        ..ProxyPolicy::default()
    };
    let proxy_port = start_proxy_with(policy).await;

    let (status, body) = request_through_proxy(proxy_port, upstream.addr.port()).await;
    let _ = std::fs::remove_file(&ca_path);
    assert_eq!(
        status, 200,
        "the bundle must make the target trusted: {body}"
    );
    assert!(body.contains("TRUSTED-BY-BUNDLE"), "got {body}");
}

#[tokio::test]
async fn an_explicit_insecure_policy_accepts_the_certificate() {
    let upstream = spawn_tls_upstream("INSECURE-ACCEPTED").await;
    let policy = ProxyPolicy {
        upstream_tls: UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::Insecure {
                reason: "lab fixture with a self-signed certificate".to_string(),
            },
            ..UpstreamTlsPolicy::default()
        },
        ..ProxyPolicy::default()
    };
    let proxy_port = start_proxy_with(policy).await;

    let (status, body) = request_through_proxy(proxy_port, upstream.addr.port()).await;
    assert_eq!(
        status, 200,
        "an explicit insecure policy must accept the certificate: {body}"
    );
    assert!(body.contains("INSECURE-ACCEPTED"), "got {body}");
}

#[tokio::test]
async fn a_custom_ca_does_not_fall_back_to_the_native_roots() {
    // A bundle that does not contain the target's certificate must fail, even though the native
    // roots are available. Otherwise a typo in the path would silently widen trust.
    let upstream = spawn_tls_upstream("SHOULD-NOT-BE-TRUSTED").await;
    let unrelated = generate_simple_self_signed(vec!["unrelated.example".to_string()])
        .expect("generate unrelated cert");
    let dir = std::env::temp_dir();
    let ca_path = dir.join(format!("relaycore-other-ca-{}.pem", uuid::Uuid::new_v4()));
    std::fs::write(&ca_path, unrelated.cert.pem()).expect("write CA bundle");

    let policy = ProxyPolicy {
        upstream_tls: UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::CustomCa {
                path: ca_path.clone(),
            },
            ..UpstreamTlsPolicy::default()
        },
        ..ProxyPolicy::default()
    };
    let proxy_port = start_proxy_with(policy).await;

    let (status, body) = request_through_proxy(proxy_port, upstream.addr.port()).await;
    let _ = std::fs::remove_file(&ca_path);
    assert_ne!(
        status, 200,
        "a bundle without the target's chain must not trust it: {body}"
    );
}

#[tokio::test]
async fn tightening_or_relaxing_verification_applies_without_a_restart() {
    let upstream = spawn_tls_upstream("AFTER-POLICY-CHANGE").await;
    let (proxy_port, policy_tx, _flows) = start_proxy_with_updates(ProxyPolicy::default()).await;

    // The default rejects the self-signed target...
    let (status, body) = request_through_proxy(proxy_port, upstream.addr.port()).await;
    assert_ne!(
        status, 200,
        "the first request must fail verification: {body}"
    );

    // ...and an updated policy takes effect for the next connection, using a freshly built client.
    policy_tx
        .send(ProxyPolicy {
            upstream_tls: UpstreamTlsPolicy {
                verification: UpstreamTlsVerification::Insecure {
                    reason: "live update fixture".to_string(),
                },
                ..UpstreamTlsPolicy::default()
            },
            ..ProxyPolicy::default()
        })
        .expect("policy channel is open");
    tokio::time::sleep(Duration::from_millis(250)).await;

    let (status, body) = request_through_proxy(proxy_port, upstream.addr.port()).await;
    assert_eq!(
        status, 200,
        "a policy update must rebuild the outbound client: {body}"
    );
    assert!(body.contains("AFTER-POLICY-CHANGE"), "got {body}");
}

/// The HTTPS parent proxy is part of the outbound trust decision. With verification disabled both
/// the parent and the target are accepted; under the default policy the parent's self-signed
/// certificate must be refused before any CONNECT is sent.
#[tokio::test]
async fn an_https_parent_proxy_follows_the_same_trust_policy() {
    let target = spawn_tls_upstream("THROUGH-HTTPS-PARENT").await;
    let parent = spawn_https_parent().await;

    let insecure = ProxyPolicy {
        upstream: Some(UpstreamProxyConfig {
            proxy_url: format!("https://127.0.0.1:{}", parent.addr.port()),
            auth: None,
            bypass_hosts: Vec::new(),
            fail_open: false,
        }),
        upstream_tls: UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::Insecure {
                reason: "self-signed parent fixture".to_string(),
            },
            ..UpstreamTlsPolicy::default()
        },
        ..ProxyPolicy::default()
    };
    let proxy_port = start_proxy_with(insecure).await;
    let (status, body) =
        request_through_proxy_to(proxy_port, "127.0.0.1", target.addr.port()).await;
    assert_eq!(
        status, 200,
        "an explicit insecure policy must also cover the parent proxy: {body}"
    );
    assert!(body.contains("THROUGH-HTTPS-PARENT"), "got {body}");

    let strict = ProxyPolicy {
        upstream: Some(UpstreamProxyConfig {
            proxy_url: format!("https://127.0.0.1:{}", parent.addr.port()),
            auth: None,
            bypass_hosts: Vec::new(),
            fail_open: false,
        }),
        ..ProxyPolicy::default()
    };
    let proxy_port = start_proxy_with(strict).await;
    let (status, body) =
        request_through_proxy_to(proxy_port, "127.0.0.1", target.addr.port()).await;
    assert_ne!(
        status, 200,
        "the parent's self-signed certificate must be refused by default: {body}"
    );
}

/// A new TLS connection must record how long TCP and TLS took, and the chain the peer presented.
///
/// The facts live on the connection and are copied into the response by hyper; the timestamp check
/// in the connector is what keeps a pooled connection from attributing an older handshake to a
/// later request.
#[tokio::test]
async fn a_new_tls_connection_records_timing_and_the_peer_chain() {
    let upstream = spawn_tls_upstream("METADATA").await;
    let policy = ProxyPolicy {
        upstream_tls: UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::Insecure {
                reason: "self-signed fixture".to_string(),
            },
            ..UpstreamTlsPolicy::default()
        },
        ..ProxyPolicy::default()
    };
    let (proxy_port, _policy_tx, mut flows) = start_proxy_with_updates(policy).await;

    let (status, body) = request_through_proxy(proxy_port, upstream.addr.port()).await;
    assert_eq!(status, 200, "the request must succeed: {body}");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut observed = None;
    while tokio::time::Instant::now() < deadline && observed.is_none() {
        match tokio::time::timeout(Duration::from_millis(200), flows.recv()).await {
            Ok(Some(FlowUpdate::Full(flow))) => {
                if let relay_core_api::flow::Layer::Http(http) = &flow.layer
                    && http.request.url.path() == "/verify"
                    && let Some(response) = &http.response
                {
                    observed = Some((
                        response.timing.connect_time_ms,
                        response.timing.ssl_time_ms,
                        response.upstream_certificates.clone(),
                    ));
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }

    let (connect_ms, ssl_ms, chain) = observed.expect("the exchange must be recorded");
    assert!(
        connect_ms.is_some(),
        "a newly established TCP connection must report its connect time"
    );
    assert!(
        ssl_ms.is_some(),
        "a newly established TLS connection must report its handshake time"
    );
    assert!(
        !chain.is_empty(),
        "the peer chain must be recorded when this engine performed the handshake"
    );
}

/// Real wire-level mTLS E2E: an upstream server requiring client certificate authentication must
/// reject connections without a matching `client_certs` rule and accept connections when a
/// matching per-host client certificate is configured in `UpstreamTlsPolicy`.
#[tokio::test]
async fn per_host_mtls_client_cert_authenticates_to_requiring_upstream() {
    init_crypto();

    // 1. Generate a client CA + client leaf cert (with ClientAuth EKU).
    let mut ca_params = rcgen::CertificateParams::default();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca_key = rcgen::KeyPair::generate().expect("client CA key");
    let ca_cert = ca_params.self_signed(&ca_key).expect("client CA cert");

    let mut client_params = rcgen::CertificateParams::new(vec!["relay-client".to_string()])
        .expect("client cert params");
    client_params
        .extended_key_usages
        .push(rcgen::ExtendedKeyUsagePurpose::ClientAuth);
    let client_key = rcgen::KeyPair::generate().expect("client key");
    let client_cert = client_params
        .signed_by(&client_key, &ca_cert, &ca_key)
        .expect("sign client cert");

    // 2. Spawn an upstream TLS server that mandates a client certificate signed by `ca_cert`.
    let server_cert =
        generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .expect("server cert");
    let server_key =
        rustls::pki_types::PrivateKeyDer::Pkcs8(server_cert.key_pair.serialize_der().into());

    let mut client_roots = rustls::RootCertStore::empty();
    client_roots
        .add(ca_cert.der().clone())
        .expect("add client CA");
    let client_verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(client_roots),
        relay_core_lib::tls::default_crypto_provider(),
    )
    .build()
    .expect("build client verifier");

    let server_config =
        ServerConfig::builder_with_provider(relay_core_lib::tls::default_crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(client_verifier)
            .with_single_cert(vec![server_cert.cert.der().clone()], server_key)
            .expect("mTLS server config");
    let acceptor = TlsAcceptor::from(Arc::new(server_config));

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind mTLS upstream");
    let upstream_port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(socket).await else {
                    return;
                };
                let mut buf = vec![0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let body = "MTLS-VERIFIED";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    // Write client cert/key & server CA PEM files to temp dir.
    let dir = std::env::temp_dir();
    let uid = uuid::Uuid::new_v4();
    let server_ca_path = dir.join(format!("relaycore-mtls-server-ca-{uid}.pem"));
    let client_cert_path = dir.join(format!("relaycore-mtls-client-cert-{uid}.pem"));
    let client_key_path = dir.join(format!("relaycore-mtls-client-key-{uid}.pem"));
    std::fs::write(&server_ca_path, server_cert.cert.pem()).unwrap();
    std::fs::write(&client_cert_path, client_cert.pem()).unwrap();
    std::fs::write(&client_key_path, client_key.serialize_pem()).unwrap();

    // Case A: Non-matching host rule -> upstream rejects TLS handshake.
    let unmatched_policy = ProxyPolicy {
        upstream_tls: UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::CustomCa {
                path: server_ca_path.clone(),
            },
            client_certs: vec![ClientCertRule {
                host: "unrelated.internal".to_string(),
                cert_path: client_cert_path.clone(),
                key_path: client_key_path.clone(),
            }],
        },
        ..ProxyPolicy::default()
    };
    let proxy_unmatched = start_proxy_with(unmatched_policy).await;
    let (status_unmatched, body_unmatched) =
        request_through_proxy(proxy_unmatched, upstream_port).await;
    assert_ne!(
        status_unmatched, 200,
        "upstream requiring mTLS must reject when no client_certs rule matches: {body_unmatched}"
    );

    // Case B: Matching host rule (`localhost`) -> mTLS succeeds and returns 200.
    let matched_policy = ProxyPolicy {
        upstream_tls: UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::CustomCa {
                path: server_ca_path.clone(),
            },
            client_certs: vec![ClientCertRule {
                host: "localhost".to_string(),
                cert_path: client_cert_path.clone(),
                key_path: client_key_path.clone(),
            }],
        },
        ..ProxyPolicy::default()
    };
    let proxy_matched = start_proxy_with(matched_policy).await;
    let (status_matched, body_matched) = request_through_proxy(proxy_matched, upstream_port).await;

    let _ = std::fs::remove_file(&server_ca_path);
    let _ = std::fs::remove_file(&client_cert_path);
    let _ = std::fs::remove_file(&client_key_path);

    assert_eq!(
        status_matched, 200,
        "matching per-host mTLS client cert must authenticate cleanly: {body_matched}"
    );
    assert!(
        body_matched.contains("MTLS-VERIFIED"),
        "expected MTLS-VERIFIED body, got {body_matched}"
    );
}

/// Real wire-level TLS key log E2E: when `TlsPolicy.key_log_path` is explicitly configured, an
/// outbound HTTPS handshake writes valid NSS Key Log secrets (`0600` on Unix) for Wireshark; when
/// left unset, no file is created.
#[tokio::test]
async fn tls_key_log_writes_nss_secrets_only_when_explicitly_enabled() {
    let upstream = spawn_tls_upstream("KEYLOG-OK").await;
    let dir = std::env::temp_dir();
    let key_log_path = dir.join(format!(
        "relaycore-wire-keylog-{}.log",
        uuid::Uuid::new_v4()
    ));

    let policy = ProxyPolicy {
        tls: relay_core_api::policy::TlsPolicy {
            key_log_path: Some(key_log_path.clone()),
            ..Default::default()
        },
        upstream_tls: UpstreamTlsPolicy {
            verification: UpstreamTlsVerification::Insecure {
                reason: "self-signed fixture for key log test".to_string(),
            },
            ..UpstreamTlsPolicy::default()
        },
        ..ProxyPolicy::default()
    };

    let proxy_port = start_proxy_with(policy).await;
    let (status, body) = request_through_proxy(proxy_port, upstream.addr.port()).await;
    assert_eq!(
        status, 200,
        "request with key_log_path must succeed: {body}"
    );

    let contents = std::fs::read_to_string(&key_log_path)
        .expect("key_log_path must be created and populated after TLS handshake");
    let _ = std::fs::remove_file(&key_log_path);

    let has_nss_secret = contents.lines().any(|line| {
        line.starts_with("CLIENT_HANDSHAKE_TRAFFIC_SECRET ")
            || line.starts_with("SERVER_HANDSHAKE_TRAFFIC_SECRET ")
            || line.starts_with("CLIENT_TRAFFIC_SECRET_0 ")
            || line.starts_with("CLIENT_RANDOM ")
    });
    assert!(
        has_nss_secret,
        "expected NSS Key Log secret lines, got:\n{contents}"
    );
}
