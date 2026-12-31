//! The main Rust API for embedding RelayCore.
//!
//! Most users should start here. This crate owns the runtime state, proxy lifecycle,
//! intercept rules, policy management, and event streams.
//!
//! > **Note:** The `relay-core` crate name was unavailable on crates.io.
//! > `relay-core-runtime` is the official main package for RelayCore.
//!
//! ```toml
//! [dependencies]
//! relay-core-runtime = "0.1"
//! relay-core-http = "0.1"   # optional REST/SSE adapter
//! ```
//!
//! Common types are re-exported for convenience:
//! ```rust
//! use relay_core_runtime::CoreState;
//! use relay_core_runtime::flow::Flow;
//! use relay_core_runtime::policy::ProxyPolicy;
//! use relay_core_runtime::audit::AuditActor;
//! ```

use relay_core_api::event::FlowEvent;
use relay_core_api::flow::FlowUpdate;
use relay_core_api::policy::{ProxyPolicy, RedactionPolicy};
#[cfg(feature = "script")]
use relay_core_script::ScriptInterceptor;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, mpsc, watch};

use crate::audit::{AuditActor, AuditEvent, AuditEventKind, AuditOutcome};
use crate::lifecycle::LifecycleManager;
use crate::state::retention::storage_retention;
use relay_core_storage::store::Store;

pub mod actors;
pub mod audit;
pub mod interceptors;
pub mod lifecycle;
mod log_format;
pub mod modification;
pub mod paths;
pub mod rule;
pub mod services;
mod state;

pub(crate) use state::events::{redact_flow, redact_flow_summary};

// ── Re-exports for user convenience ──
// Users can do `use relay_core_runtime::flow::Flow;` without knowing relay_core_api exists.
pub use paths::CaPaths;
pub use relay_core_api::{flow, inspector, policy};
pub use relay_core_lib::InterceptionResult;
pub use relay_core_lib::rule as lib_rule;

use actors::flow_store::{FlowStoreActor, FlowStoreMessage};
use actors::intercept_broker::{InterceptBrokerActor, InterceptBrokerMessage};
use actors::rule_store::{RuleStoreActor, RuleStoreMessage};

