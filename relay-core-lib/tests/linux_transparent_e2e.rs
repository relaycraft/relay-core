//! Privileged Linux transparent capture E2E tests (iptables REDIRECT + TPROXY TCP).
//!
//! Gated by `RELAY_PRIVILEGED_E2E=1` rather than `#[ignore]` so `cargo test --workspace` stays
//! clean on unprivileged developer machines while the dedicated `transparent-linux` CI job
//! enforces real kernel-level verification.

#![cfg(all(target_os = "linux", feature = "transparent-linux"))]

use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use relay_core_api::flow::FlowUpdate;
use relay_core_api::policy::ProxyPolicy;
use relay_core_lib::capture::original_dst::{LinuxOriginalDstProvider, OriginalDstProvider};
use relay_core_lib::capture::transparent_tcp::TransparentTcpCaptureSource;
use relay_core_lib::interceptor::NoOpInterceptor;
use relay_core_lib::start_proxy;
use relay_core_lib::tls::CertificateAuthority;
use std::collections::BTreeSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::io::AsRawFd;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn privileged_enabled() -> bool {
    std::env::var("RELAY_PRIVILEGED_E2E")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

async fn spawn_echo_server(addr: SocketAddr, body: &'static str) -> SocketAddr {
    let listener = TcpListener::bind(addr)
        .await
        .expect("bind transparent E2E echo upstream");
    let bound = listener.local_addr().expect("echo local_addr");
    tokio::spawn(async move {
        loop {
            if let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        }
    });
    bound
}

fn bind_tproxy_tcp_listener(addr: SocketAddr) -> io::Result<TcpListener> {
    use std::os::unix::io::FromRawFd;

    let std_listener = unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_NONBLOCK, 0);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let enable: libc::c_int = 1;
        let _ = libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            &enable as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        if libc::setsockopt(
            fd,
            libc::SOL_IP,
            libc::IP_TRANSPARENT,
            &enable as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        ) < 0
        {
            let err = io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        let SocketAddr::V4(v4) = addr else {
            libc::close(fd);
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "IPv4 required"));
        };
        let mut sin: libc::sockaddr_in = std::mem::zeroed();
        sin.sin_family = libc::AF_INET as libc::sa_family_t;
        sin.sin_port = v4.port().to_be();
        sin.sin_addr.s_addr = u32::from(*v4.ip()).to_be();
        if libc::bind(
            fd,
            &sin as *const _ as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        ) < 0
        {
            let err = io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        if libc::listen(fd, 128) < 0 {
            let err = io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        std::net::TcpListener::from_raw_fd(fd)
    };
    TcpListener::from_std(std_listener)
}

async fn send_http_get(target: SocketAddr, host_header: &str) -> Result<(u16, String), String> {
    let stream = TcpStream::connect(target)
        .await
        .map_err(|e| format!("connect {target}: {e}"))?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| format!("handshake: {e}"))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = hyper::Request::builder()
        .uri("/transparent-check")
        .header("Host", host_header)
        .body(http_body_util::Full::new(bytes::Bytes::new()))
        .map_err(|e| e.to_string())?;
    let res = sender
        .send_request(req)
        .await
        .map_err(|e| format!("send_request: {e}"))?;
    let status = res.status().as_u16();
    let body = res.collect().await.map_err(|e| e.to_string())?.to_bytes();
    Ok((status, String::from_utf8_lossy(&body).to_string()))
}

