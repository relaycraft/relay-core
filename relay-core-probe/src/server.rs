use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use tokio::sync::broadcast;

use relay_core_api::event::FlowEvent;
use relay_core_api::flow::FlowUpdate;
use relay_core_runtime::CoreState;
use relay_core_runtime::audit::AuditEventKind;
use relay_core_runtime::services::{
    AuditService, CoreListenerService, FlowEventHub, FlowReadService, InterceptService,
    ListenerService, PolicyService, ProxyControlService, RuleService, RuntimeStatusService,
    ScriptService,
};
use rmcp::{
    ErrorData, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResult, Content, ErrorCode, Implementation,
        ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
        RawResourceTemplate, ReadResourceRequestParams, ReadResourceResult,
        ResourceUpdatedNotificationParam, ServerCapabilities, ServerInfo, SubscribeRequestParams,
        UnsubscribeRequestParams,
    },
    service::{NotificationContext, RequestContext, RoleServer},
};

use crate::resources;
use crate::tools::{self, ToolError};

/// Probe server 的传输方式
#[derive(Debug, Clone)]
pub enum ProbeTransport {
    /// 通过 stdin/stdout 与 MCP 客户端通信（本地 AI 助手，如 Claude Desktop）
    Stdio,
    /// 通过 TCP 端口监听 SSE 连接（远程访问，需启用 transport-sse feature）
    Sse { port: u16, bind: IpAddr },
}

/// Probe server 配置
#[derive(Debug, Clone)]
pub struct ProbeConfig {
    pub transport: ProbeTransport,
}

/// Shared context for probe tools/resources, exposing only narrow-capability traits.
pub struct ProbeContext {
    pub flows: Arc<dyn FlowReadService>,
    pub flow_events: Arc<dyn FlowEventHub>,
    pub rules: Arc<dyn RuleService>,
    pub intercepts: Arc<dyn InterceptService>,
    pub audit: Arc<dyn AuditService>,
    pub status: Arc<dyn RuntimeStatusService>,
    pub policy: Arc<dyn PolicyService>,
    pub script: Arc<dyn ScriptService>,
    pub listeners: Arc<dyn ListenerService>,
    /// Proxy lifecycle control. Present when the host owns a proxy (the daemon, or any host that
    /// passes its controller); `None` means an agent can never start one from here, which the
    /// lifecycle tools report as `proxy_control_unavailable` rather than pretending.
    pub proxy: Option<Arc<dyn ProxyControlService>>,
    /// Last result per `(tool, idempotency_key)`, so a retried write is not applied twice.
    pub idempotency: std::sync::Mutex<crate::tools::IdempotencyCache>,
}

impl ProbeContext {
    pub fn new(core: Arc<CoreState>) -> Self {
        Self {
            flows: core.clone(),
            flow_events: core.clone(),
            rules: core.clone(),
            intercepts: core.clone(),
            audit: core.clone(),
            status: core.clone(),
            policy: core.clone(),
            script: core.clone(),
            listeners: Arc::new(CoreListenerService::new(core.clone())),
            proxy: None,
            idempotency: std::sync::Mutex::new(Default::default()),
        }
    }

    /// Expose the proxy lifecycle to agents, so `proxy_start` / `proxy_stop` work over MCP.
    pub fn with_proxy_control(mut self, proxy: Arc<dyn ProxyControlService>) -> Self {
        self.proxy = Some(proxy);
        self
    }
}

/// MCP 探针服务器。
///
/// Holds `ProbeContext` backed by `CoreState`, implementing `rmcp::ServerHandler` trait.
#[derive(Clone)]
pub struct ProbeServer {
    pub(crate) ctx: Arc<ProbeContext>,
    config: ProbeConfig,
}

impl ProbeServer {
    pub fn new(config: ProbeConfig, state: Arc<CoreState>) -> Self {
        let ctx = Arc::new(ProbeContext::new(state));
        Self { ctx, config }
    }

    /// Expose the proxy lifecycle to agents over MCP.
    ///
    /// Call before serving: the context is shared with in-flight requests once the server runs.
    pub fn with_proxy_control(mut self, proxy: Arc<dyn ProxyControlService>) -> Self {
        let ctx = Arc::get_mut(&mut self.ctx)
            .expect("with_proxy_control must be called before the server starts serving");
        ctx.proxy = Some(proxy);
        self
    }

