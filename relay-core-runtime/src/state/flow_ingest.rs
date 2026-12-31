use crate::CoreState;
use crate::actors::flow_store::FlowStoreMessage;
use crate::state::events::{redact_flow, redact_flow_summary};
use relay_core_api::flow::{BodyData, Direction, Flow, FlowUpdate, WebSocketMessage};
use relay_core_api::modification::{FlowQuery, FlowSummary};
use std::sync::atomic::Ordering;
use tokio::sync::oneshot;
use tracing::error;

impl CoreState {
    pub async fn get_flow(&self, id: String) -> Option<Flow> {
        let (tx, rx) = oneshot::channel();
        if let Err(e) = self
            .flow_store
            .send(FlowStoreMessage::GetFlow {
                id: id.clone(),
                respond_to: tx,
            })
            .await
        {
            error!("Failed to send GetFlow request: {}", e);
            if let Some(store) = &self.store {
                return store
                    .load_flow(&id)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|value| serde_json::from_value::<Flow>(value).ok());
            }
            return None;
        }
        let flow = rx
            .await
            .map_err(|e| {
                error!("Failed to receive Flow response: {}", e);
                e
            })
            .unwrap_or(None);
        if let Some(flow) = flow {
            return Some(redact_flow(flow, &self.current_redaction_policy()));
        }
        if let Some(store) = &self.store {
            return store
                .load_flow(&id)
                .await
                .ok()
                .flatten()
                .and_then(|value| serde_json::from_value::<Flow>(value).ok())
                .map(|flow| redact_flow(flow, &self.current_redaction_policy()));
        }
        None
    }
    /// Protobuf view for a detail read. Lists, replay, and HAR keep the stored flow.
    pub(crate) fn attach_protobuf_view(&self, flow: Flow) -> Flow {
        if !relay_core_lib::protobuf::flow_has_grpc(&flow) {
            return flow;
        }
        let dir = crate::paths::resolve_proto_dir();
        let mut cache = self
            .proto_schemas
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let mut flow = flow;
        relay_core_lib::protobuf::apply_to_flow(&mut flow, cache.pool_for(&dir));
        flow
    }
    pub fn upsert_flow(&self, flow: Box<Flow>) {
        if let Err(e) = self.flow_store.try_send(FlowStoreMessage::UpsertFlow(flow)) {
            // Drop flow if channel is full
            error!("FlowStore dropped flow: {}", e);
            self.flows_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn append_ws_message(&self, flow_id: String, message: WebSocketMessage) {
        if let Err(e) = self
            .flow_store
            .try_send(FlowStoreMessage::AppendWebSocketMessage { flow_id, message })
        {
            error!("FlowStore dropped WS message: {}", e);
            self.flows_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn update_http_body(&self, flow_id: String, body: BodyData, direction: Direction) {
        if let Err(e) = self.flow_store.try_send(FlowStoreMessage::UpdateHttpBody {
            flow_id,
            body,
            direction,
        }) {
            error!("FlowStore dropped HTTP body: {}", e);
            self.flows_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    /// Record trailers that arrived after the response body.
    ///
    /// They arrive last, so they cannot be part of the original snapshot: a capture without them
    /// shows that a gRPC call happened but not whether it succeeded.
    /// Record that the HTTP/2 stream was reset, apart from a body that ended short.
    pub fn note_stream_reset(&self, flow_id: String, detail: String) {
        if let Err(e) = self
            .flow_store
            .try_send(FlowStoreMessage::NoteStreamReset { flow_id, detail })
        {
            error!("FlowStore dropped stream reset: {}", e);
            self.flows_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn set_response_trailers(&self, flow_id: String, trailers: Vec<(String, String)>) {
        if let Err(e) = self
            .flow_store
            .try_send(FlowStoreMessage::SetResponseTrailers { flow_id, trailers })
        {
            error!("FlowStore dropped response trailers: {}", e);
            self.flows_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn set_request_trailers(&self, flow_id: String, trailers: Vec<(String, String)>) {
        if let Err(e) = self
            .flow_store
            .try_send(FlowStoreMessage::SetRequestTrailers { flow_id, trailers })
        {
            error!("FlowStore dropped request trailers: {}", e);
            self.flows_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    /// P1: Tag a flow as budget-exceeded (body too large for full rule inspection)
    pub fn tag_flow_budget_exceeded(&self, flow_id: String, direction: Direction) {
        if let Err(e) = self
            .flow_store
            .try_send(FlowStoreMessage::TagBudgetExceeded { flow_id, direction })
        {
            error!("FlowStore dropped budget-exceeded tag: {}", e);
            self.flows_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    /// 搜索内存中的 Flow 列表，返回轻量摘要。
    pub async fn search_flows(&self, query: FlowQuery) -> Vec<FlowSummary> {
        let redaction = self.current_redaction_policy();
        if let Some(store) = &self.store {
            return store
                .query_flow_summaries(&query)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|summary| redact_flow_summary(summary, &redaction))
                .collect();
        }
        let (tx, rx) = oneshot::channel();
        if let Err(e) = self
            .flow_store
            .send(FlowStoreMessage::SearchFlows {
                query,
                respond_to: tx,
            })
            .await
        {
            error!("Failed to send SearchFlows request: {}", e);
            return Vec::new();
        }
        rx.await
            .unwrap_or_default()
            .into_iter()
            .map(|summary| redact_flow_summary(summary, &redaction))
            .collect()
    }
    /// Drop captured flows from memory and from the database. Rules and audit events stay.
    ///
    /// The delete runs on the flow actor so it cannot race an in-flight persist.
    pub async fn clear_captured_flows(&self) -> Result<(u64, u64), String> {
        let (tx, rx) = oneshot::channel();
        self.flow_store
            .send(FlowStoreMessage::ClearCaptured { respond_to: tx })
            .await
            .map_err(|e| format!("flow store is gone: {e}"))?;
        let cleared = rx
            .await
            .map_err(|e| format!("flow store dropped the clear: {e}"))??;
        // A trace belongs to a captured flow; keeping it after the flow is gone would make the tool
        // answer for an ID that `search_flows` no longer returns.
        if let Ok(mut traces) = self.rules.rule_traces.lock() {
            traces.clear();
        }
        Ok(cleared)
    }
    /// Import HTTP flows from a HAR 1.2 JSON document into memory, SQLite persistence, and the live
    /// SSE broadcast channel.
    ///
    /// Waits for the flow store actor to process the final imported entry before returning so every
    /// returned flow ID is immediately readable by `get_flow`, `inspect_flow`, `explain_rules`,
    /// `analyze_traffic`, and `server_replay`.
    pub async fn import_har(
        &self,
        har: &serde_json::Value,
    ) -> Result<crate::services::HarImportSummary, String> {
        let parsed = relay_core_api::har::flows_from_har_log(
            har,
            &relay_core_api::har::HarImportLimits::default(),
        )?;

        let mut flow_ids = Vec::with_capacity(parsed.flows.len());
        for flow in parsed.flows {
            let id = flow.id.to_string();
            let broadcast_flow = flow.clone();
            self.flow_store
                .send(FlowStoreMessage::UpsertFlow(Box::new(flow)))
                .await
                .map_err(|e| format!("flow store is gone: {e}"))?;
            let _ = self
                .events
                .flow_broadcast_tx
                .send(FlowUpdate::Full(Box::new(broadcast_flow)));
            flow_ids.push(id);
        }

        // Flush the actor queue so the last imported flow is guaranteed visible on immediate read.
        if let Some(last_id) = flow_ids.last() {
            let _ = self.get_flow(last_id.clone()).await;
        }

        Ok(crate::services::HarImportSummary {
            imported: flow_ids.len(),
            skipped: parsed.skipped,
            flow_ids,
            warnings: parsed.warnings,
        })
    }
}
