//! Connect-stage overrides on a real socket.
//!
//! `ForwardPort` and `RedirectIp` only change where the proxy dials when the
//! connection carries a target and the policy treats that target as authoritative
//! (`transparent_enabled`). `SetTtl` is still a warning: the dial target must stay
//! put.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

use relay_core_api::policy::ProxyPolicy;
use relay_core_lib::engine::{CaptureSource, IncomingConnection, TcpCaptureSource};
use relay_core_lib::interceptor::NoOpInterceptor;
use relay_core_lib::rule::engine::RuleEngine;
use relay_core_lib::rule::{Action, Filter, Rule, RuleStage, RuleTermination};
use relay_core_lib::start_proxy;
use relay_core_lib::tls::CertificateAuthority;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

static INIT_CRYPTO: Once = Once::new();

fn init_crypto() {
    INIT_CRYPTO.call_once(|| {
        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .ok();
    });
}

fn connect_rule(id: &str, action: Action) -> Rule {
    Rule {
        id: id.to_string(),
        name: id.to_string(),
        active: true,
        stage: RuleStage::Connect,
        priority: 0,
        termination: RuleTermination::Stop,
        filter: Filter::All,
        actions: vec![action],
        constraints: None,
    }
}

struct Probe {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
}

async fn spawn_probe_at(addr: SocketAddr) -> Probe {
    let listener = TcpListener::bind(addr).await.expect("bind probe");
    let bound = listener.local_addr().expect("probe addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_task = hits.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            hits_task.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = b"reached";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.write_all(body).await;
        }
    });
    Probe { addr: bound, hits }
}

async fn spawn_probe() -> Probe {
    spawn_probe_at(SocketAddr::from(([127, 0, 0, 1], 0))).await
}

/// A normal TCP accept that reports a fixed original destination, the way a
/// transparent capture would. The kernel path is not involved.
struct DestinedListener {
    listener: TcpListener,
    dest: SocketAddr,
}

impl CaptureSource for DestinedListener {
    type IO = TcpStream;

    fn accept(
        &mut self,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        IncomingConnection<TcpStream>,
                        relay_core_lib::error::RelayError,
                    >,
                > + Send
                + '_,
        >,
    > {
        let dest = self.dest;
        Box::pin(async move {
            let (stream, client_addr) = self.listener.accept().await?;
            Ok(IncomingConnection {
                stream,
                client_addr,
                target_addr: Some(dest),
            })
        })
    }

    fn listen_addrs(&self) -> Vec<SocketAddr> {
        self.listener.local_addr().ok().into_iter().collect()
    }
}

async fn start<S>(source: S, rules: Vec<Rule>, transparent: bool) -> u16
where
    S: CaptureSource + Send + 'static,
    S::IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    init_crypto();
    let proxy_port = source
        .listen_addrs()
        .first()
        .copied()
        .expect("source has a listen address")
        .port();
    let engine = Arc::new(RuleEngine::new(rules, Vec::new(), None, None));
    let policy = ProxyPolicy {
        transparent_enabled: transparent,
        ..ProxyPolicy::default()
    };
    let (_policy_tx, policy_rx) = tokio::sync::watch::channel(policy);
    let ca = Arc::new(CertificateAuthority::new().expect("create CA"));
    let (flow_tx, mut flow_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move { while flow_rx.recv().await.is_some() {} });
    let interceptor = Arc::new(NoOpInterceptor);

    tokio::spawn(async move {
        if let Err(error) = start_proxy(
            source,
            flow_tx,
            interceptor,
            ca,
            policy_rx,
            None,
            None,
            Some(engine),
        )
        .await
        {
            eprintln!("connect-override proxy on {proxy_port} exited: {error}");
        }
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if TcpStream::connect(format!("127.0.0.1:{proxy_port}"))
            .await
            .is_ok()
        {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("proxy on {proxy_port} never accepted a connection");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    proxy_port
}

async fn send(proxy_port: u16, target: SocketAddr) -> String {
    let mut stream = TcpStream::connect(format!("127.0.0.1:{proxy_port}"))
        .await
        .expect("connect proxy");
    let request = format!(
        "POST http://{target}/probe HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\nContent-Length: 4\r\n\r\nping"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut buf))
        .await
        .expect("response timed out")
        .expect("read response");
    String::from_utf8_lossy(&buf).to_string()
}

#[tokio::test]
async fn forward_port_dials_the_named_endpoint() {
    let original = spawn_probe().await;
    let mapped = spawn_probe().await;
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind proxy");
    let proxy_port = start(
        TcpCaptureSource::new(listener),
        vec![connect_rule(
            "forward-port",
            Action::ForwardPort {
                target_host: mapped.addr.ip().to_string(),
                target_port: mapped.addr.port(),
            },
        )],
        true,
    )
    .await;

    let response = send(proxy_port, original.addr).await;

    assert!(
        response.contains("reached"),
        "forward port must complete against the named endpoint, got:\n{response}"
    );
    assert_eq!(
        mapped.hits.load(Ordering::SeqCst),
        1,
        "forward port must dial the named host and port"
    );
    assert_eq!(
        original.hits.load(Ordering::SeqCst),
        0,
        "forward port must not dial the request URL"
    );
}

#[tokio::test]
async fn redirect_ip_keeps_the_port_and_changes_the_address() {
    let original = spawn_probe().await;
    // 127.0.0.2 is not assigned on this host. ::1 is a different address with the
    // same port, which is the only thing RedirectIp is allowed to keep.
    let mapped = spawn_probe_at(SocketAddr::new(
        std::net::Ipv6Addr::LOCALHOST.into(),
        original.addr.port(),
    ))
    .await;
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind proxy");
    let proxy_port = start(
        DestinedListener {
            listener,
            dest: original.addr,
        },
        vec![connect_rule(
            "redirect-ip",
            Action::RedirectIp {
                target: mapped.addr.ip().to_string(),
            },
        )],
        true,
    )
    .await;

    let response = send(proxy_port, original.addr).await;

    assert!(
        response.contains("reached"),
        "redirect ip must complete against the new address, got:\n{response}"
    );
    assert_eq!(mapped.hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        original.hits.load(Ordering::SeqCst),
        0,
        "redirect ip must leave the original address"
    );
}

#[tokio::test]
async fn set_ttl_does_not_change_where_the_proxy_dials() {
    let upstream = spawn_probe().await;
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind proxy");
    let proxy_port = start(
        TcpCaptureSource::new(listener),
        vec![connect_rule("set-ttl", Action::SetTtl { ttl: 1 })],
        false,
    )
    .await;

    let response = send(proxy_port, upstream.addr).await;

    assert!(
        response.contains("reached"),
        "set ttl must still deliver the request, got:\n{response}"
    );
    assert_eq!(
        upstream.hits.load(Ordering::SeqCst),
        1,
        "set ttl must not retarget the dial"
    );
}
