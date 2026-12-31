//! Internal Deno/V8 scripting engine for [relay-core](https://crates.io/crates/relay-core).
//! Provides the `ScriptInterceptor` that implements runtime script modification of traffic.
//!
//! **This is a feature backend for `relay-core`.** Enable with `relay-core = { features = ["script"] }`.

pub mod deno_engine;
pub mod engine_trait;
pub mod streams;

pub use deno_engine::ScriptFetchConfig;

use crate::deno_engine::DenoScriptEngine;
use crate::engine_trait::ScriptEngineTrait;
use async_trait::async_trait;
use relay_core_api::flow::{Flow, WebSocketMessage};
use relay_core_lib::interceptor::{
    BoxError, HttpBody, InterceptionResult, Interceptor, RequestAction, ResponseAction,
    WebSocketMessageAction,
};
use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;
use tokio::sync::RwLock;

/// S4: Per-hook script execution metrics exposed via Prometheus/text.
pub struct ScriptMetrics {
    pub on_request_headers_duration_us: AtomicU64,
    pub on_request_headers_invocations: AtomicU64,
    pub on_request_headers_errors: AtomicU64,

    pub on_request_duration_us: AtomicU64,
    pub on_request_invocations: AtomicU64,
    pub on_request_errors: AtomicU64,

    pub on_response_headers_duration_us: AtomicU64,
    pub on_response_headers_invocations: AtomicU64,
    pub on_response_headers_errors: AtomicU64,

    pub on_response_duration_us: AtomicU64,
    pub on_response_invocations: AtomicU64,
    pub on_response_errors: AtomicU64,

    pub on_websocket_message_duration_us: AtomicU64,
    pub on_websocket_message_invocations: AtomicU64,
    pub on_websocket_message_errors: AtomicU64,
}

impl Default for ScriptMetrics {
    fn default() -> Self {
        Self {
            on_request_headers_duration_us: AtomicU64::new(0),
            on_request_headers_invocations: AtomicU64::new(0),
            on_request_headers_errors: AtomicU64::new(0),
            on_request_duration_us: AtomicU64::new(0),
            on_request_invocations: AtomicU64::new(0),
            on_request_errors: AtomicU64::new(0),
            on_response_headers_duration_us: AtomicU64::new(0),
            on_response_headers_invocations: AtomicU64::new(0),
            on_response_headers_errors: AtomicU64::new(0),
            on_response_duration_us: AtomicU64::new(0),
            on_response_invocations: AtomicU64::new(0),
            on_response_errors: AtomicU64::new(0),
            on_websocket_message_duration_us: AtomicU64::new(0),
            on_websocket_message_invocations: AtomicU64::new(0),
            on_websocket_message_errors: AtomicU64::new(0),
        }
    }
}

impl ScriptMetrics {
    pub fn prometheus_lines(&self) -> String {
        let mut out = String::new();
        macro_rules! push_metric {
            ($name:expr, $dur:expr, $inv:expr, $err:expr) => {
                out.push_str(&format!(
                    "relay_core_script_hook_duration_us{{hook=\"{}\"}} {}\n",
                    $name,
                    $dur.load(Ordering::Relaxed)
                ));
                out.push_str(&format!(
                    "relay_core_script_hook_invocations_total{{hook=\"{}\"}} {}\n",
                    $name,
                    $inv.load(Ordering::Relaxed)
                ));
                out.push_str(&format!(
                    "relay_core_script_hook_errors_total{{hook=\"{}\"}} {}\n",
                    $name,
                    $err.load(Ordering::Relaxed)
                ));
            };
        }
        push_metric!(
            "onRequestHeaders",
            &self.on_request_headers_duration_us,
            &self.on_request_headers_invocations,
            &self.on_request_headers_errors
        );
        push_metric!(
            "onRequest",
            &self.on_request_duration_us,
            &self.on_request_invocations,
            &self.on_request_errors
        );
        push_metric!(
            "onResponseHeaders",
            &self.on_response_headers_duration_us,
            &self.on_response_headers_invocations,
            &self.on_response_headers_errors
        );
        push_metric!(
            "onResponse",
            &self.on_response_duration_us,
            &self.on_response_invocations,
            &self.on_response_errors
        );
        push_metric!(
            "onWebSocketMessage",
            &self.on_websocket_message_duration_us,
            &self.on_websocket_message_invocations,
            &self.on_websocket_message_errors
        );
        out.push_str(&format!(
            "relay_core_script_env_access_total {}\n",
            deno_engine::get_script_env_access_total()
        ));
        out.push_str(&format!(
            "relay_core_script_fetch_total {}\n",
            deno_engine::get_script_fetch_total()
        ));
        out.push_str(&format!(
            "relay_core_script_fetch_rejected_total {}\n",
            deno_engine::get_script_fetch_rejected_total()
        ));
        out
    }
}