pub mod rule_engine {
    pub use relay_core_lib::rule_engine::*;
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CoreMetrics {
    pub flows_total: usize,
    pub flows_in_memory: usize,
    pub flows_dropped: usize,
    pub intercepts_pending: usize,
    pub ws_pending_messages: usize,
    pub oldest_intercept_age_ms: Option<u64>,
    pub oldest_ws_message_age_ms: Option<u64>,
    pub rule_exec_errors: usize,
    pub audit_events_total: usize,
    pub audit_events_failed: usize,
    pub flow_events_lagged_total: usize,
    pub audit_events_lagged_total: usize,
    /// O4: Total bodies degraded (budget exceeded)
    pub proxy_body_degraded_total: usize,
    /// O4: Total HTTP requests processed through streaming pipeline
    pub proxy_http_request_total: usize,
    /// O4: Total sandbox rejections
    pub proxy_sandbox_reject_total: usize,
    /// O4: Total invalid status code rejections (strict_http_semantics)
    pub proxy_invalid_status_total: usize,
    /// Requests refused because an upstream's circuit was open. Never attempted, so it must not be
    /// read as an upstream failure count.
    pub proxy_circuit_rejected_total: usize,
    /// Flows the proxy itself dropped, e.g. a WebSocket frame that could not be delivered.
    ///
    /// Distinct from `flows_dropped`, which counts updates lost on the runtime's internal channel:
    /// this one is incremented at ~20 sites inside the proxy, and was previously unreadable — a real
    /// signal with no exporter.
    pub proxy_flows_dropped_total: usize,
    /// O4: Total bodies processed in tap (streaming) mode
    pub proxy_stream_mode_tap_total: usize,
    /// `text/event-stream` responses recognised and parsed (roadmap §7.2).
    pub proxy_sse_streams_total: usize,
    /// Events parsed out of proxied event streams.
    pub proxy_sse_events_total: usize,
    /// Events dropped because one event exceeded the payload budget.
    pub proxy_sse_events_dropped_total: usize,
    /// Event streams that ended in the middle of an event.
    pub proxy_sse_truncated_total: usize,
    /// WebSocket handshakes whose extension offer was stripped (roadmap §7.1).
    pub proxy_ws_extensions_stripped_total: usize,
    /// CONNECT tunnels spliced end-to-end by TLS policy.
    pub proxy_tls_passthrough_total: usize,
    /// CONNECT tunnels refused by TLS policy before any byte was forwarded.
    pub proxy_tls_dropped_total: usize,
    /// O4: Total bodies degraded from tap to pass-through
    pub proxy_stream_mode_degrade_total: usize,
    /// O4: Total bytes transmitted to upstream (client→proxy→server)
    pub proxy_bytes_sent_total: u64,
    /// O4: Total bytes received from upstream (server→proxy→client)
    pub proxy_bytes_recv_total: u64,
}

impl CoreMetrics {
    pub fn to_prometheus_text(&self) -> String {
        let oldest_intercept_age_ms = self.oldest_intercept_age_ms.unwrap_or(0);
        let oldest_ws_message_age_ms = self.oldest_ws_message_age_ms.unwrap_or(0);
        format!(
            "relay_core_flows_total {}\n\
relay_core_flows_in_memory {}\n\
relay_core_flows_dropped_total {}\n\
relay_core_intercepts_pending {}\n\
relay_core_ws_pending_messages {}\n\
relay_core_oldest_intercept_age_ms {}\n\
relay_core_oldest_ws_message_age_ms {}\n\
relay_core_rule_exec_errors_total {}\n\
relay_core_audit_events_total {}\n\
relay_core_audit_events_failed_total {}\n\
relay_core_flow_events_lagged_total {}\n\
relay_core_audit_events_lagged_total {}\n\
relay_core_proxy_body_degraded_total {}\n\
relay_core_proxy_http_request_total {}\n\
relay_core_proxy_sandbox_reject_total {}\n\
relay_core_proxy_invalid_status_total {}\n\
relay_core_proxy_circuit_rejected_total {}\n\
relay_core_proxy_flows_dropped_total {}\n\
relay_core_proxy_stream_mode_tap_total {}\n\
relay_core_proxy_sse_streams_total {}\n\
relay_core_proxy_sse_events_total {}\n\
relay_core_proxy_sse_events_dropped_total {}\n\
relay_core_proxy_sse_truncated_total {}\n\
relay_core_proxy_ws_extensions_stripped_total {}\n\
relay_core_proxy_tls_passthrough_total {}\n\
relay_core_proxy_tls_dropped_total {}\n\
relay_core_proxy_stream_mode_degrade_total {}\n\
relay_core_proxy_bytes_sent_total {}\n\
relay_core_proxy_bytes_recv_total {}\n",
            self.flows_total,
            self.flows_in_memory,
            self.flows_dropped,
            self.intercepts_pending,
            self.ws_pending_messages,
            oldest_intercept_age_ms,
            oldest_ws_message_age_ms,
            self.rule_exec_errors,
            self.audit_events_total,
            self.audit_events_failed,
            self.flow_events_lagged_total,
            self.audit_events_lagged_total,
            self.proxy_body_degraded_total,
            self.proxy_http_request_total,
            self.proxy_sandbox_reject_total,
            self.proxy_invalid_status_total,
            self.proxy_circuit_rejected_total,
            self.proxy_flows_dropped_total,
            self.proxy_stream_mode_tap_total,
            self.proxy_sse_streams_total,
            self.proxy_sse_events_total,
            self.proxy_sse_events_dropped_total,
            self.proxy_sse_truncated_total,
            self.proxy_ws_extensions_stripped_total,
            self.proxy_tls_passthrough_total,
            self.proxy_tls_dropped_total,
            self.proxy_stream_mode_degrade_total,
            self.proxy_bytes_sent_total,
            self.proxy_bytes_recv_total,
        )
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CoreStatusSnapshot {
    pub phase: RuntimeLifecyclePhase,
    pub running: bool,
    pub port: Option<u16>,
    pub uptime: Option<u64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CoreStatusReport {
    pub status: CoreStatusSnapshot,
    pub metrics: CoreMetrics,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct PendingInterceptItem {
    pub key: String,
    pub flow_id: String,
    pub phase: String,
    pub url: String,
    pub method: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CoreInterceptSnapshot {
    pub pending_count: usize,
    pub ws_pending_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<PendingInterceptItem>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct CoreAuditSnapshot {
    pub events: Vec<AuditEvent>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CoreAuditQuery {
    pub since_ms: Option<u64>,
    pub until_ms: Option<u64>,
    pub actor: Option<AuditActor>,
    pub kind: Option<AuditEventKind>,
    pub outcome: Option<AuditOutcome>,
    pub limit: usize,
}

impl Default for CoreAuditQuery {
    fn default() -> Self {
        Self {
            since_ms: None,
            until_ms: None,
            actor: None,
            kind: None,
            outcome: None,
            limit: 50,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeLifecyclePhase {
    Created,
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
}

impl RuntimeLifecyclePhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Stopping)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct RuntimeLifecycle {
    pub phase: RuntimeLifecyclePhase,
    pub port: Option<u16>,
    pub started_at_ms: Option<u64>,
    pub last_error: Option<String>,
}

impl RuntimeLifecycle {
    pub fn created() -> Self {
        Self {
            phase: RuntimeLifecyclePhase::Created,
            port: None,
            started_at_ms: None,
            last_error: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.phase.is_active()
    }

    pub fn uptime_seconds(&self) -> Option<u64> {
        let started_at_ms = self.started_at_ms?;
        let now_ms = now_unix_ms();
        Some(now_ms.saturating_sub(started_at_ms) / 1_000)
    }
}

pub enum ProxySpawnResult {
    Started(tokio::task::JoinHandle<()>),
    AlreadyRunning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyStopResult {
    Stopping,
    NotRunning,
}

impl From<RuntimeLifecycle> for CoreStatusSnapshot {
    fn from(lifecycle: RuntimeLifecycle) -> Self {
        Self {
            running: lifecycle.is_active(),
            uptime: lifecycle.uptime_seconds(),
            port: lifecycle.port,
            last_error: lifecycle.last_error,
            phase: lifecycle.phase,
        }
    }
}

pub struct CoreState {
    flow_store: mpsc::Sender<FlowStoreMessage>,
    intercept_broker: mpsc::Sender<InterceptBrokerMessage>,
    rule_store: mpsc::Sender<RuleStoreMessage>,
    store: Option<Store>,
    #[cfg(feature = "script")]
    pub script_interceptor: Arc<ScriptInterceptor>,
    /// Source of the script that last loaded successfully. A failed reload leaves this in place.
    #[cfg(feature = "script")]
    loaded_script: std::sync::RwLock<Option<String>>,
    pub policy_tx: watch::Sender<ProxyPolicy>,
    /// Redaction view used when persisting, kept in step with `policy_tx`'s redaction section.
    pub(crate) redaction_handle: Arc<std::sync::RwLock<RedactionPolicy>>,
    /// Connection string for the store, kept so retention can prune in the background.
    db_url: Option<String>,
    /// How much history to keep. Seeded from [`ProxyPolicy::default`], so a host that never
    /// touches policy still prunes. An explicit unbounded policy turns pruning into a no-op.
    retention: Arc<std::sync::RwLock<relay_core_storage::RetentionPolicy>>,
    /// The background prune loop is started at most once; later policy edits only update `retention`.
    retention_task_started: AtomicBool,
    pub flows_dropped: Arc<AtomicUsize>,
    audit_events_total: Arc<AtomicUsize>,
    audit_events_failed: Arc<AtomicUsize>,
    flow_events_lagged_total: Arc<AtomicUsize>,
    audit_events_lagged_total: Arc<AtomicUsize>,
    /// 内部广播 channel：Tauri、Probe 等多个消费者均可订阅
    flow_broadcast_tx: broadcast::Sender<FlowUpdate>,
    /// Typed lifecycle transitions (roadmap §4-4). Additive to the snapshot channel above: a
    /// consumer that needs "what just happened" no longer has to diff successive snapshots.
    flow_event_broadcast_tx: broadcast::Sender<FlowEvent>,
    audit_broadcast_tx: broadcast::Sender<AuditEvent>,
    audit_history: Arc<Mutex<VecDeque<AuditEvent>>>,
    lifecycle: LifecycleManager,
    /// Port last written into `capture_exclude` because the proxy was listening there. `0` means
    /// none. Kept so stopping or moving the proxy removes that port and no other entry.
    proxy_exclude_port: AtomicU16,
    /// CA certificate the running proxy is signing with. Replay trusts this file so an HTTPS
    /// replay can complete the MITM handshake. Cleared when the proxy task ends.
    ca_cert_path: std::sync::Mutex<Option<std::path::PathBuf>>,
    /// `.proto` directory compiled for detail reads. Not consulted while forwarding.
    proto_schemas: Mutex<relay_core_lib::protobuf::ProtoSchemaCache>,
    /// Recent per-flow rule evaluations, for readers that ask after the events have gone by.
    rule_traces: Arc<Mutex<crate::services::rule_trace::RuleTraceStore>>,
    /// Additional managed listeners (e.g. reverse proxy listeners coexisting with the primary proxy).
    listeners: Arc<std::sync::Mutex<services::listeners::ListenerRegistry>>,
    /// Active scoped temporary rule transactions with optional TTL auto-rollback.
    rule_transactions: Arc<Mutex<services::rule_tx::RuleTransactionRegistry>>,
}

impl CoreState {
    pub async fn new(db_url: Option<String>) -> Self {
        const AUDIT_HISTORY_LIMIT: usize = 200;

        let store = if let Some(url) = db_url.clone() {
            match Store::connect(&url).await {
                Ok(s) => {
                    if let Err(e) = s.init().await {
                        tracing::error!("Failed to init store: {}", e);
                    }
                    Some(s)
                }
                Err(e) => {
                    tracing::error!("Failed to connect to store: {}", e);
                    None
                }
            }
        } else {
            None
        };

        let (flow_tx, flow_rx) = mpsc::channel(10000);
        // Persistence-time redaction. Seeded from the default policy and updated by
        // `update_policy_from`, which is the single place a policy change is applied.
        let redaction_handle = Arc::new(std::sync::RwLock::new(RedactionPolicy::default()));
        let flow_actor = FlowStoreActor::new(flow_rx, store.clone(), redaction_handle.clone());
        tokio::spawn(flow_actor.run());

        let (intercept_tx, intercept_rx) = mpsc::channel(1000);
        let intercept_actor = InterceptBrokerActor::new(intercept_rx);
        tokio::spawn(intercept_actor.run());

        let (rule_tx, rule_rx) = mpsc::channel(100);
        let rule_actor = RuleStoreActor::new(rule_rx, store.clone());
        tokio::spawn(rule_actor.run());

        let (policy_tx, _) = watch::channel(ProxyPolicy::default());
        let (flow_broadcast_tx, _) = broadcast::channel(1000);
        let (flow_event_broadcast_tx, _) = broadcast::channel(1000);
        let (audit_broadcast_tx, _) = broadcast::channel(256);

        #[cfg(feature = "script")]
        let script_interceptor = ScriptInterceptor::new()
            .await
            .expect("Failed to initialize ScriptInterceptor");
        let state = Self {
            flow_store: flow_tx,
            intercept_broker: intercept_tx,
            rule_store: rule_tx,
            store,
            #[cfg(feature = "script")]
            script_interceptor: Arc::new(script_interceptor),
            #[cfg(feature = "script")]
            loaded_script: std::sync::RwLock::new(None),
            policy_tx,
            redaction_handle,
            db_url,
            retention: Arc::new(std::sync::RwLock::new(storage_retention(
                &ProxyPolicy::default().retention,
            ))),
            retention_task_started: AtomicBool::new(false),
            flows_dropped: Arc::new(AtomicUsize::new(0)),
            audit_events_total: Arc::new(AtomicUsize::new(0)),
            audit_events_failed: Arc::new(AtomicUsize::new(0)),
            flow_events_lagged_total: Arc::new(AtomicUsize::new(0)),
            audit_events_lagged_total: Arc::new(AtomicUsize::new(0)),
            flow_broadcast_tx,
            flow_event_broadcast_tx,
            audit_broadcast_tx,
            audit_history: Arc::new(Mutex::new(VecDeque::with_capacity(AUDIT_HISTORY_LIMIT))),
            lifecycle: LifecycleManager::new(),
            proxy_exclude_port: AtomicU16::new(0),
            ca_cert_path: std::sync::Mutex::new(None),
            proto_schemas: Mutex::new(relay_core_lib::protobuf::ProtoSchemaCache::new()),
            rule_traces: Arc::new(Mutex::new(
                crate::services::rule_trace::RuleTraceStore::default(),
            )),
            listeners: Arc::new(std::sync::Mutex::new(
                services::listeners::ListenerRegistry::default(),
            )),
            rule_transactions: Arc::new(Mutex::new(
                services::rule_tx::RuleTransactionRegistry::default(),
            )),
        };
        state.ensure_retention_task();
        state
    }
}

/// Default port for the REST/SSE HTTP API.
///
/// Shared so a host can exclude its own API from the capture without hard-coding the number.
pub const DEFAULT_HTTP_API_PORT: u16 = 8082;

/// Default port for the CLI control API.
pub const DEFAULT_CONTROL_PORT: u16 = 8081;

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub port: u16,
    pub ca_cert_path: std::path::PathBuf,
    pub ca_key_path: std::path::PathBuf,
    pub transparent: bool,
    pub udp_tproxy_port: Option<u16>,
}

impl ProxyConfig {
    pub fn new(
        port: u16,
        ca_cert_path: std::path::PathBuf,
        ca_key_path: std::path::PathBuf,
    ) -> Self {
        Self {
            port,
            ca_cert_path,
            ca_key_path,
            transparent: false,
            udp_tproxy_port: None,
        }
    }

    pub fn from_app_data_dir(
        app_data_dir: impl Into<std::path::PathBuf>,
        port: u16,
    ) -> Result<Self, String> {
        let app_data_dir = app_data_dir.into();
        if !app_data_dir.exists() {
            std::fs::create_dir_all(&app_data_dir).map_err(|e| e.to_string())?;
        }

        Ok(Self::new(
            port,
            app_data_dir.join("ca_cert.pem"),
            app_data_dir.join("ca_key.pem"),
        ))
    }

    pub fn with_transparent(mut self, transparent: bool) -> Self {
        self.transparent = transparent;
        self
    }

    pub fn with_udp_tproxy_port(mut self, udp_tproxy_port: Option<u16>) -> Self {
        self.udp_tproxy_port = udp_tproxy_port;
        self
    }
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests;
