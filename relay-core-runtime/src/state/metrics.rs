use crate::actors::flow_store::FlowStoreMessage;
use crate::actors::intercept_broker::InterceptBrokerMessage;
use crate::actors::rule_store::RuleStoreMessage;
use crate::{CoreMetrics, CoreState, CoreStatusReport, CoreStatusSnapshot};
use std::sync::atomic::Ordering;
use tokio::sync::oneshot;

impl CoreState {
    pub async fn get_metrics(&self) -> CoreMetrics {
        let (flow_tx, flow_rx) = oneshot::channel();
        let _ = self
            .flow_store
            .send(FlowStoreMessage::GetMetrics(flow_tx))
            .await;
        let (flows_total, flows_in_memory) = flow_rx.await.unwrap_or((0, 0));

        let (int_tx, int_rx) = oneshot::channel();
        let _ = self
            .intercept_broker
            .send(InterceptBrokerMessage::GetMetrics { respond_to: int_tx })
            .await;
        let (
            intercepts_pending,
            ws_pending_messages,
            oldest_intercept_age_ms,
            oldest_ws_message_age_ms,
        ) = int_rx.await.unwrap_or((0, 0, None, None));

        let (rule_tx, rule_rx) = oneshot::channel();
        let _ = self
            .rules
            .rule_store
            .send(RuleStoreMessage::GetMetrics(rule_tx))
            .await;
        let rule_exec_errors = rule_rx.await.unwrap_or(0);

        CoreMetrics {
            flows_total,
            flows_in_memory,
            flows_dropped: self.flows_dropped.load(Ordering::Relaxed),
            intercepts_pending,
            ws_pending_messages,
            oldest_intercept_age_ms,
            oldest_ws_message_age_ms,
            rule_exec_errors,
            audit_events_total: self.audit.audit_events_total.load(Ordering::Relaxed),
            audit_events_failed: self.audit.audit_events_failed.load(Ordering::Relaxed),
            flow_events_lagged_total: self.events.flow_events_lagged_total.load(Ordering::Relaxed),
            audit_events_lagged_total: self.audit.audit_events_lagged_total.load(Ordering::Relaxed),
            proxy_body_degraded_total: relay_core_lib::metrics::get_proxy_body_degraded(),
            proxy_http_request_total: relay_core_lib::metrics::get_proxy_http_request(),
            proxy_sandbox_reject_total: relay_core_lib::metrics::get_proxy_sandbox_reject(),
            proxy_invalid_status_total: relay_core_lib::metrics::get_proxy_invalid_status(),
            proxy_circuit_rejected_total: relay_core_lib::metrics::get_circuit_rejected(),
            proxy_flows_dropped_total: relay_core_lib::metrics::get_flows_dropped(),
            proxy_stream_mode_tap_total: relay_core_lib::metrics::get_proxy_stream_mode_tap(),
            proxy_sse_streams_total: relay_core_lib::metrics::get_proxy_sse_streams(),
            proxy_sse_events_total: relay_core_lib::metrics::get_proxy_sse_events(),
            proxy_sse_events_dropped_total: relay_core_lib::metrics::get_proxy_sse_events_dropped(),
            proxy_sse_truncated_total: relay_core_lib::metrics::get_proxy_sse_truncated(),
            proxy_ws_extensions_stripped_total:
                relay_core_lib::metrics::get_proxy_ws_extensions_stripped(),
            proxy_tls_passthrough_total: relay_core_lib::metrics::get_proxy_tls_passthrough(),
            proxy_tls_dropped_total: relay_core_lib::metrics::get_proxy_tls_dropped(),
            proxy_stream_mode_degrade_total: relay_core_lib::metrics::get_proxy_stream_mode_degrade(
            ),
            proxy_bytes_sent_total: relay_core_lib::metrics::get_bytes_sent(),
            proxy_bytes_recv_total: relay_core_lib::metrics::get_bytes_recv(),
        }
    }
    pub async fn get_metrics_prometheus_text(&self) -> String {
        let mut text = self.get_metrics().await.to_prometheus_text();
        #[cfg(feature = "script")]
        {
            text.push_str(&self.script_interceptor.metrics.prometheus_lines());
        }
        text
    }
    pub fn status_snapshot(&self) -> CoreStatusSnapshot {
        self.lifecycle().into()
    }
    pub async fn status_report(&self) -> CoreStatusReport {
        CoreStatusReport {
            status: self.status_snapshot(),
            metrics: self.get_metrics().await,
        }
    }
}