    /// 启动 MCP 服务，阻塞直到连接断开或 shutdown。
    pub async fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        match &self.config.transport.clone() {
            ProbeTransport::Stdio => {
                let (stdin, stdout) = rmcp::transport::io::stdio();
                let ctx = self.ctx.clone();
                let running = rmcp::serve_server(self, (stdin, stdout)).await?;
                let peer = running.peer().clone();
                tokio::spawn(async move {
                    ProbeServer::run_subscription_loop(ctx, peer).await;
                });
                running.waiting().await?;
            }
            #[cfg(feature = "transport-sse")]
            ProbeTransport::Sse { port, bind } => {
                use rmcp::transport::streamable_http_server::{
                    StreamableHttpServerConfig, StreamableHttpService,
                    session::local::LocalSessionManager,
                };

                let addr = SocketAddr::new(*bind, *port);
                let mut config = StreamableHttpServerConfig::default();
                config.sse_keep_alive = Some(std::time::Duration::from_secs(15));

                let srv = self.clone();

                let service = StreamableHttpService::new(
                    move || Ok(srv.clone()),
                    Arc::new(LocalSessionManager::default()),
                    config,
                );

                tokio::spawn(async move {
                    tracing::info!(
                        "relay-core MCP SSE transport: resource change notifications \
                         (K3) are not supported in SSE mode with the current rmcp session API. \
                         MCP clients can poll resources directly."
                    );
                });

                let router = axum::Router::new().nest_service("/mcp", service);
                let listener = tokio::net::TcpListener::bind(addr).await?;
                tracing::info!("relay-core MCP SSE listening on http://{}/mcp", addr);
                axum::serve(listener, router).await?;
            }
            #[cfg(not(feature = "transport-sse"))]
            ProbeTransport::Sse { port, bind } => {
                let addr = SocketAddr::new(*bind, *port);
                eprintln!(
                    "Error: SSE transport was requested (--transport=sse, port {}) \
                     but relay-core-probe was compiled without the 'transport-sse' feature.\n\
                     Rebuild with: cargo build --release --features transport-sse",
                    addr
                );
                std::process::exit(1);
            }
        }
        Ok(())
    }

    /// K3 extended: subscribes to flow + audit events and notifies peers.
    /// Used by Stdio transport (single peer).
    pub async fn run_subscription_loop(ctx: Arc<ProbeContext>, peer: rmcp::Peer<RoleServer>) {
        let mut flow_rx: broadcast::Receiver<FlowUpdate> = ctx.flow_events.subscribe_flow_updates();
        let mut typed_rx: broadcast::Receiver<FlowEvent> = ctx.flow_events.subscribe_flow_events();
        let mut audit_rx = ctx.audit.subscribe_audit_events();

        loop {
            tokio::select! {
                typed_event = typed_rx.recv() => {
                    match typed_event {
                        // Pausing and resuming a breakpoint changes `intercepts_pending`, which an
                        // agent reads from `proxy://status`. Nothing else announced a *new* pause:
                        // only resolution is audited, so an agent waiting on a breakpoint had to
                        // poll. The typed lifecycle channel is where that signal actually exists.
                        Ok(FlowEvent::InterceptPaused { .. } | FlowEvent::InterceptResolved { .. }) => {
                            let _ = peer.notify_resource_updated(
                                ResourceUpdatedNotificationParam::new("proxy://status".to_string()),
                            ).await;
                        }
                        // The remaining transitions are already announced by the snapshot stream
                        // below; announcing them twice would only add noise.
                        Ok(_) => {}
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!("probe flow-event subscriber lagged, dropped {} events", n);
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                flow_event = flow_rx.recv() => {
                    match flow_event {
                        Ok(FlowUpdate::Full(flow)) => {
                            let flow_id = flow.id.to_string();
                            let _ = peer.notify_resource_updated(
                                ResourceUpdatedNotificationParam::new(
                                    format!("flows://{}", flow_id),
                                ),
                            ).await;
                            let _ = peer.notify_resource_list_changed().await;
                        }
                        Ok(FlowUpdate::WebSocketMessage { flow_id, .. })
                        | Ok(FlowUpdate::HttpBody { flow_id, .. })
                        | Ok(FlowUpdate::ResponseTrailers { flow_id, .. })
                        | Ok(FlowUpdate::RequestTrailers { flow_id, .. })
                        | Ok(FlowUpdate::BodyBudgetExceeded { flow_id, .. })
                        | Ok(FlowUpdate::SseEvent { flow_id, .. })
                        | Ok(FlowUpdate::Stage { flow_id, .. })
                        | Ok(FlowUpdate::StreamReset { flow_id, .. }) => {
                            let _ = peer.notify_resource_updated(
                                ResourceUpdatedNotificationParam::new(
                                    format!("flows://{}", flow_id),
                                ),
                            ).await;
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!("probe flow subscriber lagged, dropped {} updates", n);
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                audit_event = audit_rx.recv() => {
                    match audit_event {
                        Ok(event) => {
                            match event.kind {
                                AuditEventKind::RuleChanged | AuditEventKind::InterceptResolved => {
                                    let _ = peer.notify_resource_updated(
                                        ResourceUpdatedNotificationParam::new("rules://".to_string()),
                                    ).await;
                                }
                                AuditEventKind::PolicyUpdated => {
                                    let _ = peer.notify_resource_updated(
                                        ResourceUpdatedNotificationParam::new("proxy://status".to_string()),
                                    ).await;
                                }
                                // A client that changed the lifecycle must itself hear about it:
                                // another client may be the one that stopped the proxy.
                                AuditEventKind::ProxyLifecycleChanged => {
                                    let _ = peer.notify_resource_updated(
                                        ResourceUpdatedNotificationParam::new("proxy://status".to_string()),
                                    ).await;
                                }
                                AuditEventKind::ScriptReloaded => {
                                    let _ = peer.notify_resource_list_changed().await;
                                }
                            }
                            let _ = peer.notify_resource_updated(
                                ResourceUpdatedNotificationParam::new("audit://recent".to_string()),
                            ).await;
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!("probe audit subscriber lagged, dropped {} events", n);
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    }
}

/// Can a client subscribe to this URI?
///
/// Kept as a free function so the rule is testable without standing up a server, and so the
/// subscription surface is stated in one place instead of being implied by the push loop.
fn subscribable_uri(uri: &str) -> bool {
    uri == "flows://"
        || uri == "rules://"
        || uri == "proxy://status"
        || uri == "audit://recent"
        || uri.starts_with("flows://")
}

impl ServerHandler for ProbeServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(
            ServerCapabilities::builder()
                .enable_resources()
                // The subscription loop below pushes `notify_resource_updated` and
                // `notify_resource_list_changed`, and a client is only entitled to receive those if
                // it could subscribe. Declaring the capability is what makes the notifications
                // legitimate rather than unsolicited.
                .enable_resources_subscribe()
                .enable_resources_list_changed()
                .enable_tools()
                .build(),
        )
        .with_server_info(Implementation::new(
            "relay-core-probe",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(format!(
            "relay-core traffic proxy probe (tool-contract-version: {}). \
            This server drives a RelayCore daemon that owns the proxy and the captured traffic; \
            the daemon outlives this connection, so flows and rules are shared with every other \
            client. \
            \
            Start with proxy_status: if no proxy is running, nothing is being captured, and traffic \
            tools will tell you so instead of returning an empty list —             call proxy_start first (or \
            run `{cmd} start` on the host). proxy_stop stops the proxy and keeps the history. \
            \
            Tool results carry structuredContent, and the text block is the same JSON. \
            \
            To intercept HTTPS traffic the relay-core CA certificate must be trusted by the system \
            (I cannot do this — it requires sudo). Read the ca://install resource for \
            platform-specific one-liner commands. \
            \
            Before set_rule, read the api://rules resource. Before set_script, read the api://script \
            resource. rules:// is the live rule list, not the API. \
            \
            The tool contract is versioned; new optional parameters and tools may appear without a \
            bump, so ignore unknown fields.",
            crate::TOOL_CONTRACT_VERSION,
            cmd = relay_core_api::CLI_COMMAND,
        ))
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(
            resources::static_resource_list(),
        ))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        use rmcp::model::AnnotateAble;
        Ok(ListResourceTemplatesResult::with_all_items(vec![
            RawResourceTemplate::new("flows://{id}", "Flow Detail")
                .with_description("Full details of a specific flow by ID")
                .with_mime_type("application/json")
                .no_annotation(),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, ErrorData> {
        let contents = resources::read_resource(&self.ctx, &request.uri)
            .await
            .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
        Ok(ReadResourceResult::new(contents))
    }

    /// Accept a subscription for the URIs this server pushes updates for.
    ///
    /// The push loop notifies `flows://…`, `rules://`, `proxy://status` and `audit://recent`, so
    /// those are what a client may subscribe to. Anything else is refused rather than silently
    /// accepted: a subscription that can never produce an update tells a client to wait forever.
    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<(), rmcp::ErrorData> {
        if subscribable_uri(&request.uri) {
            Ok(())
        } else {
            Err(ErrorData::new(
                ErrorCode::INVALID_PARAMS,
                format!(
                    "{} is not subscribable; this server pushes updates for                      flows://, flows://{{id}}, rules://, proxy://status and audit://recent",
                    request.uri
                ),
                None,
            ))
        }
    }

    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<(), rmcp::ErrorData> {
        // Subscriptions are not tracked: the push loop broadcasts to whoever is connected, and this
        // server has no per-subscriber routing to switch off. Accepting the call keeps a well-behaved
        // client from failing when it is done, which is what the protocol expects. Tracking them
        // would mean buffering per subscriber, which this server deliberately does not do.
        let _ = request.uri;
        Ok(())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools::tool_list()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        use serde_json::Value;
        let args = request
            .arguments
            .map(Value::Object)
            .unwrap_or(Value::Object(Default::default()));
        let outcome = tools::dispatch_idempotent(&self.ctx, &request.name, args)
            .await
            .map_err(|e| {
                let msg = e.to_string();
                match &e {
                    ToolError::NotFound(_) => {
                        ErrorData::new(ErrorCode::METHOD_NOT_FOUND, msg, None)
                    }
                    ToolError::InvalidArgument(_) => {
                        ErrorData::new(ErrorCode::INVALID_REQUEST, msg, None)
                    }
                    // Carries the stable code in `data` so a client can branch on the cause
                    // (`proxy_not_running`, `start_failed`, …) without parsing the message.
                    ToolError::Unavailable { code, .. } => ErrorData::new(
                        ErrorCode::INTERNAL_ERROR,
                        msg,
                        Some(serde_json::json!({
                            "code": code,
                            "retryable": matches!(*code, "proxy_not_running"),
                        })),
                    ),
                    ToolError::Internal(_) => ErrorData::new(ErrorCode::INTERNAL_ERROR, msg, None),
                }
            })?;

        // Both halves are sent: `structuredContent` for agents that read typed fields, and the
        // serialized JSON as text for clients that predate it (the MCP spec asks for exactly this).
        let mut result = CallToolResult::success(vec![Content::text(outcome.text)]);
        result.structured_content = Some(outcome.structured);
        Ok(result)
    }

    async fn on_initialized(&self, _ctx: NotificationContext<RoleServer>) {
        tracing::info!("relay-core-probe: MCP client connected");
    }
}

#[cfg(test)]
mod subscription_tests {
    use super::subscribable_uri;

    /// The subscription surface must match what the push loop actually notifies. Declaring the
    /// capability while refusing the URIs it pushes would leave a client unable to receive the
    /// updates this server sends it.
    #[test]
    fn the_uris_that_are_pushed_are_the_uris_that_can_be_subscribed_to() {
        for uri in [
            "flows://",
            "flows://00000000-0000-0000-0000-000000000001",
            "rules://",
            "proxy://status",
            "audit://recent",
        ] {
            assert!(
                subscribable_uri(uri),
                "{uri} is pushed and must be subscribable"
            );
        }
    }

    /// A subscription that can never produce an update must be refused, not accepted: accepting it
    /// tells the client to wait for something that will not arrive.
    #[test]
    fn an_unknown_uri_is_refused() {
        for uri in [
            "ca://install",
            "api://rules",
            "api://script",
            "flows:",
            "http://example.com",
            "",
        ] {
            assert!(
                !subscribable_uri(uri),
                "{uri} is not pushed and must not be accepted"
            );
        }
    }
}
