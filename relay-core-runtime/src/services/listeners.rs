//! Managed listener registry for multi-listener / reverse-proxy coexistence (roadmap §9 M1-4,
//! decision 0015).
//!
//! Each managed listener binds its TCP socket synchronously before returning so port conflicts
//! fail immediately, shares the host's rule/script/event/storage pipeline, and exposes explicit
//! per-listener status and shutdown.

use relay_core_lib::{ProxyMode, ReverseProxyConfig};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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
            } => {
                let parsed = Url::parse(upstream)
                    .map_err(|e| format!("invalid reverse upstream URL '{upstream}': {e}"))?;
                let cfg = ReverseProxyConfig::new(parsed)?.with_preserve_host(*preserve_host);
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
