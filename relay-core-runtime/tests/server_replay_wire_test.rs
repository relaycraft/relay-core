//! Real wire-level E2E test for server-side response replay (roadmap §13 & §22).
//!
//! Proves on real sockets that a captured HTTP response can be promoted to a server-replay rule
//! (inside a scoped temporary rule transaction), served to subsequent clients even after the
//! original upstream server is shut down, and cleanly stopped on transaction rollback.

use relay_core_api::body_plan::BodyObservation;
use relay_core_api::policy::ProxyPolicy;
use relay_core_runtime::CoreState;
use relay_core_runtime::audit::AuditActor;
use relay_core_runtime::rule::{ServerReplayRuleConfig, build_server_replay_rule};
use relay_core_runtime::services::{
    CoreProxyController, ProxyControlService, ProxyStartOutcome, ProxyStartRequest, Requester,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn spawn_one_shot_upstream(body: &'static str) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Origin: live-upstream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
        // Listener drops immediately after serving the single request.
    });
    (port, handle)
}

async fn send_get(proxy_port: u16, target_port: u16, path_and_query: &str) -> String {
    let mut stream = TcpStream::connect(format!("127.0.0.1:{proxy_port}"))
        .await
        .expect("connect proxy");
    let req = format!(
        "GET http://127.0.0.1:{target_port}{path_and_query} HTTP/1.1\r\n\
         Host: 127.0.0.1:{target_port}\r\n\
         Connection: close\r\n\
         \r\n"
    );
    stream.write_all(req.as_bytes()).await.expect("write req");
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut bytes))
        .await
        .expect("read response timed out");
    String::from_utf8_lossy(&bytes).to_string()
}

#[tokio::test]
async fn server_replay_serves_recorded_response_after_upstream_shutdown_and_cleans_up_on_rollback()
{
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let state = Arc::new(CoreState::new(None).await);
    // Capture response bodies so server replay has the full recorded payload.
    let policy = ProxyPolicy {
        body_observation: BodyObservation::Full,
        ..Default::default()
    };
    state.update_policy_from(AuditActor::Runtime, "test.policy".to_string(), policy);

    let dir = std::env::temp_dir().join(format!("relay-server-replay-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");

    // Pick an ephemeral free port for the proxy listener.
    let probe_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind free port");
    let chosen_port = probe_listener.local_addr().unwrap().port();
    drop(probe_listener);

    let controller = CoreProxyController::new(state.clone());
    let requester = Requester::new(AuditActor::Runtime);
    let started = controller
        .proxy_start(
            requester.clone(),
            ProxyStartRequest {
                port: chosen_port,
                ca_cert: Some(dir.join("ca.pem")),
                ca_key: Some(dir.join("ca.key")),
                ..Default::default()
            },
        )
        .await
        .expect("start proxy");
    let proxy_port = match started {
        ProxyStartOutcome::Started { port } | ProxyStartOutcome::AlreadyRunning { port } => port,
    };

    let payload = r#"{"replayed":true,"item":"widget"}"#;
    let (upstream_port, upstream_handle) = spawn_one_shot_upstream(payload).await;

    // 1. Live request hits upstream and is captured.
    let first = send_get(proxy_port, upstream_port, "/api/widget?v=1").await;
    assert!(
        first.starts_with("HTTP/1.1 200"),
        "expected 200 OK from live upstream, got:\n{first}"
    );
    assert!(
        first.to_lowercase().contains("x-origin: live-upstream"),
        "expected x-origin header, got:\n{first}"
    );
    assert!(first.ends_with(payload), "expected payload, got:\n{first}");

    // Ensure the one-shot upstream has exited and closed its port.
    let _ = upstream_handle.await;

    // Wait briefly for flow body persistence into FlowStore.
    let mut captured_flow = None;
    for _ in 0..40 {
        let summaries = state.search_flows(Default::default()).await;
        if let Some(summary) = summaries.first()
            && let Some(flow) = state.get_flow(summary.id.to_string()).await
        {
            let has_body = matches!(
                &flow.layer,
                relay_core_api::flow::Layer::Http(h)
                    if h.response
                        .as_ref()
                        .and_then(|r| r.body.as_ref())
                        .is_some_and(|b| !b.content.is_empty())
            );
            if has_body {
                captured_flow = Some(flow);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let captured = captured_flow.expect("captured flow with response body");

    // 2. Promote captured response into a temporary server-replay rule transaction.
    let rule = build_server_replay_rule(
        &captured,
        ServerReplayRuleConfig {
            rule_id: "tx-server-replay-1".to_string(),
            match_method: true,
            match_query: false,
        },
    )
    .expect("build server replay rule");

    let tx = state
        .begin_rule_transaction_from(AuditActor::Runtime, vec![rule], Some(60), None)
        .await
        .expect("begin server replay tx");

    // 3. Even with upstream dead AND a different query param, proxy replays the exact response.
    let second = send_get(proxy_port, upstream_port, "/api/widget?v=2").await;
    assert!(
        second.starts_with("HTTP/1.1 200"),
        "expected replayed 200 OK with upstream dead, got:\n{second}"
    );
    assert!(
        second.to_lowercase().contains("x-origin: live-upstream"),
        "expected replayed x-origin header, got:\n{second}"
    );
    assert!(
        second.ends_with(payload),
        "expected exact replayed payload, got:\n{second}"
    );

    // 4. Roll back the transaction: upstream is gone so the proxy now returns 502 Bad Gateway.
    state
        .rollback_rule_transaction_from(AuditActor::Runtime, &tx.transaction_id)
        .await
        .expect("rollback server replay tx");

    let third = send_get(proxy_port, upstream_port, "/api/widget?v=2").await;
    assert!(
        third.starts_with("HTTP/1.1 502"),
        "expected 502 Bad Gateway after rollback with dead upstream, got:\n{third}"
    );

    let _ = controller.proxy_stop(requester).await;
    let _ = std::fs::remove_dir_all(&dir);
}
