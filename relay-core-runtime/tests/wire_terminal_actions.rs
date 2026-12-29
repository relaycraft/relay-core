//! Wire contracts for the request-header actions the matrix still listed as untested:
//! `MockResponse`, `Redirect`, `MapLocal`, HTTP `MapRemote`, `Delay`, `Throttle`,
//! `RateLimit`, `SetRequestMethod`, `SetRequestUrl`, `Inspect`, and `MockWebSocketMessage`.
//!
//! Each case is a real client socket, the real `RuleInterceptor`, and the engine
//! `CoreState` actually builds. A Flow field that changes without showing up on one of
//! those sockets does not count (roadmap §22).

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use relay_core_api::policy::ProxyPolicy;
use relay_core_api::rule::{
    Action, BodySource, Filter, Rule, RuleStage, RuleTermination, WebSocketDirection,
};
use relay_core_lib::engine::TcpCaptureSource;
use relay_core_lib::start_proxy;
use relay_core_lib::tls::CertificateAuthority;
use relay_core_runtime::CoreState;
use relay_core_runtime::interceptors::rule::RuleInterceptor;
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

fn http_rule(id: &str, action: Action) -> Rule {
    Rule {
        id: id.to_string(),
        name: id.to_string(),
        active: true,
        stage: RuleStage::RequestHeaders,
        priority: 0,
        termination: RuleTermination::Stop,
        filter: Filter::All,
        actions: vec![action],
        constraints: None,
    }
}

/// An upstream that records whether anyone connected and what request head it saw,
/// then answers so a rule that fails to short-circuit still produces a response.
struct Probe {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    head: Arc<Mutex<String>>,
}

async fn spawn_probe(body: &'static str) -> Probe {
    spawn_probe_bytes(body.as_bytes().to_vec()).await
}

async fn spawn_probe_bytes(body: Vec<u8>) -> Probe {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind probe");
    let addr = listener.local_addr().expect("probe addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let head = Arc::new(Mutex::new(String::new()));
    let hits_task = hits.clone();
    let head_task = head.clone();

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            hits_task.fetch_add(1, Ordering::SeqCst);
            let received = read_http_message(&mut socket).await;
            let head_end = find_subslice(&received, b"\r\n\r\n")
                .map(|pos| pos + 4)
                .unwrap_or(received.len());
            *head_task.lock().expect("probe head lock") =
                String::from_utf8_lossy(&received[..head_end]).to_string();

            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.write_all(&body).await;
        }
    });

    Probe { addr, hits, head }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Read one HTTP message: the head, then exactly `Content-Length` body bytes.
/// A keep-alive peer must not make this wait for EOF.
async fn read_http_message(socket: &mut TcpStream) -> Vec<u8> {
    let mut buf = vec![0u8; 8 * 1024];
    let mut received = Vec::new();
    let (head_end, content_length) = loop {
        let n = socket.read(&mut buf).await.expect("read http message");
        if n == 0 {
            break (received.len(), 0usize);
        }
        received.extend_from_slice(&buf[..n]);
        if let Some(pos) = find_subslice(&received, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&received[..pos]);
            let len = content_length_of(&head);
            break (pos + 4, len);
        }
    };
    while received.len() < head_end + content_length {
        let n = socket.read(&mut buf).await.expect("read http body");
        if n == 0 {
            break;
        }
        received.extend_from_slice(&buf[..n]);
    }
    let end = (head_end + content_length).min(received.len());
    received.truncate(end);
    received
}

fn content_length_of(head: &str) -> usize {
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0)
}

async fn send_through_proxy(proxy_port: u16, target: SocketAddr) -> String {
    exchange(proxy_port, target, Duration::from_secs(5)).await
}

