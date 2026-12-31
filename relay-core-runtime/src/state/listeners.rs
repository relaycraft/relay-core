use crate::{CoreState, services};
use relay_core_api::flow::FlowUpdate;
use relay_core_lib::capture::TcpCaptureSource;
use relay_core_lib::tls::CertificateAuthority;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

impl CoreState {
    /// Start an additional managed listener (forward or reverse proxy) sharing this runtime's
    /// rules, scripts, policy, flow store, and event stream (decision 0015).
    ///
    /// Binds the TCP socket synchronously before returning so port conflicts fail immediately.
    pub async fn start_listener(
        self: &Arc<Self>,
        spec: services::listeners::ListenerSpec,
        ca_cert_path: std::path::PathBuf,
        ca_key_path: std::path::PathBuf,
    ) -> Result<services::listeners::ListenerStatus, String> {
        let proxy_mode = spec.mode.to_proxy_mode()?;

        let primary_port = {
            let status = self.status_snapshot();
            if status.running { status.port } else { None }
        };
        {
            let registry = self
                .listeners
                .lock()
                .map_err(|_| "listener registry poisoned".to_string())?;
            registry.check_can_register(&spec.id, spec.port, primary_port)?;
        }

        if let Some(parent) = ca_cert_path.parent()
            && !parent.exists()
        {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let ca = Arc::new(
            CertificateAuthority::load_or_create(&ca_cert_path, &ca_key_path)
                .map_err(|e| format!("Failed to load/create CA: {}", e))?,
        );

        let bind_addr = SocketAddr::from(([127, 0, 0, 1], spec.port));
        let listener = TcpListener::bind(bind_addr).await.map_err(|e| {
            format!(
                "Failed to bind listener '{}' on {}: {}",
                spec.id, bind_addr, e
            )
        })?;
        let bound_port = listener
            .local_addr()
            .map_err(|e| format!("Failed to read bound address: {e}"))?
            .port();

        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let status = {
            let mut registry = self
                .listeners
                .lock()
                .map_err(|_| "listener registry poisoned".to_string())?;
            registry.check_can_register(&spec.id, bound_port, primary_port)?;
            registry.insert_running(spec.id.clone(), bound_port, spec.mode.clone(), shutdown_tx)
        };

        let interceptor = self.build_interceptors(None);
        let (proxy_tx, proxy_rx) = mpsc::channel::<FlowUpdate>(1000);
        self.spawn_flow_pump(proxy_rx, None);

        let policy_rx = self.policy_tx.subscribe();
        let rule_engine = Some(self.get_rule_engine().await);
        let listeners = self.listeners.clone();
        let listener_id = spec.id.clone();

        tokio::spawn(async move {
            let source = TcpCaptureSource::new(listener);
            let result = relay_core_lib::start_proxy_with_mode(
                source,
                proxy_tx,
                interceptor,
                ca,
                policy_rx,
                None,
                Some(shutdown_rx),
                rule_engine,
                proxy_mode,
            )
            .await
            .map_err(|e| e.to_string());

            if let Ok(mut reg) = listeners.lock() {
                reg.mark_finished(&listener_id, result.err());
            }
        });

        Ok(status)
    }
    /// Stop one managed listener by id without disturbing the primary proxy or other listeners.
    pub fn stop_listener(&self, id: &str) -> Result<services::listeners::ListenerStatus, String> {
        let (status, tx) = {
            let mut registry = self
                .listeners
                .lock()
                .map_err(|_| "listener registry poisoned".to_string())?;
            registry.take_shutdown(id)?
        };
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
        Ok(status)
    }
    /// Stop all additional managed listeners.
    pub fn stop_all_listeners(&self) {
        let txs = match self.listeners.lock() {
            Ok(mut registry) => registry.take_all_shutdowns(),
            Err(_) => Vec::new(),
        };
        for tx in txs {
            let _ = tx.send(());
        }
    }
    /// Return a deterministic snapshot of all managed listeners.
    pub fn list_listeners(&self) -> Vec<services::listeners::ListenerStatus> {
        self.listeners.lock().map(|r| r.list()).unwrap_or_default()
    }
}