pub struct ScriptInterceptor {
    engines: Vec<RwLock<Option<Box<dyn ScriptEngineTrait>>>>,
    has_script: AtomicBool,
    unavailable_reason: Option<String>,
    pub metrics: ScriptMetrics,
    env_allow: RwLock<HashSet<String>>,
    fetch_config: RwLock<deno_engine::ScriptFetchConfig>,
}

impl ScriptInterceptor {
    pub async fn new() -> Result<Self, BoxError> {
        Self::new_with_env(HashSet::new()).await
    }

    /// Construct a degraded interceptor when V8 / script engine initialization fails.
    ///
    /// Keeps the host daemon alive and forwarding traffic while reporting a structured error
    /// whenever a caller attempts to load a script.
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            engines: Vec::new(),
            has_script: AtomicBool::new(false),
            unavailable_reason: Some(reason.into()),
            metrics: ScriptMetrics::default(),
            env_allow: RwLock::new(HashSet::new()),
            fetch_config: RwLock::new(deno_engine::ScriptFetchConfig::default()),
        }
    }

    /// Returns the reason the script engine is unavailable, if running in degraded mode.
    pub fn unavailable_reason(&self) -> Option<&str> {
        self.unavailable_reason.as_deref()
    }

    pub async fn new_with_env(env_allow: HashSet<String>) -> Result<Self, BoxError> {
        Self::new_with_env_and_fetch(env_allow, deno_engine::ScriptFetchConfig::default()).await
    }

    pub async fn new_with_env_and_fetch(
        env_allow: HashSet<String>,
        fetch_config: deno_engine::ScriptFetchConfig,
    ) -> Result<Self, BoxError> {
        let pool_size = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let mut engines = Vec::with_capacity(pool_size);
        // V8 isolates are created lazily on `load_script`: hosts that never load a script
        // pay neither V8 startup/RSS cost nor background thread teardown races.
        for _ in 0..pool_size {
            engines.push(RwLock::new(None));
        }

        Ok(Self {
            engines,
            has_script: AtomicBool::new(false),
            unavailable_reason: None,
            metrics: ScriptMetrics::default(),
            env_allow: RwLock::new(env_allow),
            fetch_config: RwLock::new(fetch_config),
        })
    }

    pub async fn set_env_allow(&self, env_allow: HashSet<String>) {
        let mut guard = self.env_allow.write().await;
        *guard = env_allow;
    }

    /// Enable or disable `relay.fetch` and replace its host allowlist, keeping everything else.
    ///
    /// Narrower than [`Self::set_fetch_config`] on purpose: a host should not have to know
    /// `max_concurrency`, `timeout_ms` or — critically — `proxy_listen_port`, which is what stops a
    /// script from fetching back through the proxy itself. Passing a whole config from a host would
    /// silently reset that guard.
    ///
    /// **Call this before [`Self::load_script`].** Engines take a snapshot of this configuration when
    /// they are built, so changing it afterwards has no effect until the next script load — the same
    /// ordering requirement `set_env_allow` has. A host that sets it later gets a silent no-op rather
    /// than an error, which is why the order is stated here.
    pub async fn set_fetch_allow(&self, enabled: bool, allow_hosts: HashSet<String>) {
        let mut config = {
            let guard = self.fetch_config.read().await;
            guard.clone()
        };
        config.enabled = enabled;
        config.allow_hosts = allow_hosts;
        self.set_fetch_config(config).await;
    }

    pub async fn set_fetch_config(&self, config: deno_engine::ScriptFetchConfig) {
        let mut guard = self.fetch_config.write().await;
        *guard = config;
    }

    pub async fn load_script(&self, script: &str) -> Result<(), BoxError> {
        if let Some(reason) = &self.unavailable_reason {
            return Err(format!("script engine unavailable: {reason}").into());
        }
        // Load script into ALL engines to keep them consistent.
        let pool_size = self.engines.len();
        let mut new_engines = Vec::with_capacity(pool_size);

        let env = self.env_allow.read().await.clone();
        let fc = self.fetch_config.read().await.clone();
        for _ in 0..pool_size {
            let mut engine = DenoScriptEngine::new_with_fetch(env.clone(), fc.clone());
            engine.load_script(script).await?;
            new_engines.push(Box::new(engine) as Box<dyn ScriptEngineTrait>);
        }

        // We acquire write locks only for the swap.
        // The new engines are already prepared, so the critical section is very short.
        let mut new_engines_iter = new_engines.into_iter();
        for engine_lock in &self.engines {
            if let Some(new_engine) = new_engines_iter.next() {
                let mut guard = engine_lock.write().await;
                *guard = Some(new_engine);
            }
        }
        self.has_script.store(true, Ordering::Release);

        Ok(())
    }

    fn get_engine_index(&self) -> usize {
        // Optimization: Allow task-local override for engine index (e.g. for testing or specific routing)
        if let Ok(index) = relay_core_lib::interceptor::ENGINE_INDEX.try_with(|i| *i) {
            return index % self.engines.len();
        }

        let thread_id = std::thread::current().id();
        let mut hasher = DefaultHasher::new();
        thread_id.hash(&mut hasher);
        (hasher.finish() as usize) % self.engines.len()
    }
}