async fn exchange(proxy_port: u16, target: SocketAddr, timeout: Duration) -> String {
    let mut stream = TcpStream::connect(format!("127.0.0.1:{proxy_port}"))
        .await
        .expect("connect proxy");
    let request = format!(
        "POST http://{target}/probe HTTP/1.1\r\n\
         Host: {target}\r\n\
         Content-Type: text/plain\r\n\
         Content-Length: 7\r\n\
         \r\n\
         payload"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let bytes = tokio::time::timeout(timeout, read_http_message(&mut stream))
        .await
        .expect("proxy response timed out");
    String::from_utf8_lossy(&bytes).to_string()
}

/// Start a proxy whose rules are the ones `CoreState` will actually execute.
async fn start_proxy_with(rules: Vec<Rule>, policy: Option<ProxyPolicy>) -> (u16, Arc<CoreState>) {
    init_crypto();
    let state = Arc::new(CoreState::new(None).await);
    // Rules first, policy second: a daemon usually already has rules when the operator sets
    // `sandbox_root`. `get_rule_engine` waits until the queued update has been applied.
    state.set_rules(rules).await;
    let _ = state.get_rule_engine().await;
    if let Some(policy) = policy {
        state.update_policy(policy);
        let _ = state.get_rule_engine().await;
    }

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind proxy");
    let proxy_port = listener.local_addr().expect("proxy addr").port();
    let source = TcpCaptureSource::new(listener);
    let ca = Arc::new(CertificateAuthority::new().expect("create CA"));
    let (flow_tx, mut flow_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move { while flow_rx.recv().await.is_some() {} });
    let policy_rx = state.policy_tx.subscribe();
    let interceptor = Arc::new(RuleInterceptor::new(
        state.clone(),
        state.clone(),
        state.clone(),
    ));

    tokio::spawn(async move {
        if let Err(error) = start_proxy(
            source,
            flow_tx,
            interceptor,
            ca,
            policy_rx,
            None,
            None,
            None,
        )
        .await
        {
            eprintln!("proxy on {proxy_port} exited: {error}");
        }
    });
    // The accept loop is on another task. A connect that lands before it is scheduled
    // is a refused connection, not a slow handshake.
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
    (proxy_port, state)
}

#[tokio::test]
async fn mock_response_reaches_the_client_and_skips_upstream() {
    let upstream = spawn_probe("upstream-saw-it").await;
    let mut headers = std::collections::HashMap::new();
    headers.insert("X-Mock".to_string(), "wired".to_string());
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "mock",
            Action::MockResponse {
                status: 201,
                headers,
                body: Some(BodySource::Text("mocked-body".to_string())),
            },
        )],
        None,
    )
    .await;

    let response = send_through_proxy(proxy_port, upstream.addr).await;

    assert!(
        response.starts_with("HTTP/1.1 201"),
        "mock status must be the status line, got:\n{response}"
    );
    assert!(
        response.to_lowercase().contains("x-mock: wired"),
        "mock header must reach the client, got:\n{response}"
    );
    assert!(
        response.contains("mocked-body"),
        "mock body must reach the client, got:\n{response}"
    );
    assert_eq!(
        upstream.hits.load(Ordering::SeqCst),
        0,
        "a mock must not open an upstream connection"
    );
}

#[tokio::test]
async fn redirect_reaches_the_client_and_skips_upstream() {
    let upstream = spawn_probe("upstream-saw-it").await;
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "redirect",
            Action::Redirect {
                location: "https://example.test/next".to_string(),
                status: 302,
            },
        )],
        None,
    )
    .await;

    let response = send_through_proxy(proxy_port, upstream.addr).await;

    assert!(
        response.starts_with("HTTP/1.1 302"),
        "redirect status must be the status line, got:\n{response}"
    );
    assert!(
        response
            .to_lowercase()
            .contains("location: https://example.test/next"),
        "redirect location must reach the client, got:\n{response}"
    );
    assert_eq!(
        upstream.hits.load(Ordering::SeqCst),
        0,
        "a redirect must not open an upstream connection"
    );
}