#[tokio::test]
async fn linux_redirect_so_original_dst_e2e() {
    if !privileged_enabled() {
        eprintln!(
            "[SKIP] linux_redirect_so_original_dst_e2e: set RELAY_PRIVILEGED_E2E=1 inside a configured Linux netns"
        );
        return;
    }
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let upstream_addr: SocketAddr = std::env::var("RELAY_REDIRECT_UPSTREAM_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:18080".to_string())
        .parse()
        .expect("valid RELAY_REDIRECT_UPSTREAM_ADDR");
    let proxy_port: u16 = std::env::var("RELAY_REDIRECT_PROXY_PORT")
        .unwrap_or_else(|_| "18443".to_string())
        .parse()
        .expect("valid RELAY_REDIRECT_PROXY_PORT");

    let bound_upstream = spawn_echo_server(upstream_addr, "redirect-ok").await;

    let proxy_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), proxy_port);
    let listener = TcpListener::bind(proxy_bind)
        .await
        .expect("bind redirect proxy listener");
    let listen_addrs = BTreeSet::from([
        listener.local_addr().expect("proxy local_addr"),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), proxy_port),
    ]);
    let provider = Arc::new(LinuxOriginalDstProvider::new(listen_addrs));
    let source = TransparentTcpCaptureSource::new(listener, provider);

    let (tx, mut rx) = tokio::sync::mpsc::channel::<FlowUpdate>(32);
    let captured = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let captured_bg = Arc::clone(&captured);
    tokio::spawn(async move {
        while let Some(update) = rx.recv().await {
            if let FlowUpdate::Full(flow) = update
                && let relay_core_api::flow::Layer::Http(http) = &flow.layer
            {
                captured_bg.lock().await.push(http.request.url.to_string());
            }
        }
    });

    let ca = Arc::new(CertificateAuthority::new().expect("create CA"));
    let policy = ProxyPolicy {
        transparent_enabled: true,
        ..Default::default()
    };
    let (_policy_tx, policy_rx) = tokio::sync::watch::channel(policy);
    tokio::spawn(async move {
        let _ = start_proxy(
            source,
            tx,
            Arc::new(NoOpInterceptor {}),
            ca,
            policy_rx,
            None,
            None,
            None,
        )
        .await;
    });

    tokio::time::sleep(tokio::time::Duration::from_millis(150)).await;

    if let Ok(cmd) = std::env::var("RELAY_REDIRECT_CLIENT_CMD") {
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(&cmd)
            .output()
            .expect("run RELAY_REDIRECT_CLIENT_CMD");
        assert!(
            output.status.success(),
            "REDIRECT client command failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let body = String::from_utf8_lossy(&output.stdout);
        assert!(
            body.contains("redirect-ok"),
            "expected redirect-ok from upstream via REDIRECT, got: {body}"
        );
    } else {
        let (status, body) = send_http_get(bound_upstream, &bound_upstream.to_string())
            .await
            .expect("redirected HTTP request must succeed");
        assert_eq!(status, 200);
        assert_eq!(body, "redirect-ok");
    }

    tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
    let urls = captured.lock().await;
    assert!(
        urls.iter().any(|u| u.contains("/transparent-check")),
        "expected RelayCore to capture the redirected flow via SO_ORIGINAL_DST, captured: {urls:?}"
    );
}