fn script_error_tags(flow: &Flow) -> usize {
    flow.tags
        .iter()
        .filter(|tag| tag.as_str() == "script-error")
        .count()
}

#[async_trait]
impl Interceptor for ScriptInterceptor {
    async fn on_request_headers(&self, flow: &mut Flow) -> InterceptionResult {
        if !self.has_script.load(Ordering::Acquire) {
            return InterceptionResult::Continue;
        }
        let start = Instant::now();
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return InterceptionResult::Continue;
        };

        let result = match engine.on_request_headers(flow).await {
            Ok(Some(modified_flow)) => {
                *flow = modified_flow;
                InterceptionResult::ModifiedRequest(match &flow.layer {
                    relay_core_api::flow::Layer::Http(h) => h.request.clone(),
                    relay_core_api::flow::Layer::WebSocket(w) => w.handshake_request.clone(),
                    _ => {
                        self.metrics
                            .on_request_headers_errors
                            .fetch_add(1, Ordering::Relaxed);
                        return InterceptionResult::Continue;
                    }
                })
            }
            Ok(None) => InterceptionResult::Continue,
            Err(e) => {
                tracing::error!("Script execution error (on_request_headers): {}", e);
                flow.tags.push("script-error".to_string());
                if let relay_core_api::flow::Layer::Http(http) = &mut flow.layer {
                    http.error = Some(format!("Script Error: {}", e));
                }
                self.metrics
                    .on_request_headers_errors
                    .fetch_add(1, Ordering::Relaxed);
                InterceptionResult::Continue
            }
        };
        let dur_us = start.elapsed().as_micros() as u64;
        self.metrics
            .on_request_headers_duration_us
            .fetch_add(dur_us, Ordering::Relaxed);
        self.metrics
            .on_request_headers_invocations
            .fetch_add(1, Ordering::Relaxed);