#[tokio::test]
async fn map_local_serves_the_sandboxed_file_and_skips_upstream() {
    let upstream = spawn_probe("upstream-saw-it").await;
    let sandbox = tempfile::tempdir().expect("sandbox");
    std::fs::write(sandbox.path().join("hello.txt"), "from-disk").expect("write fixture");
    let policy = ProxyPolicy {
        sandbox_root: Some(sandbox.path().to_path_buf()),
        ..ProxyPolicy::default()
    };

    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "map-local",
            Action::MapLocal {
                path: "hello.txt".to_string(),
                content_type: Some("text/plain".to_string()),
            },
        )],
        Some(policy),
    )
    .await;

    let response = send_through_proxy(proxy_port, upstream.addr).await;

    assert!(
        response.starts_with("HTTP/1.1 200"),
        "map local must answer 200, got:\n{response}"
    );
    assert!(
        response.to_lowercase().contains("content-type: text/plain"),
        "map local must send the declared content type, got:\n{response}"
    );
    assert!(
        response.contains("from-disk"),
        "map local must send the sandboxed file, got:\n{response}"
    );
    assert!(
        !response.contains("upstream-saw-it"),
        "map local must not forward the upstream body, got:\n{response}"
    );
    assert_eq!(
        upstream.hits.load(Ordering::SeqCst),
        0,
        "map local must not open an upstream connection"
    );
}

#[tokio::test]
async fn map_remote_dials_the_rewritten_origin() {
    let original = spawn_probe("from-original").await;
    let mapped = spawn_probe("from-mapped").await;
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "map-remote",
            Action::MapRemote {
                url: format!("http://{}", mapped.addr),
                preserve_host: false,
            },
        )],
        None,
    )
    .await;

    let response = send_through_proxy(proxy_port, original.addr).await;

    assert!(
        response.contains("from-mapped"),
        "map remote must return the rewritten origin's body, got:\n{response}"
    );
    assert!(
        !response.contains("from-original"),
        "map remote must not return the original origin, got:\n{response}"
    );
    assert_eq!(
        original.hits.load(Ordering::SeqCst),
        0,
        "map remote must not dial the original origin"
    );
    assert_eq!(
        mapped.hits.load(Ordering::SeqCst),
        1,
        "map remote must dial the rewritten origin once"
    );
    let head = mapped.head.lock().expect("mapped head").clone();
    let head_lower = head.to_lowercase();
    assert!(
        head_lower.contains("post /probe"),
        "the rewritten request must keep the original path, got:\n{head}"
    );
    assert!(
        head_lower.contains(&format!("host: {}", mapped.addr)),
        "preserve_host false must rewrite Host to the new origin, got:\n{head}"
    );
}

#[tokio::test]
async fn delay_holds_the_exchange_then_forwards_it() {
    let upstream = spawn_probe("after-delay").await;
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "delay",
            Action::Delay {
                ms: 300,
                jitter_ms: None,
                seed: None,
            },
        )],
        None,
    )
    .await;

    let started = std::time::Instant::now();
    let response = send_through_proxy(proxy_port, upstream.addr).await;
    let elapsed = started.elapsed();

    assert!(
        elapsed >= Duration::from_millis(250),
        "delay must hold the exchange, elapsed {}ms",
        elapsed.as_millis()
    );
    assert!(
        response.contains("after-delay"),
        "the exchange must still be forwarded, got:\n{response}"
    );
    let head = upstream.head.lock().expect("upstream head").clone();
    assert!(
        head.to_lowercase().contains("post /probe"),
        "delay must not rewrite the request, got:\n{head}"
    );
}

#[tokio::test]
async fn throttle_delivers_the_whole_body_no_faster_than_the_rate() {
    // 32 kbps = 4000 bytes/sec. A 4000 byte body therefore cannot finish in under a second
    // if the limit applies to the bytes, not only to the gap between later frames.
    let body = vec![b'q'; 4000];
    let upstream = spawn_probe_bytes(body).await;
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule("throttle", Action::Throttle { kbps: 32 })],
        None,
    )
    .await;

    let started = std::time::Instant::now();
    let response = exchange(proxy_port, upstream.addr, Duration::from_secs(8)).await;
    let elapsed = started.elapsed();

    assert_eq!(
        response.bytes().filter(|byte| *byte == b'q').count(),
        4000,
        "throttle must not drop response bytes, got {} bytes of q",
        response.bytes().filter(|byte| *byte == b'q').count()
    );
    assert!(
        elapsed >= Duration::from_millis(700),
        "4000 bytes at 4000 bytes/sec must take at least 700ms, elapsed {}ms",
        elapsed.as_millis()
    );
}

