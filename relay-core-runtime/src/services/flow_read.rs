use crate::CoreState;
use async_trait::async_trait;
use relay_core_api::flow::Flow;
use relay_core_api::inspector::{FlowInspection, InspectBudget, inspect_flow};
use relay_core_api::modification::{FlowQuery, FlowSummary};
use serde::{Deserialize, Serialize};

/// Outcome of importing a HAR 1.2 archive into the runtime flow store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarImportSummary {
    pub imported: usize,
    pub skipped: usize,
    pub flow_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[async_trait]
pub trait FlowReadService: Send + Sync {
    async fn get_flow(&self, id: &str) -> Option<Flow>;
    /// The stored flow plus a protobuf view, when the body is gRPC.
    ///
    /// The view is computed here and is not written back. Replay, HAR, and lists keep using
    /// [`get_flow`](Self::get_flow), which returns the capture unchanged.
    async fn get_flow_detail(&self, id: &str) -> Option<Flow> {
        self.get_flow(id).await
    }
    /// Read-time semantic content inspection (GraphQL, JSON, XML, form, multipart, gRPC,
    /// text/hex binary) with explicit budget protection. Nothing is persisted back to the capture.
    async fn inspect_flow(&self, id: &str, budget: &InspectBudget) -> Option<FlowInspection> {
        self.get_flow_detail(id)
            .await
            .map(|flow| inspect_flow(&flow, budget))
    }
    async fn search_flows(&self, query: FlowQuery) -> Vec<FlowSummary>;
    /// Delete captured flows and summaries. Returns `(flows, summaries)` removed.
    async fn clear_captured_flows(&self) -> Result<(u64, u64), String>;

    /// Import HTTP flows from a HAR 1.2 JSON document into the capture store.
    async fn import_har(&self, _har: &serde_json::Value) -> Result<HarImportSummary, String> {
        Err("HAR import is not supported by this adapter".to_string())
    }

    /// Recent rule evaluations for one flow, from the runtime's bounded in-memory index.
    ///
    /// The default is empty for adapters that do not keep one; a caller must not read that as
    /// "no rules were evaluated" unless the implementation says it supports traces.
    fn rule_trace(&self, _id: &str) -> crate::services::rule_trace::RuleTraceSnapshot {
        Default::default()
    }
}

#[async_trait]
impl FlowReadService for CoreState {
    async fn get_flow(&self, id: &str) -> Option<Flow> {
        CoreState::get_flow(self, id.to_string()).await
    }

    async fn get_flow_detail(&self, id: &str) -> Option<Flow> {
        CoreState::get_flow(self, id.to_string())
            .await
            .map(|flow| self.attach_protobuf_view(flow))
    }

    async fn search_flows(&self, query: FlowQuery) -> Vec<FlowSummary> {
        CoreState::search_flows(self, query).await
    }

    fn rule_trace(&self, id: &str) -> crate::services::rule_trace::RuleTraceSnapshot {
        CoreState::rule_trace(self, id)
    }

    async fn clear_captured_flows(&self) -> Result<(u64, u64), String> {
        CoreState::clear_captured_flows(self).await
    }

    async fn import_har(&self, har: &serde_json::Value) -> Result<HarImportSummary, String> {
        CoreState::import_har(self, har).await
    }
}