        // After the script returns: a returned flow is deserialized and drops in-process meta.
        // Declaring here is what makes the proxy buffer and decode the response before
        // onResponseHeaders / onResponse, including under body_observation = prefixed.
        if engine.has_response_rewrite_hook().await.unwrap_or(false) {
            relay_core_lib::rule::stage_guard::request_response_body(flow, usize::MAX);
        }
        result
    }

    async fn on_request(&self, flow: &mut Flow, body: HttpBody) -> Result<RequestAction, BoxError> {
        if !self.has_script.load(Ordering::Acquire) {
            return Ok(RequestAction::Continue(body));
        }
        let start = Instant::now();
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return Ok(RequestAction::Continue(body));
        };

        let errors_before = script_error_tags(flow);
        match engine.on_request(flow, body).await {
            Ok(action) => {
                let dur_us = start.elapsed().as_micros() as u64;
                self.metrics
                    .on_request_duration_us
                    .fetch_add(dur_us, Ordering::Relaxed);
                self.metrics
                    .on_request_invocations
                    .fetch_add(1, Ordering::Relaxed);
                if script_error_tags(flow) > errors_before {
                    self.metrics
                        .on_request_errors
                        .fetch_add(1, Ordering::Relaxed);
                }
                Ok(action)
            }
            Err(e) => {
                self.metrics
                    .on_request_errors
                    .fetch_add(1, Ordering::Relaxed);
                Err(e)
            }
        }
    }

    async fn on_response_headers(&self, flow: &mut Flow) -> InterceptionResult {
        if !self.has_script.load(Ordering::Acquire) {
            return InterceptionResult::Continue;
        }
        let start = Instant::now();
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return InterceptionResult::Continue;
        };

        let result = match engine.on_response_headers(flow).await {
            Ok(Some(modified_flow)) => {
                // Header edits stay on the flow. Continue lets the proxy stream the upstream
                // body; ModifiedResponse would finish the exchange with whatever body is
                // already on the flow, which at this stage is usually empty.
                *flow = modified_flow;
                InterceptionResult::Continue
            }
            Ok(None) => InterceptionResult::Continue,
            Err(e) => {
                tracing::error!("Script execution error (on_response_headers): {}", e);
                flow.tags.push("script-error".to_string());
                if let relay_core_api::flow::Layer::Http(http) = &mut flow.layer {
                    http.error = Some(format!("Script Error: {}", e));
                }
                self.metrics
                    .on_response_headers_errors
                    .fetch_add(1, Ordering::Relaxed);
                InterceptionResult::Continue
            }
        };
        let dur_us = start.elapsed().as_micros() as u64;
        self.metrics
            .on_response_headers_duration_us
            .fetch_add(dur_us, Ordering::Relaxed);
        self.metrics
            .on_response_headers_invocations
            .fetch_add(1, Ordering::Relaxed);
        result
    }

    async fn on_response(
        &self,
        flow: &mut Flow,
        body: HttpBody,
    ) -> Result<ResponseAction, BoxError> {
        if !self.has_script.load(Ordering::Acquire) {
            return Ok(ResponseAction::Continue(body));
        }
        let start = Instant::now();
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return Ok(ResponseAction::Continue(body));
        };

        let errors_before = script_error_tags(flow);
        match engine.on_response(flow, body).await {
            Ok(action) => {
                let dur_us = start.elapsed().as_micros() as u64;
                self.metrics
                    .on_response_duration_us
                    .fetch_add(dur_us, Ordering::Relaxed);
                self.metrics
                    .on_response_invocations
                    .fetch_add(1, Ordering::Relaxed);
                if script_error_tags(flow) > errors_before {
                    self.metrics
                        .on_response_errors
                        .fetch_add(1, Ordering::Relaxed);
                }
                Ok(action)
            }
            Err(e) => {
                self.metrics
                    .on_response_errors
                    .fetch_add(1, Ordering::Relaxed);
                Err(e)
            }
        }
    }

    async fn on_websocket_message(
        &self,
        flow: &mut Flow,
        mut message: WebSocketMessage,
    ) -> Result<WebSocketMessageAction, BoxError> {
        if !self.has_script.load(Ordering::Acquire) {
            return Ok(WebSocketMessageAction::Continue(message));
        }
        let start = Instant::now();
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return Ok(WebSocketMessageAction::Continue(message));
        };

        match engine.on_websocket_message(flow, &mut message).await {
            Ok(action) => {
                let dur_us = start.elapsed().as_micros() as u64;
                self.metrics
                    .on_websocket_message_duration_us
                    .fetch_add(dur_us, Ordering::Relaxed);
                self.metrics
                    .on_websocket_message_invocations
                    .fetch_add(1, Ordering::Relaxed);
                Ok(action)
            }
            Err(e) => {
                tracing::error!("Script execution error (on_websocket_message): {}", e);
                flow.tags.push("script-error".to_string());
                self.metrics
                    .on_websocket_message_errors
                    .fetch_add(1, Ordering::Relaxed);
                Ok(WebSocketMessageAction::Continue(message))
            }
        }
    }

    async fn on_connect(
        &self,
        conn: &relay_core_lib::interceptor::ConnectionInfo,
    ) -> relay_core_lib::interceptor::ConnectAction {
        if !self.has_script.load(Ordering::Acquire) {
            return relay_core_lib::interceptor::ConnectAction::Allow;
        }
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return relay_core_lib::interceptor::ConnectAction::Allow;
        };

        match engine.on_connect(conn).await {
            Ok(action) => action,
            Err(e) => {
                tracing::warn!("onConnect script error: {}", e);
                relay_core_lib::interceptor::ConnectAction::Allow
            }
        }
    }

    async fn on_disconnect(
        &self,
        conn: &relay_core_lib::interceptor::ConnectionInfo,
        stats: &relay_core_lib::interceptor::ConnectionStats,
    ) {
        if !self.has_script.load(Ordering::Acquire) {
            return;
        }
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return;
        };

        if let Err(e) = engine.on_disconnect(conn, stats).await {
            tracing::warn!("onDisconnect script error: {}", e);
        }
    }

    async fn on_websocket_start(&self, flow: &mut Flow) {
        if !self.has_script.load(Ordering::Acquire) {
            return;
        }
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return;
        };

        if let Err(e) = engine.on_websocket_start(flow).await {
            tracing::warn!("onWebSocketStart script error: {}", e);
        }
    }

    async fn on_websocket_end(&self, flow: &mut Flow, close_code: u16, close_reason: &str) {
        if !self.has_script.load(Ordering::Acquire) {
            return;
        }
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return;
        };

        if let Err(e) = engine
            .on_websocket_end(flow, close_code, close_reason)
            .await
        {
            tracing::warn!("onWebSocketEnd script error: {}", e);
        }
    }

    async fn on_websocket_error(&self, flow: &mut Flow, error: &str) {
        if !self.has_script.load(Ordering::Acquire) {
            return;
        }
        let index = self.get_engine_index();
        let engine_lock = &self.engines[index];
        let engine_guard = engine_lock.read().await;
        let Some(engine) = engine_guard.as_ref() else {
            return;
        };

        if let Err(e) = engine.on_websocket_error(flow, error).await {
            tracing::warn!("onWebSocketError script error: {}", e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use chrono::Utc;
    use http_body_util::{BodyExt, Empty};
    use relay_core_api::flow::{
        BodyData, Direction, Flow, HttpLayer, HttpRequest, Layer, NetworkInfo, TransportProtocol,
        WebSocketMessage,
    };
    use relay_core_lib::interceptor::{ConnectAction, ConnectionInfo, ConnectionStats};
    use std::collections::HashMap;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use url::Url;
    use uuid::Uuid;

    fn create_test_flow() -> Flow {
        Flow {
            id: Uuid::new_v4(),
            start_time: Utc::now(),
            end_time: None,
            close_reason: None,
            network: NetworkInfo {
                client_ip: "127.0.0.1".to_string(),
                client_port: 12345,
                server_ip: "1.1.1.1".to_string(),
                server_port: 80,
                server_host: None,
                protocol: TransportProtocol::TCP,
                tls: false,
                tls_version: None,
                sni: None,
                alpn: None,
            },
            layer: Layer::Http(HttpLayer {
                request: HttpRequest {
                    method: "GET".to_string(),
                    url: Url::parse("http://example.com").unwrap(),
                    version: "HTTP/1.1".to_string(),
                    headers: vec![],
                    cookies: vec![],
                    query: vec![],
                    body: None,
                    trailers: Vec::new(),
                },
                response: None,
                error: None,
            }),
            tags: vec![],
            meta: HashMap::new(),
            resilience_trace: None,
            rule_variables: std::collections::HashMap::new(),
            matched_rules: vec![],
            connection_id: None,
            parent_flow_id: None,
            protocol_stack: vec![],
        }
    }

    #[tokio::test]
    async fn test_script_error_propagation() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onRequestHeaders = (flow) => {
                throw new Error("Test Error 123");
            };
        "#;
        interceptor.load_script(script).await.unwrap();

        let mut flow = create_test_flow();

        let result = interceptor.on_request_headers(&mut flow).await;

        match result {
            InterceptionResult::Continue => {}
            _ => panic!("Expected Continue"),
        }

        assert!(flow.tags.contains(&"script-error".to_string()));

        if let Layer::Http(http) = &flow.layer {
            assert!(http.error.is_some());
            let err = http.error.as_ref().unwrap();
            assert!(err.contains("Test Error 123"));
        } else {
            panic!("Expected Http layer");
        }
    }

    #[tokio::test]
    async fn test_script_api_relay_body() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onRequest = (body, flow) => {
                if (!(body instanceof RelayBody)) {
                    throw new Error("First argument is not RelayBody");
                }
                // We return nothing (undefined), which means "continue with original body"
                // But we successfully verified the type.
            };
        "#;
        interceptor.load_script(script).await.unwrap();

        let mut flow = create_test_flow();
        let body = Empty::<Bytes>::new()
            .map_err(|_| -> BoxError { unreachable!() })
            .boxed();

        let result = interceptor.on_request(&mut flow, body).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_load_script_failure_does_not_replace_existing_engines() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let good_script = r#"
            globalThis.onRequestHeaders = (_context, flow) => {
                if (flow.layer.type === "Http") {
                    flow.layer.data.request.headers.push(["X-Good-Script", "1"]);
                }
                return flow;
            };
        "#;
        interceptor
            .load_script(good_script)
            .await
            .expect("good script should load");

        let bad_script = "globalThis.onRequestHeaders = () => { invalid javascript !!!";
        let bad = interceptor.load_script(bad_script).await;
        assert!(bad.is_err(), "bad script should be rejected");

        let mut flow = create_test_flow();
        let result = interceptor.on_request_headers(&mut flow).await;
        assert!(
            matches!(result, InterceptionResult::ModifiedRequest(_)),
            "existing good script should still be active after failed reload"
        );
        if let Layer::Http(http) = &flow.layer {
            assert!(
                http.request
                    .headers
                    .iter()
                    .any(|(k, v)| k == "X-Good-Script" && v == "1")
            );
        } else {
            panic!("Expected Http layer");
        }
    }

    #[tokio::test]
    async fn test_websocket_script_error_falls_back_continue_and_tags_flow() {
        let interceptor = ScriptInterceptor::new().await.unwrap();
        let script = r#"
            globalThis.onWebSocketMessage = function(_context, _flow, _message) {
                throw new Error("ws explode");
            };
        "#;
        interceptor
            .load_script(script)
            .await
            .expect("script should load");

        let mut flow = create_test_flow();
        let msg = WebSocketMessage {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            direction: Direction::ClientToServer,
            content: BodyData {
                encoding: "utf-8".to_string(),
                content: "hello".to_string(),
                size: 5,
                grpc: None,
            },
            opcode: "Text".to_string(),
        };

        let result = interceptor
            .on_websocket_message(&mut flow, msg.clone())
            .await
            .expect("websocket interception should not return hard error");
        match result {
            WebSocketMessageAction::Continue(forwarded) => {
                assert_eq!(forwarded.content.content, "hello");
            }
            other => panic!("expected Continue fallback, got {:?}", other),
        }
        assert!(
            flow.tags.iter().any(|t| t == "script-error"),
            "script error should be tagged for observability"
        );
    }

    #[tokio::test]
    async fn a_websocket_script_error_does_not_stick_to_the_next_flow() {
        let interceptor = ScriptInterceptor::new().await.unwrap();
        let throwing = r#"
            globalThis.onWebSocketMessage = function(_context, _flow, message) {
                if (message.content.content === "boom") throw new Error("ws explode");
                return message;
            };
        "#;
        interceptor
            .load_script(throwing)
            .await
            .expect("throwing script should load");

        let mut failed = create_test_flow();
        interceptor
            .on_websocket_message(&mut failed, ws_message("boom"))
            .await
            .expect("a thrown hook is contained");
        assert!(
            failed.tags.iter().any(|tag| tag == "script-error"),
            "the flow whose hook threw is tagged"
        );

        let mut next = create_test_flow();
        let forwarded = interceptor
            .on_websocket_message(&mut next, ws_message("ok"))
            .await
            .expect("the isolate still accepts the next flow");
        assert!(
            next.tags.iter().all(|tag| tag != "script-error"),
            "a later flow is not tagged for an earlier throw"
        );
        match forwarded {
            WebSocketMessageAction::Continue(message) => {
                assert_eq!(message.content.content, "ok");
            }
            other => panic!("expected the message to pass through, got {other:?}"),
        }

        interceptor
            .load_script(
                "globalThis.onWebSocketMessage = function(_context, _flow, message) { return message; };",
            )
            .await
            .expect("a replacement script should load without restarting");
        let mut reloaded = create_test_flow();
        interceptor
            .on_websocket_message(&mut reloaded, ws_message("boom"))
            .await
            .expect("the replacement hook runs");
        assert!(
            reloaded.tags.iter().all(|tag| tag != "script-error"),
            "loading a new script clears the throwing hook"
        );
    }

    fn ws_message(content: &str) -> WebSocketMessage {
        WebSocketMessage {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            direction: Direction::ClientToServer,
            content: BodyData {
                encoding: "utf-8".to_string(),
                content: content.to_string(),
                size: content.len() as u64,
                grpc: None,
            },
            opcode: "Text".to_string(),
        }
    }

    fn sample_connection_info() -> ConnectionInfo {
        ConnectionInfo {
            id: Uuid::new_v4(),
            client_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 54321),
            server_addr: Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                443,
            )),
            tls_sni: Some("example.com".to_string()),
        }
    }

    fn sample_connection_stats() -> ConnectionStats {
        ConnectionStats {
            duration_ms: 1234,
            bytes_sent: 5000,
            bytes_received: 12000,
            flows_count: 3,
        }
    }

    #[tokio::test]
    async fn test_on_connect_drop_rejects_connection() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onConnect = function(context, conn) {
                if (conn.tls_sni === "example.com") {
                    return { drop: true, reason: "sni blocked" };
                }
                return {};
            }
        "#;
        interceptor.load_script(script).await.unwrap();

        let conn = sample_connection_info();
        let action = interceptor.on_connect(&conn).await;
        assert!(
            matches!(action, ConnectAction::Drop { ref reason } if reason == "sni blocked"),
            "onConnect should drop connection for blocked SNI, got {:?}",
            action
        );
    }

    #[tokio::test]
    async fn test_on_connect_allow_no_drop() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onConnect = function(context, conn) {
                return {};
            }
        "#;
        interceptor.load_script(script).await.unwrap();

        let conn = sample_connection_info();
        let action = interceptor.on_connect(&conn).await;
        assert!(
            matches!(action, ConnectAction::Allow),
            "onConnect should allow connection by default"
        );
    }

    #[tokio::test]
    async fn test_on_connect_no_handler_defaults_allow() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        // No onConnect defined in script
        let script = r#"
            globalThis.onRequestHeaders = function(context, flow) { return flow; }
        "#;
        interceptor.load_script(script).await.unwrap();

        let conn = sample_connection_info();
        let action = interceptor.on_connect(&conn).await;
        assert!(
            matches!(action, ConnectAction::Allow),
            "missing onConnect should default to Allow"
        );
    }

    #[tokio::test]
    async fn test_on_disconnect_fires() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onDisconnect = function(context, conn, stats) {
                // Verify stats fields are accessible in script
                if (typeof stats.duration_ms !== "number") throw new Error("missing duration_ms");
                if (typeof conn.client_addr !== "string") throw new Error("missing client_addr");
            }
        "#;
        interceptor.load_script(script).await.unwrap();

        let conn = sample_connection_info();
        let stats = sample_connection_stats();
        // on_disconnect is fire-and-forget; verify it does not panic
        interceptor.on_disconnect(&conn, &stats).await;
    }

    #[tokio::test]
    async fn test_on_websocket_start_fires() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onWebSocketStart = function(context, flow) {
                if (flow.layer.type === "Http") {
                    flow.layer.data.request.headers.push(["X-WS-Start", "1"]);
                }
                return flow;
            }
        "#;
        interceptor.load_script(script).await.unwrap();

        let mut flow = create_test_flow();
        interceptor.on_websocket_start(&mut flow).await;

        if let Layer::Http(http) = &flow.layer {
            assert!(
                http.request
                    .headers
                    .iter()
                    .any(|(k, v)| k == "X-WS-Start" && v == "1"),
                "onWebSocketStart should inject header"
            );
        }
    }

    #[tokio::test]
    async fn test_on_websocket_end_fires() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onWebSocketEnd = function(context, flow, closeCode, closeReason) {
                flow.tags.push("ws-ended:" + closeCode);
                return flow;
            }
        "#;
        interceptor.load_script(script).await.unwrap();

        let mut flow = create_test_flow();
        interceptor
            .on_websocket_end(&mut flow, 1000, "Normal Closure")
            .await;

        assert!(
            flow.tags.iter().any(|t| t == "ws-ended:1000"),
            "onWebSocketEnd should tag flow with close code"
        );
    }

    #[tokio::test]
    async fn test_on_websocket_error_fires() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onWebSocketError = function(context, flow, error) {
                flow.tags.push("ws-error");
                return flow;
            }
        "#;
        interceptor.load_script(script).await.unwrap();

        let mut flow = create_test_flow();
        interceptor
            .on_websocket_error(&mut flow, "connection reset")
            .await;

        assert!(
            flow.tags.iter().any(|t| t == "ws-error"),
            "onWebSocketError should tag flow"
        );
    }

    #[tokio::test]
    async fn test_on_connect_error_falls_back_allow() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onConnect = function(context, conn) {
                throw new Error("connect handler crash");
            }
        "#;
        interceptor.load_script(script).await.unwrap();

        let conn = sample_connection_info();
        let action = interceptor.on_connect(&conn).await;
        assert!(
            matches!(action, ConnectAction::Allow),
            "onConnect handler crash should fall back to Allow"
        );
    }

    #[tokio::test]
    async fn test_ws_lifecycle_normal_sequence() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onWebSocketStart = function(context, flow) {
                flow.tags.push("ws-life:start");
                return flow;
            }
            globalThis.onWebSocketMessage = function(context, flow, message) {
                message.content.content += " [mod]";
                return message;
            }
            globalThis.onWebSocketEnd = function(context, flow, closeCode, closeReason) {
                flow.tags.push("ws-life:end:" + closeCode);
                return flow;
            }
        "#;
        interceptor.load_script(script).await.unwrap();

        let mut flow = create_test_flow();

        // Normal sequence: start → message → end
        interceptor.on_websocket_start(&mut flow).await;
        assert!(flow.tags.iter().any(|t| t == "ws-life:start"));

        let msg = WebSocketMessage {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            direction: Direction::ClientToServer,
            content: BodyData {
                encoding: "utf-8".to_string(),
                content: "hello".to_string(),
                size: 5,
                grpc: None,
            },
            opcode: "Text".to_string(),
        };
        let result = interceptor
            .on_websocket_message(&mut flow, msg)
            .await
            .expect("ws message interception ok");
        match result {
            WebSocketMessageAction::Continue(forwarded) => {
                assert!(forwarded.content.content.contains("[mod]"));
            }
            other => panic!("expected Continue, got {:?}", other),
        }

        interceptor.on_websocket_end(&mut flow, 1000, "done").await;
        assert!(flow.tags.iter().any(|t| t == "ws-life:end:1000"));
    }

    #[tokio::test]
    async fn test_ws_lifecycle_error_sequence() {
        let interceptor = ScriptInterceptor::new().await.unwrap();

        let script = r#"
            globalThis.onWebSocketError = function(context, flow, error) {
                flow.tags.push("ws-life:error");
                return flow;
            }
        "#;
        interceptor.load_script(script).await.unwrap();

        let mut flow = create_test_flow();

        // Error sequence: onWebSocketError fires
        interceptor
            .on_websocket_error(&mut flow, "peer reset")
            .await;
        assert!(flow.tags.iter().any(|t| t == "ws-life:error"));
    }

    #[tokio::test]
    async fn unloaded_interceptor_starts_without_engines_and_passes_through() {
        let interceptor = ScriptInterceptor::new().await.unwrap();
        assert!(!interceptor.has_script.load(Ordering::Acquire));
        for slot in &interceptor.engines {
            assert!(
                slot.read().await.is_none(),
                "no V8 isolate should be spawned before load_script"
            );
        }

        let mut flow = create_test_flow();
        assert!(matches!(
            interceptor.on_request_headers(&mut flow).await,
            InterceptionResult::Continue
        ));
        assert!(matches!(
            interceptor.on_connect(&sample_connection_info()).await,
            ConnectAction::Allow
        ));
    }
}