#[tokio::test]
async fn rate_limit_answers_403_once_the_budget_is_spent() {
    let upstream = spawn_probe("within-budget").await;
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "rate",
            Action::RateLimit {
                key: "client".to_string(),
                limit: 1,
                window_ms: 60_000,
            },
        )],
        None,
    )
    .await;

    let first = send_through_proxy(proxy_port, upstream.addr).await;
    let second = send_through_proxy(proxy_port, upstream.addr).await;

    assert!(
        first.contains("within-budget"),
        "the request inside the budget must be forwarded, got:\n{first}"
    );
    assert!(
        second.starts_with("HTTP/1.1 403"),
        "a spent rate limit is a 403 response, not a reset, got:\n{second}"
    );
    assert!(
        second.contains("Request dropped by policy"),
        "the 403 must say the exchange was dropped, got:\n{second}"
    );
    assert_eq!(
        upstream.hits.load(Ordering::SeqCst),
        1,
        "the limited request must not be dialed"
    );
}

#[tokio::test]
async fn set_request_method_reaches_the_upstream() {
    let upstream = spawn_probe("method-ok").await;
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "method",
            Action::SetRequestMethod {
                method: "PUT".to_string(),
            },
        )],
        None,
    )
    .await;

    let response = send_through_proxy(proxy_port, upstream.addr).await;
    let head = upstream.head.lock().expect("upstream head").clone();

    assert!(
        head.to_lowercase().starts_with("put /probe"),
        "the rewritten method must be the request line, got:\n{head}"
    );
    assert!(
        response.contains("method-ok"),
        "the exchange must complete, got:\n{response}"
    );
}

#[tokio::test]
async fn set_request_url_reaches_the_upstream() {
    let upstream = spawn_probe("url-ok").await;
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "url",
            Action::SetRequestUrl {
                url: format!("http://{}/rewritten", upstream.addr),
            },
        )],
        None,
    )
    .await;

    let response = send_through_proxy(proxy_port, upstream.addr).await;
    let head = upstream.head.lock().expect("upstream head").clone();

    assert!(
        head.to_lowercase().contains("post /rewritten"),
        "the rewritten path must be the request line, got:\n{head}"
    );
    assert!(
        response.contains("url-ok"),
        "the exchange must complete against the rewritten url, got:\n{response}"
    );
}

#[tokio::test]
async fn inspect_holds_the_exchange_until_it_is_resumed() {
    let upstream = spawn_probe("after-resume").await;
    let (proxy_port, state) =
        start_proxy_with(vec![http_rule("inspect", Action::Inspect)], None).await;

    let target = upstream.addr;
    let pending =
        tokio::spawn(async move { exchange(proxy_port, target, Duration::from_secs(8)).await });

    let key = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(item) = state.intercept_snapshot().await.items.into_iter().next() {
                return item.key;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("inspect never paused the exchange");

    assert_eq!(
        upstream.hits.load(Ordering::SeqCst),
        0,
        "inspect must not dial upstream while it is paused"
    );

    state
        .resolve_intercept(key, relay_core_lib::InterceptionResult::Continue)
        .await
        .expect("resume inspect");

    let response = pending.await.expect("client task");
    assert!(
        response.contains("after-resume"),
        "resuming must forward the exchange, got:\n{response}"
    );
    assert_eq!(upstream.hits.load(Ordering::SeqCst), 1);
}

/// Upstream WebSocket peer. Resolves with the first text frame it actually receives.
async fn spawn_ws_peer() -> (SocketAddr, tokio::sync::oneshot::Receiver<String>) {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind ws peer");
    let addr = listener.local_addr().expect("ws peer addr");
    let (tx, rx) = tokio::sync::oneshot::channel();

    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        use futures_util::StreamExt;
        if let Some(Ok(msg)) = ws.next().await
            && let Ok(text) = msg.to_text()
        {
            let _ = tx.send(text.to_string());
        }
    });

    (addr, rx)
}

