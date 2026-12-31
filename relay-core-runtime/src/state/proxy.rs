use crate::audit::AuditActor;
use crate::{
    CoreState, ProxyConfig, ProxySpawnResult, ProxyStopResult, RuntimeLifecycle, interceptors,
    services,
};
use relay_core_api::flow::FlowUpdate;
#[cfg(all(target_os = "linux", feature = "transparent-linux"))]
use relay_core_lib::capture::LinuxOriginalDstProvider;
#[cfg(all(target_os = "macos", feature = "transparent-macos"))]
use relay_core_lib::capture::MacOsOriginalDstProvider;
#[cfg(target_os = "windows")]
use relay_core_lib::capture::WindowsOriginalDstProvider;
use relay_core_lib::capture::udp::UdpProxy;
use relay_core_lib::capture::{OriginalDstProvider, TcpCaptureSource, TransparentTcpCaptureSource};
use relay_core_lib::interceptor::{CompositeInterceptor, Interceptor};
use relay_core_lib::tls::CertificateAuthority;
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::error;

/// Removes the proxy listen port from `capture_exclude` when `run_proxy` returns.
struct ClearProxyExclude {
    state: Arc<CoreState>,
}

impl Drop for ClearProxyExclude {
    fn drop(&mut self) {
        self.state.set_listening_proxy_port(None);
        self.state.clear_ca_cert();
    }
}

