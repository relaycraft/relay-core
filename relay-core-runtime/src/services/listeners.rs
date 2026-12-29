//! Managed listener registry for multi-listener / reverse-proxy coexistence (roadmap §9 M1-4,
//! decision 0015).
//!
//! Each managed listener binds its TCP socket synchronously before returning so port conflicts
//! fail immediately, shares the host's rule/script/event/storage pipeline, and exposes explicit
//! per-listener status and shutdown.

use crate::CoreState;
use crate::paths::CaPaths;
use async_trait::async_trait;
use relay_core_lib::{InboundTlsConfig, ProxyMode, ReverseProxyConfig};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::oneshot;
use url::Url;

/// Operating mode of a managed listener.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ListenerMode {
    Forward,
    Reverse {
        upstream: String,
        #[serde(default)]
        preserve_host: bool,
        /// Enable HTTPS inbound TLS termination on this reverse listener (default: false).
        #[serde(default)]
        tls: bool,
        /// Domain/IP for auto-CA certificate when `tls` is true and no custom PEM is given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tls_domain: Option<String>,
        /// Optional path to a PEM certificate chain for inbound TLS (requires `tls_key`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tls_cert: Option<PathBuf>,
        /// Optional path to a PEM private key for inbound TLS (requires `tls_cert`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tls_key: Option<PathBuf>,
    },
}

impl ListenerMode {
    /// Validate this mode and convert it into the engine's [`ProxyMode`].
    pub fn to_proxy_mode(&self) -> Result<ProxyMode, String> {
        match self {
            ListenerMode::Forward => Ok(ProxyMode::Forward),
            ListenerMode::Reverse {
                upstream,
                preserve_host,
                tls,
                tls_domain,
                tls_cert,
                tls_key,
            } => {
                let parsed = Url::parse(upstream)
                    .map_err(|e| format!("invalid reverse upstream URL '{upstream}': {e}"))?;
                let mut cfg = ReverseProxyConfig::new(parsed)?.with_preserve_host(*preserve_host);
                match (tls_cert, tls_key) {
                    (Some(cert_path), Some(key_path)) => {
                        // Validate PEM readability and key/cert match synchronously before bind.
                        relay_core_lib::proxy::reverse::load_custom_pem_server_config(
                            cert_path, key_path,
                        )?;
                        cfg = cfg.with_inbound_tls(InboundTlsConfig::CustomPem {
                            cert_path: cert_path.clone(),
                            key_path: key_path.clone(),
                        });
                    }
                    (Some(_), None) | (None, Some(_)) => {
                        return Err(
                            "reverse TLS custom PEM requires both tls_cert and tls_key".to_string()
                        );
                    }
                    (None, None) if *tls => {
                        let domain = tls_domain
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("localhost")
                            .to_string();
                        cfg = cfg.with_inbound_tls(InboundTlsConfig::AutoCa { domain });
                    }
                    (None, None) => {}
                }
                Ok(ProxyMode::Reverse(cfg))
            }
        }
    }
}