fn masked_text_frame(text: &str) -> Vec<u8> {
    let mask = [0x01, 0x02, 0x03, 0x04];
    let bytes = text.as_bytes();
    let mut frame = vec![0x81, 0x80 | bytes.len() as u8];
    frame.extend_from_slice(&mask);
    for (index, byte) in bytes.iter().enumerate() {
        frame.push(byte ^ mask[index % 4]);
    }
    frame
}

#[tokio::test]
async fn mock_websocket_message_replaces_the_frame_on_the_socket() {
    let (upstream_addr, upstream_rx) = spawn_ws_peer().await;
    let (proxy_port, _state) = start_proxy_with(
        vec![Rule {
            id: "ws-mock".to_string(),
            name: "ws-mock".to_string(),
            active: true,
            stage: RuleStage::WebSocketMessage,
            priority: 0,
            termination: RuleTermination::Stop,
            filter: Filter::All,
            actions: vec![Action::MockWebSocketMessage {
                direction: WebSocketDirection::Outgoing,
                message: "mocked".to_string(),
            }],
            constraints: None,
        }],
        None,
    )
    .await;

    let mut stream = TcpStream::connect(format!("127.0.0.1:{proxy_port}"))
        .await
        .expect("connect proxy");
    let handshake = format!(
        "GET http://{upstream_addr}/ws HTTP/1.1\r\n\
         Host: {upstream_addr}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\
         \r\n"
    );
    stream
        .write_all(handshake.as_bytes())
        .await
        .expect("write handshake");
    let mut buf = vec![0u8; 4096];
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
        .await
        .expect("handshake timed out")
        .expect("read handshake");
    let response = String::from_utf8_lossy(&buf[..read]);
    assert!(
        response.starts_with("HTTP/1.1 101"),
        "the session must upgrade before a frame can be mocked, got {response:?}"
    );

    stream
        .write_all(&masked_text_frame("hello"))
        .await
        .expect("write client frame");

    let seen = tokio::time::timeout(Duration::from_secs(5), upstream_rx)
        .await
        .expect("upstream saw no frame")
        .expect("upstream dropped the frame");
    assert_eq!(
        seen, "mocked",
        "the upstream socket must see the mocked frame, not the client's"
    );
}

#[tokio::test]
async fn drop_websocket_message_never_reaches_the_upstream_socket() {
    let (upstream_addr, upstream_rx) = spawn_ws_peer().await;
    let (proxy_port, _state) = start_proxy_with(
        vec![Rule {
            id: "ws-drop".to_string(),
            name: "ws-drop".to_string(),
            active: true,
            stage: RuleStage::WebSocketMessage,
            priority: 0,
            termination: RuleTermination::Stop,
            filter: Filter::All,
            actions: vec![Action::DropWebSocketMessage],
            constraints: None,
        }],
        None,
    )
    .await;

    let mut stream = TcpStream::connect(format!("127.0.0.1:{proxy_port}"))
        .await
        .expect("connect proxy");
    let handshake = format!(
        "GET http://{upstream_addr}/ws HTTP/1.1\r\n\
         Host: {upstream_addr}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\
         \r\n"
    );
    stream
        .write_all(handshake.as_bytes())
        .await
        .expect("write handshake");
    let mut buf = vec![0u8; 4096];
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
        .await
        .expect("handshake timed out")
        .expect("read handshake");
    assert!(
        String::from_utf8_lossy(&buf[..read]).starts_with("HTTP/1.1 101"),
        "the session must upgrade so the dropped frame has a live tunnel"
    );

    stream
        .write_all(&masked_text_frame("hello"))
        .await
        .expect("write client frame");

    let forwarded = tokio::time::timeout(Duration::from_millis(400), upstream_rx).await;
    assert!(
        forwarded.is_err(),
        "a dropped frame must not arrive on the upstream socket, got {forwarded:?}"
    );
}