impl CoreState {
    pub fn lifecycle(&self) -> RuntimeLifecycle {
        self.lifecycle.snapshot()
    }
    pub fn subscribe_lifecycle(&self) -> watch::Receiver<RuntimeLifecycle> {
        self.lifecycle.subscribe()
    }
    pub(crate) fn prepare_start(
        &self,
        port: u16,
        shutdown_tx: oneshot::Sender<()>,
    ) -> Result<(), String> {
        self.lifecycle.prepare_start(port, shutdown_tx)
    }
    pub fn stop_proxy(&self) -> Result<ProxyStopResult, String> {
        self.stop_all_listeners();
        self.lifecycle.stop()
    }
    fn transition_to_running(&self, port: u16) {
        self.lifecycle.transition_to_running(port);
    }
    /// Record the port the proxy just bound, or clear it when the proxy stops.
    ///
    /// Only the port this process installed is removed. The control API, MCP, and entries an
    /// operator added stay in the list.
    fn remember_ca_cert(&self, path: std::path::PathBuf) {
        if let Ok(mut slot) = self.ca_cert_path.lock() {
            *slot = Some(path);
        }
    }
    pub(crate) fn clear_ca_cert(&self) {
        if let Ok(mut slot) = self.ca_cert_path.lock() {
            *slot = None;
        }
    }
    /// PEM of the CA the running proxy is using, when that file can be read.
    pub fn ca_cert_pem(&self) -> Option<String> {
        let path = self.ca_cert_path.lock().ok()?.clone()?;
        std::fs::read_to_string(path).ok()
    }
    pub(crate) fn set_listening_proxy_port(&self, port: Option<u16>) {
        let new = port.unwrap_or(0);
        let old = self.proxy_exclude_port.swap(new, Ordering::AcqRel);
        if old == new {
            return;
        }
        let mut policy = self.policy_snapshot();
        relay_core_api::policy::replace_proxy_capture_exclude(
            &mut policy.capture_exclude,
            (old != 0).then_some(old),
            port,
        );
        self.update_policy_from(AuditActor::Runtime, "proxy.listen".to_string(), policy);
    }
    /// Flip transparent mode without replacing the rest of the policy.
    ///
    /// A fresh [`ProxyPolicy::default`] here used to wipe `capture_exclude` and body observation
    /// at the moment the proxy started.
    fn apply_transparent_flag(&self, enabled: bool) {
        let mut policy = self.policy_snapshot();
        if policy.transparent_enabled == enabled {
            return;
        }
        policy.transparent_enabled = enabled;
        let target = if enabled {
            "proxy.transparent"
        } else {
            "proxy.standard"
        };
        self.update_policy_from(AuditActor::Runtime, target.to_string(), policy);
    }
    fn transition_to_stopped(&self) {
        self.lifecycle.transition_to_stopped();
    }
    fn transition_to_failed(&self, port: u16, error: String) {
        self.lifecycle.transition_to_failed(port, error);
    }
    pub fn spawn_proxy(
        self: &Arc<Self>,
        config: ProxyConfig,
        sink: mpsc::Sender<FlowUpdate>,
        extra_interceptor: Option<Arc<dyn Interceptor>>,
    ) -> Result<ProxySpawnResult, String> {
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        match self.prepare_start(config.port, shutdown_tx) {
            Ok(()) => {}
            Err(error) if error.contains("already") => return Ok(ProxySpawnResult::AlreadyRunning),
            Err(error) => return Err(error),
        }
        let state = self.clone();
        Ok(ProxySpawnResult::Started(tokio::spawn(async move {
            if let Err(error) = state
                .run_proxy(config, sink, extra_interceptor, shutdown_rx)
                .await
            {
                error!("Proxy failed: {}", error);
            }
        })))
    }
    pub async fn start_proxy(
        self: &Arc<Self>,
        config: ProxyConfig,
        sink: mpsc::Sender<FlowUpdate>,
        extra_interceptor: Option<Arc<dyn Interceptor>>,
    ) -> Result<(), String> {
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        self.prepare_start(config.port, shutdown_tx)?;
        self.run_proxy(config, sink, extra_interceptor, shutdown_rx)
            .await
    }
    pub(crate) fn build_interceptors(
        self: &Arc<Self>,
        extra_interceptor: Option<Arc<dyn Interceptor>>,
    ) -> Arc<CompositeInterceptor> {
        #[cfg(feature = "script")]
        let mut interceptors: Vec<Arc<dyn Interceptor>> = vec![self.script_interceptor.clone()];

        #[cfg(not(feature = "script"))]
        let mut interceptors: Vec<Arc<dyn Interceptor>> = vec![];

        interceptors.push(Arc::new(interceptors::rule::RuleInterceptor::new(
            self.clone(),
            self.clone(),
            self.clone(),
        )));
        interceptors.push(Arc::new(interceptors::metrics::MetricsInterceptor::new(
            self.clone(),
        )));
        if let Some(interceptor) = extra_interceptor {
            interceptors.push(interceptor);
        }
        Arc::new(CompositeInterceptor::new(interceptors))
    }
    pub(crate) fn spawn_flow_pump(
        self: &Arc<Self>,
        mut proxy_rx: mpsc::Receiver<FlowUpdate>,
        sink: Option<mpsc::Sender<FlowUpdate>>,
    ) {
        let state = self.clone();
        tokio::spawn(async move {
            let mut excluded_ids: std::collections::HashSet<uuid::Uuid> =
                std::collections::HashSet::new();
            let mut excluded_order: std::collections::VecDeque<uuid::Uuid> =
                std::collections::VecDeque::new();
            const EXCLUDED_ID_MEMORY: usize = 4096;

            while let Some(update) = proxy_rx.recv().await {
                if let FlowUpdate::Full(flow) = &update {
                    let target = match &flow.layer {
                        relay_core_api::flow::Layer::Http(http) => Some(&http.request.url),
                        relay_core_api::flow::Layer::WebSocket(ws) => {
                            Some(&ws.handshake_request.url)
                        }
                        _ => None,
                    };
                    let excluded = target.is_some_and(|url| {
                        let capture_exclude = state.policy_tx.borrow().capture_exclude.clone();
                        url.host_str().is_some_and(|host| {
                            relay_core_api::policy::is_capture_excluded_parts(
                                host,
                                url.port_or_known_default(),
                                &capture_exclude,
                            )
                        })
                    });
                    if excluded {
                        excluded_ids.insert(flow.id);
                        excluded_order.push_back(flow.id);
                        if excluded_order.len() > EXCLUDED_ID_MEMORY
                            && let Some(oldest) = excluded_order.pop_front()
                        {
                            excluded_ids.remove(&oldest);
                        }
                        continue;
                    }
                }

                let flow_id = match &update {
                    FlowUpdate::Full(flow) => Some(flow.id),
                    FlowUpdate::WebSocketMessage { flow_id, .. }
                    | FlowUpdate::HttpBody { flow_id, .. }
                    | FlowUpdate::BodyBudgetExceeded { flow_id, .. }
                    | FlowUpdate::ResponseTrailers { flow_id, .. }
                    | FlowUpdate::RequestTrailers { flow_id, .. }
                    | FlowUpdate::SseEvent { flow_id, .. }
                    | FlowUpdate::Stage { flow_id, .. }
                    | FlowUpdate::StreamReset { flow_id, .. } => {
                        uuid::Uuid::parse_str(flow_id).ok()
                    }
                };
                if flow_id.is_some_and(|id| excluded_ids.contains(&id)) {
                    continue;
                }

                match update.clone() {
                    FlowUpdate::Full(flow) => {
                        if let Some(reason) = flow.close_reason.clone() {
                            let event = services::terminal_event(&flow, reason);
                            state.publish_flow_event(event);
                        }
                        state.upsert_flow(flow);
                    }
                    FlowUpdate::WebSocketMessage { flow_id, message } => {
                        state.append_ws_message(flow_id, message);
                    }
                    FlowUpdate::BodyBudgetExceeded { flow_id, direction } => {
                        state.tag_flow_budget_exceeded(flow_id, direction);
                    }
                    FlowUpdate::ResponseTrailers { flow_id, trailers } => {
                        state.set_response_trailers(flow_id, trailers);
                    }
                    FlowUpdate::RequestTrailers { flow_id, trailers } => {
                        state.set_request_trailers(flow_id, trailers);
                    }
                    FlowUpdate::Stage { flow_id, stage, at } => {
                        if let Ok(id) = uuid::Uuid::parse_str(&flow_id) {
                            let event = match stage {
                                relay_core_api::flow::ExchangeStage::Started => {
                                    relay_core_api::event::FlowEvent::Started { flow_id: id, at }
                                }
                                relay_core_api::flow::ExchangeStage::RequestHeaders
                                | relay_core_api::flow::ExchangeStage::ResponseHeaders => {
                                    relay_core_api::event::FlowEvent::HeadersReceived {
                                        flow_id: id,
                                        direction: match stage {
                                            relay_core_api::flow::ExchangeStage::RequestHeaders => {
                                                relay_core_api::flow::Direction::ClientToServer
                                            }
                                            _ => relay_core_api::flow::Direction::ServerToClient,
                                        },
                                    }
                                }
                            };
                            state.publish_flow_event(event);
                        }
                    }
                    FlowUpdate::HttpBody {
                        flow_id,
                        direction,
                        body,
                        truncated,
                    } => {
                        if body.size > 0
                            && let Ok(id) = uuid::Uuid::parse_str(&flow_id)
                        {
                            state.publish_flow_event(relay_core_api::event::FlowEvent::BodyChunk {
                                flow_id: id,
                                direction: direction.clone(),
                                observed_bytes: body.size,
                                truncated,
                            });
                        }
                        state.update_http_body(flow_id, body, direction);
                    }
                    FlowUpdate::SseEvent { flow_id, event } => {
                        if let Ok(id) = uuid::Uuid::parse_str(&flow_id) {
                            state.publish_flow_event(
                                relay_core_api::event::FlowEvent::MessageReceived {
                                    flow_id: id,
                                    direction: relay_core_api::flow::Direction::ServerToClient,
                                },
                            );
                        }
                        tracing::trace!(
                            "sse event on {flow_id}: {} ({} bytes)",
                            event.kind(),
                            event.data.len()
                        );
                    }
                    FlowUpdate::StreamReset { flow_id, detail } => {
                        state.note_stream_reset(flow_id, detail);
                    }
                }

                let _ = state.events.flow_broadcast_tx.send(update.clone());

                if let Some(sink) = &sink
                    && sink.try_send(update).is_err()
                {
                    relay_core_lib::metrics::inc_flows_dropped();
                }
            }
        });
    }
    async fn run_proxy(
        self: &Arc<Self>,
        config: ProxyConfig,
        sink: mpsc::Sender<FlowUpdate>,
        extra_interceptor: Option<Arc<dyn Interceptor>>,
        shutdown_rx: oneshot::Receiver<()>,
    ) -> Result<(), String> {
        let addr = SocketAddr::from(([127, 0, 0, 1], config.port));

        if let Some(parent) = config.ca_cert_path.parent()
            && !parent.exists()
        {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }

        let ca = CertificateAuthority::load_or_create(&config.ca_cert_path, &config.ca_key_path)
            .map_err(|e| format!("Failed to load/create CA: {}", e))?;
        let ca = Arc::new(ca);

        let interceptor = self.build_interceptors(extra_interceptor);
        let (proxy_tx, proxy_rx) = mpsc::channel::<FlowUpdate>(1000);
        self.spawn_flow_pump(proxy_rx, Some(sink));

        if let Some(udp_port) = config.udp_tproxy_port {
            let udp_proxy_tx = proxy_tx.clone();
            let udp_interceptor = interceptor.clone();
            let udp_addr = SocketAddr::from(([0, 0, 0, 0], udp_port));
            tokio::spawn(async move {
                match tokio::net::UdpSocket::bind(udp_addr).await {
                    Ok(socket) => {
                        let proxy = UdpProxy::new(socket, std::time::Duration::from_secs(60))
                            .with_interceptor(udp_interceptor);
                        if let Err(e) = proxy.run(udp_proxy_tx).await {
                            error!("UDP TPROXY failed: {}", e);
                        }
                    }
                    Err(e) => {
                        error!("Failed to bind UDP TPROXY socket: {}", e);
                    }
                }
            });
        }

        let listener = match TcpListener::bind(addr).await {
            Ok(listener) => listener,
            Err(e) => {
                let message = format!("Failed to bind to address {}: {}", addr, e);
                self.transition_to_failed(config.port, message.clone());
                return Err(message);
            }
        };

        self.transition_to_running(config.port);
        // The list follows the bound port. A later stop removes it, so a service on the old port
        // is captured again once this proxy is no longer listening there.
        self.set_listening_proxy_port(Some(config.port));
        self.remember_ca_cert(config.ca_cert_path.clone());
        let _clear_proxy_exclude = ClearProxyExclude {
            state: Arc::clone(self),
        };
        self.apply_transparent_flag(config.transparent);
        let shutdown_rx = Some(shutdown_rx);

        if config.transparent {
            let policy_rx = self.policy_tx.subscribe();

            let provider: Arc<dyn OriginalDstProvider> = {
                let mut addrs = BTreeSet::new();
                if let Ok(local) = listener.local_addr() {
                    addrs.insert(local);
                }

                #[cfg(all(target_os = "linux", feature = "transparent-linux"))]
                {
                    Arc::new(LinuxOriginalDstProvider::new(addrs))
                }
                #[cfg(all(target_os = "macos", feature = "transparent-macos"))]
                {
                    match MacOsOriginalDstProvider::new(addrs.clone()) {
                        Ok(provider) => Arc::new(provider),
                        Err(e) => {
                            error!("Failed to initialize macOS PF provider: {}", e);
                            Arc::new(relay_core_lib::capture::NoOpOriginalDstProvider::new(addrs))
                        }
                    }
                }
                #[cfg(target_os = "windows")]
                {
                    let filter =
                        "outbound and !loopback and (tcp.DstPort == 80 or tcp.DstPort == 443)"
                            .to_string();
                    let port = config.port;
                    tokio::spawn(async move {
                        relay_core_lib::capture::windows::start_windivert_capture(filter, port)
                            .await;
                    });

                    Arc::new(WindowsOriginalDstProvider::new(addrs))
                }
                #[cfg(not(any(
                    all(target_os = "linux", feature = "transparent-linux"),
                    all(target_os = "macos", feature = "transparent-macos"),
                    target_os = "windows"
                )))]
                {
                    Arc::new(NoOpOriginalDstProvider::new(addrs))
                }
            };

            let source = TransparentTcpCaptureSource::new(listener, provider);
            let result = relay_core_lib::start_proxy(
                source,
                proxy_tx,
                interceptor,
                ca,
                policy_rx,
                None,
                shutdown_rx,
                Some(self.get_rule_engine().await),
            )
            .await
            .map_err(|e| e.to_string());
            if let Err(error) = &result {
                self.transition_to_failed(config.port, error.clone());
            } else {
                self.transition_to_stopped();
            }
            result
        } else {
            let source = TcpCaptureSource::new(listener);
            let policy_rx = self.policy_tx.subscribe();

            let result = relay_core_lib::start_proxy(
                source,
                proxy_tx,
                interceptor,
                ca,
                policy_rx,
                None,
                shutdown_rx,
                Some(self.get_rule_engine().await),
            )
            .await
            .map_err(|e| e.to_string());
            if let Err(error) = &result {
                self.transition_to_failed(config.port, error.clone());
            } else {
                self.transition_to_stopped();
            }
            result
        }
    }
}
