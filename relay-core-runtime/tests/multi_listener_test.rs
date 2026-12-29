//! Runtime E2E tests for multi-listener coexistence and reverse proxy mode (decision 0015).

use relay_core_api::flow::FlowUpdate;
use relay_core_api::modification::FlowQuery;
use relay_core_api::rule::{Action, Filter, Rule, RuleStage, RuleTermination, StringMatcher};
use relay_core_runtime::services::{ListenerMode, ListenerSpec, ListenerState};
use relay_core_runtime::{CoreState, ProxyConfig};
use std::net::SocketAddr;
use std::sync::{Arc, Once};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static INIT: Once = Once::new();

fn init_crypto() {
    INIT.call_once(|| {
        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .ok();
    });
}

async fn spawn_echo_upstream(label: &'static str) -> SocketAddr {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind upstream");
    let addr = listener.local_addr().expect("upstream addr");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                if stream.read(&mut buf).await.is_ok() {
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        label.len(),
                        label
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                }
            });
        }
    });
    addr
}

async fn send_raw(port: u16, request: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .expect("connect listener");
    stream
        .write_all(request.as_bytes())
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
async fn forward_and_reverse_listeners_coexist_and_share_rules_and_capture() {
    init_crypto();
    let dir = tempfile::tempdir().expect("tempdir");
    let ca_cert = dir.path().join("ca_cert.pem");
    let ca_key = dir.path().join("ca_key.pem");

    let forward_upstream = spawn_echo_upstream("via-forward").await;
    let reverse_upstream = spawn_echo_upstream("via-reverse").await;

    let state = Arc::new(CoreState::new(None).await);
    state
        .set_rules(vec![Rule {
            id: "shared-header".to_string(),
            name: "tag all listeners".to_string(),
            active: true,
            priority: 10,
            stage: RuleStage::ResponseHeaders,
            filter: Filter::Path(StringMatcher::Prefix("/".to_string())),
            actions: vec![Action::AddResponseHeader {
                name: "X-Shared-Core".to_string(),
                value: "ok".to_string(),
            }],
            termination: RuleTermination::Continue,
            constraints: None,
        }])
        .await;

    // 1. Start primary forward proxy on an available port.
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let primary_port = probe.local_addr().unwrap().port();
    drop(probe);

    let (sink, mut sink_rx) = tokio::sync::mpsc::channel::<FlowUpdate>(128);
    tokio::spawn(async move { while sink_rx.recv().await.is_some() {} });
    state
        .spawn_proxy(
            ProxyConfig::new(primary_port, ca_cert.clone(), ca_key.clone()),
            sink,
            None,
        )
        .expect("start primary forward proxy");
    tokio::time::sleep(Duration::from_millis(150)).await;

    // 2. Start a coexisting reverse proxy listener on an ephemeral port.
    let rev = state
        .start_listener(
            ListenerSpec {
                id: "api-reverse".to_string(),
                port: 0,
                mode: ListenerMode::Reverse {
                    upstream: format!("http://{reverse_upstream}"),
                    preserve_host: false,
                    tls: false,
                    tls_domain: None,
                    tls_cert: None,
                    tls_key: None,
                },
            },
            ca_cert.clone(),
            ca_key.clone(),
        )
        .await
        .expect("start reverse listener");
    assert_eq!(rev.state, ListenerState::Running);
    assert_ne!(rev.port, 0);
    assert_ne!(rev.port, primary_port);

    // 3. Send traffic through BOTH listeners.
    let fwd_resp = send_raw(
        primary_port,
        &format!(
            "GET http://{forward_upstream}/fwd HTTP/1.1\r\nHost: {forward_upstream}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(
        fwd_resp.ends_with("via-forward"),
        "forward failed:\n{fwd_resp}"
    );
    assert!(
        fwd_resp.to_ascii_lowercase().contains("x-shared-core: ok"),
        "shared rule must apply on forward listener:\n{fwd_resp}"
    );

    let rev_resp = send_raw(
        rev.port,
        "GET /rev HTTP/1.1\r\nHost: edge.local\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(
        rev_resp.ends_with("via-reverse"),
        "reverse failed:\n{rev_resp}"
    );
    assert!(
        rev_resp.to_ascii_lowercase().contains("x-shared-core: ok"),
        "shared rule must apply on reverse listener:\n{rev_resp}"
    );

    // 4. Both exchanges must land in the same CoreState flow store.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let summaries = state.search_flows(FlowQuery::default()).await;
    assert!(
        summaries.iter().any(|f| f.path == "/fwd"),
        "forward flow missing from shared store: {summaries:?}"
    );
    assert!(
        summaries.iter().any(|f| f.path == "/rev"),
        "reverse flow missing from shared store: {summaries:?}"
    );

    // 5. Stopping the reverse listener leaves the primary forward listener healthy.
    let stopped = state
        .stop_listener("api-reverse")
        .expect("stop reverse listener");
    assert_eq!(stopped.state, ListenerState::Stopped);

    let fwd_after = send_raw(
        primary_port,
        &format!(
            "GET http://{forward_upstream}/after HTTP/1.1\r\nHost: {forward_upstream}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(fwd_after.ends_with("via-forward"));

    let _ = state.stop_proxy();
}

#[tokio::test]
async fn listener_rejects_duplicate_id_and_port_conflict_immediately() {
    init_crypto();
    let dir = tempfile::tempdir().expect("tempdir");
    let ca_cert = dir.path().join("ca_cert.pem");
    let ca_key = dir.path().join("ca_key.pem");
    let upstream = spawn_echo_upstream("ok").await;

    let state = Arc::new(CoreState::new(None).await);
    let first = state
        .start_listener(
            ListenerSpec {
                id: "rev-1".to_string(),
                port: 0,
                mode: ListenerMode::Reverse {
                    upstream: format!("http://{upstream}"),
                    preserve_host: false,
                    tls: false,
                    tls_domain: None,
                    tls_cert: None,
                    tls_key: None,
                },
            },
            ca_cert.clone(),
            ca_key.clone(),
        )
        .await
        .expect("first listener starts");

    // Duplicate ID must fail immediately.
    let dup_id = state
        .start_listener(
            ListenerSpec {
                id: "rev-1".to_string(),
                port: 0,
                mode: ListenerMode::Reverse {
                    upstream: format!("http://{upstream}"),
                    preserve_host: false,
                    tls: false,
                    tls_domain: None,
                    tls_cert: None,
                    tls_key: None,
                },
            },
            ca_cert.clone(),
            ca_key.clone(),
        )
        .await
        .expect_err("duplicate listener id must fail");
    assert!(
        dup_id.contains("already running"),
        "unexpected error: {dup_id}"
    );

    // Port conflict must fail immediately without disturbing rev-1.
    let port_conflict = state
        .start_listener(
            ListenerSpec {
                id: "rev-2".to_string(),
                port: first.port,
                mode: ListenerMode::Reverse {
                    upstream: format!("http://{upstream}"),
                    preserve_host: false,
                    tls: false,
                    tls_domain: None,
                    tls_cert: None,
                    tls_key: None,
                },
            },
            ca_cert,
            ca_key,
        )
        .await
        .expect_err("port conflict must fail");
    assert!(
        port_conflict.contains("already bound"),
        "unexpected error: {port_conflict}"
    );

    let live = state.list_listeners();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].id, "rev-1");
    assert_eq!(live[0].state, ListenerState::Running);

    state.stop_all_listeners();
    let after = state.list_listeners();
    assert_eq!(after[0].state, ListenerState::Stopped);
}