#[tokio::test]
async fn linux_tproxy_tcp_ip_transparent_e2e() {
    if !privileged_enabled() {
        eprintln!(
            "[SKIP] linux_tproxy_tcp_ip_transparent_e2e: set RELAY_PRIVILEGED_E2E=1 inside a configured Linux TPROXY netns"
        );
        return;
    }
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let upstream_addr: SocketAddr = std::env::var("RELAY_TPROXY_UPSTREAM_ADDR")
        .unwrap_or_else(|_| "10.200.2.2:18081".to_string())
        .parse()
        .expect("valid RELAY_TPROXY_UPSTREAM_ADDR");
    let proxy_port: u16 = std::env::var("RELAY_TPROXY_PROXY_PORT")
        .unwrap_or_else(|_| "18444".to_string())
        .parse()
        .expect("valid RELAY_TPROXY_PROXY_PORT");

    // Verify we can bind a real IP_TRANSPARENT TCP listener.
    let proxy_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), proxy_port);
    let listener = bind_tproxy_tcp_listener(proxy_bind)
        .expect("bind IP_TRANSPARENT TPROXY TCP listener (requires CAP_NET_ADMIN)");
    assert!(listener.as_raw_fd() >= 0);

    let listen_addrs = BTreeSet::from([
        listener.local_addr().expect("tproxy local_addr"),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), proxy_port),
    ]);
    let provider = Arc::new(LinuxOriginalDstProvider::new(listen_addrs));
    let source = TransparentTcpCaptureSource::new(listener, provider);

    let (tx, mut rx) = tokio::sync::mpsc::channel::<FlowUpdate>(32);
    let captured = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let captured_bg = Arc::clone(&captured);
    tokio::spawn(async move {
        while let Some(update) = rx.recv().await {
            if let FlowUpdate::Full(flow) = update
                && let relay_core_api::flow::Layer::Http(http) = &flow.layer
            {
                captured_bg.lock().await.push(http.request.url.to_string());
            }
        }
    });

    let ca = Arc::new(CertificateAuthority::new().expect("create CA"));
    let policy = ProxyPolicy {
        transparent_enabled: true,
        ..Default::default()
    };
    let (_policy_tx, policy_rx) = tokio::sync::watch::channel(policy);
    tokio::spawn(async move {
        let _ = start_proxy(
            source,
            tx,
            Arc::new(NoOpInterceptor {}),
            ca,
            policy_rx,
            None,
            None,
            None,
        )
        .await;
    });

    tokio::time::sleep(tokio::time::Duration::from_millis(150)).await;

    // Trigger client request from the peer netns if RELAY_TPROXY_CLIENT_CMD is set,
    // or connect directly when running inside a single-netns loopback TPROXY setup.
    if let Ok(cmd) = std::env::var("RELAY_TPROXY_CLIENT_CMD") {
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(&cmd)
            .output()
            .expect("run RELAY_TPROXY_CLIENT_CMD");
        assert!(
            output.status.success(),
            "TPROXY client command failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let body = String::from_utf8_lossy(&output.stdout);
        assert!(
            body.contains("tproxy-ok"),
            "expected tproxy-ok from upstream via TPROXY, got: {body}"
        );
    } else {
        let (status, body) = send_http_get(upstream_addr, &upstream_addr.to_string())
            .await
            .expect("TPROXY HTTP request must succeed");
        assert_eq!(status, 200);
        assert_eq!(body, "tproxy-ok");
    }

    tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
    let urls = captured.lock().await;
    assert!(
        urls.iter().any(|u| u.contains("/transparent-check")),
        "expected RelayCore to capture the TPROXY flow, captured: {urls:?}"
    );
}

/// Bidirectional verification (Phase 3.1d): if OriginalDstProvider returns an unreachable
/// address instead of the real upstream, the transparent proxy must NOT return 200 OK.
struct WrongOriginalDstProvider {
    wrong_dst: SocketAddr,
    listen_addrs: BTreeSet<SocketAddr>,
}

#[async_trait::async_trait]
impl OriginalDstProvider for WrongOriginalDstProvider {
    fn get_original_dst(&self, _stream: &TcpStream) -> io::Result<Option<SocketAddr>> {
        Ok(Some(self.wrong_dst))
    }

    fn get_listen_addrs(&self) -> BTreeSet<SocketAddr> {
        self.listen_addrs.clone()
    }
}

#[tokio::test]
async fn wrong_original_dst_provider_fails_routing() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    // Reserve a closed port to guarantee connection refused.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed.local_addr().unwrap();
    drop(closed);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = listener.local_addr().unwrap();
    let provider = Arc::new(WrongOriginalDstProvider {
        wrong_dst: closed_addr,
        listen_addrs: BTreeSet::from([proxy_addr]),
    });
    let source = TransparentTcpCaptureSource::new(listener, provider);

    let (tx, mut rx) = tokio::sync::mpsc::channel::<FlowUpdate>(16);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });

    let ca = Arc::new(CertificateAuthority::new().expect("create CA"));
    let policy = ProxyPolicy {
        transparent_enabled: true,
        ..Default::default()
    };
    let (_policy_tx, policy_rx) = tokio::sync::watch::channel(policy);
    tokio::spawn(async move {
        let _ = start_proxy(
            source,
            tx,
            Arc::new(NoOpInterceptor {}),
            ca,
            policy_rx,
            None,
            None,
            None,
        )
        .await;
    });
    tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

    let res = send_http_get(proxy_addr, &closed_addr.to_string()).await;
    match res {
        Ok((status, _)) => assert_ne!(status, 200, "wrong original_dst must not produce 200 OK"),
        Err(_) => {}
    }
}