#[tokio::test]
async fn fault_inject_http_error_terminates_with_status_and_body_on_wire() {
    use relay_core_lib::rule::model::FaultKind;

    let upstream = spawn_probe("never-reached").await;
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "fault-503",
            Action::FaultInject {
                probability: 1.0,
                fault: FaultKind::HttpError {
                    status: 503,
                    body: Some("chaos-unavailable".to_string()),
                },
                seed: Some(7),
            },
        )],
        None,
    )
    .await;

    let response = send_through_proxy(proxy_port, upstream.addr).await;
    assert!(
        response.starts_with("HTTP/1.1 503"),
        "expected injected 503 status, got:\n{response}"
    );
    assert!(
        response.contains("chaos-unavailable"),
        "expected injected error body, got:\n{response}"
    );
    assert!(
        upstream.head.lock().expect("head").is_empty(),
        "HttpError fault must short-circuit before hitting upstream"
    );
}

#[tokio::test]
async fn fault_inject_truncate_body_delivers_exact_truncated_bytes_on_wire() {
    use relay_core_lib::rule::model::FaultKind;

    let upstream = spawn_probe("0123456789abcdef").await;
    let truncate_rule = Rule {
        id: "fault-truncate".to_string(),
        name: "fault-truncate".to_string(),
        active: true,
        stage: RuleStage::ResponseBody,
        priority: 100,
        termination: RuleTermination::Continue,
        filter: Filter::All,
        actions: vec![Action::FaultInject {
            probability: 1.0,
            fault: FaultKind::TruncateBody { max_bytes: 5 },
            seed: None,
        }],
        constraints: None,
    };
    let (proxy_port, _state) = start_proxy_with(vec![truncate_rule], None).await;

    let response = send_through_proxy(proxy_port, upstream.addr).await;
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "expected 200 OK, got:\n{response}"
    );
    let (_, body) = response
        .split_once("\r\n\r\n")
        .expect("HTTP response head/body separator");
    assert_eq!(body, "01234", "response body must be truncated to 5 bytes");
    assert!(
        response.to_lowercase().contains("content-length: 5"),
        "Content-Length must be recomputed to 5, got:\n{response}"
    );
}

#[tokio::test]
async fn fault_inject_seeded_drop_produces_reproducible_sequence() {
    use relay_core_lib::rule::model::FaultKind;

    async fn run_sequence(seed: u64) -> Vec<bool> {
        let mut results = Vec::new();
        let rule = http_rule(
            "fault-drop",
            Action::FaultInject {
                probability: 0.5,
                fault: FaultKind::Drop,
                seed: Some(seed),
            },
        );
        let (proxy_port, _state) = start_proxy_with(vec![rule], None).await;
        for _ in 0..8 {
            let upstream = spawn_probe("ok-body").await;
            let resp = send_through_proxy(proxy_port, upstream.addr).await;
            let dropped = resp.starts_with("HTTP/1.1 403") || resp.is_empty();
            results.push(dropped);
        }
        results
    }

    let seq_a = run_sequence(12345).await;
    let seq_b = run_sequence(12345).await;
    assert_eq!(
        seq_a, seq_b,
        "identical seed must reproduce the exact drop/pass sequence"
    );
    assert!(
        seq_a.iter().any(|&d| d) && seq_a.iter().any(|&d| !d),
        "p=0.5 over 8 draws with seed=12345 should include both drops and passes: {seq_a:?}"
    );
}

#[tokio::test]
async fn delay_with_jitter_and_seed_holds_exchange_and_forwards() {
    let upstream = spawn_probe("after-jitter").await;
    let (proxy_port, _state) = start_proxy_with(
        vec![http_rule(
            "delay-jitter",
            Action::Delay {
                ms: 100,
                jitter_ms: Some(100),
                seed: Some(99),
            },
        )],
        None,
    )
    .await;

    let started = std::time::Instant::now();
    let response = send_through_proxy(proxy_port, upstream.addr).await;
    let elapsed = started.elapsed();

    assert!(
        elapsed >= Duration::from_millis(90),
        "delay with jitter must hold at least base ms, elapsed {}ms",
        elapsed.as_millis()
    );
    assert!(
        response.contains("after-jitter"),
        "expected upstream body after delay, got:\n{response}"
    );
}