/// Specification passed when starting an additional managed listener.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenerSpec {
    pub id: String,
    /// Port to bind on loopback (`0` picks an ephemeral port, returned in [`ListenerStatus::port`]).
    pub port: u16,
    pub mode: ListenerMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenerState {
    Running,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenerStatus {
    pub id: String,
    pub port: u16,
    pub mode: ListenerMode,
    pub state: ListenerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub(crate) struct ManagedListener {
    pub status: ListenerStatus,
    pub shutdown_tx: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub(crate) struct ListenerRegistry {
    listeners: HashMap<String, ManagedListener>,
}

impl ListenerRegistry {
    pub(crate) fn check_can_register(
        &self,
        id: &str,
        requested_port: u16,
        primary_port: Option<u16>,
    ) -> Result<(), String> {
        if id.trim().is_empty() {
            return Err("listener id must not be empty".to_string());
        }
        if let Some(existing) = self.listeners.get(id)
            && existing.status.state == ListenerState::Running
        {
            return Err(format!("listener '{id}' is already running"));
        }
        if requested_port != 0 {
            if primary_port == Some(requested_port) {
                return Err(format!(
                    "port {requested_port} is already bound by the primary proxy listener"
                ));
            }
            if let Some(conflict) = self.listeners.values().find(|l| {
                l.status.state == ListenerState::Running && l.status.port == requested_port
            }) {
                return Err(format!(
                    "port {requested_port} is already bound by listener '{}'",
                    conflict.status.id
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn insert_running(
        &mut self,
        id: String,
        port: u16,
        mode: ListenerMode,
        shutdown_tx: oneshot::Sender<()>,
    ) -> ListenerStatus {
        let status = ListenerStatus {
            id: id.clone(),
            port,
            mode,
            state: ListenerState::Running,
            error: None,
        };
        self.listeners.insert(
            id,
            ManagedListener {
                status: status.clone(),
                shutdown_tx: Some(shutdown_tx),
            },
        );
        status
    }

    pub(crate) fn mark_finished(&mut self, id: &str, error: Option<String>) {
        if let Some(entry) = self.listeners.get_mut(id) {
            entry.shutdown_tx = None;
            match error {
                Some(err) => {
                    entry.status.state = ListenerState::Failed;
                    entry.status.error = Some(err);
                }
                None => {
                    entry.status.state = ListenerState::Stopped;
                    entry.status.error = None;
                }
            }
        }
    }

    pub(crate) fn take_shutdown(
        &mut self,
        id: &str,
    ) -> Result<(ListenerStatus, Option<oneshot::Sender<()>>), String> {
        let entry = self
            .listeners
            .get_mut(id)
            .ok_or_else(|| format!("listener '{id}' not found"))?;
        let tx = entry.shutdown_tx.take();
        entry.status.state = ListenerState::Stopped;
        Ok((entry.status.clone(), tx))
    }

    pub(crate) fn take_all_shutdowns(&mut self) -> Vec<oneshot::Sender<()>> {
        let mut txs = Vec::new();
        for entry in self.listeners.values_mut() {
            if let Some(tx) = entry.shutdown_tx.take() {
                txs.push(tx);
            }
            if entry.status.state == ListenerState::Running {
                entry.status.state = ListenerState::Stopped;
            }
        }
        txs
    }

    pub(crate) fn list(&self) -> Vec<ListenerStatus> {
        let mut items: Vec<ListenerStatus> =
            self.listeners.values().map(|l| l.status.clone()).collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }
}

/// Request payload accepted by HTTP/MCP/CLI adapters to start a managed listener.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenerStartRequest {
    pub id: String,
    #[serde(default)]
    pub port: u16,
    pub mode: ListenerMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_cert: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_key: Option<PathBuf>,
}

/// Typed control errors so HTTP status codes and MCP structured errors never parse prose.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ListenerControlError {
    #[error("invalid listener configuration: {0}")]
    InvalidConfig(String),
    #[error("listener conflict: {0}")]
    Conflict(String),
    #[error("listener not found: {0}")]
    NotFound(String),
    #[error("failed to start listener: {0}")]
    StartFailed(String),
}

impl ListenerControlError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::Conflict(_) => "listener_conflict",
            Self::NotFound(_) => "listener_not_found",
            Self::StartFailed(_) => "start_failed",
        }
    }
}

/// Narrow capability trait for managing additional forward/reverse listeners across adapters.
#[async_trait]
pub trait ListenerService: Send + Sync {
    fn list_listeners(&self) -> Vec<ListenerStatus>;

    async fn start_listener(
        &self,
        request: ListenerStartRequest,
    ) -> Result<ListenerStatus, ListenerControlError>;

    fn stop_listener(&self, id: &str) -> Result<ListenerStatus, ListenerControlError>;
}

/// Default [`ListenerService`] backed by [`CoreState`].
pub struct CoreListenerService {
    state: Arc<CoreState>,
}

impl CoreListenerService {
    pub fn new(state: Arc<CoreState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl ListenerService for CoreListenerService {
    fn list_listeners(&self) -> Vec<ListenerStatus> {
        self.state.list_listeners()
    }

    async fn start_listener(
        &self,
        request: ListenerStartRequest,
    ) -> Result<ListenerStatus, ListenerControlError> {
        if request.id.trim().is_empty() {
            return Err(ListenerControlError::InvalidConfig(
                "listener id must not be empty".to_string(),
            ));
        }
        request
            .mode
            .to_proxy_mode()
            .map_err(ListenerControlError::InvalidConfig)?;

        let ca = CaPaths::resolve(request.ca_cert, request.ca_key)
            .map_err(ListenerControlError::InvalidConfig)?;

        let spec = ListenerSpec {
            id: request.id,
            port: request.port,
            mode: request.mode,
        };

        self.state
            .start_listener(spec, ca.cert, ca.key)
            .await
            .map_err(|msg| {
                if msg.contains("already running")
                    || msg.contains("already bound")
                    || msg.contains("Address already in use")
                {
                    ListenerControlError::Conflict(msg)
                } else if msg.contains("invalid") || msg.contains("must ") {
                    ListenerControlError::InvalidConfig(msg)
                } else {
                    ListenerControlError::StartFailed(msg)
                }
            })
    }

    fn stop_listener(&self, id: &str) -> Result<ListenerStatus, ListenerControlError> {
        self.state.stop_listener(id).map_err(|msg| {
            if msg.contains("not found") {
                ListenerControlError::NotFound(msg)
            } else {
                ListenerControlError::StartFailed(msg)
            }
        })
    }
}
