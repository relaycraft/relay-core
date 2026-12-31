pub(crate) mod audit;
pub(crate) mod events;
pub(crate) mod flow_ingest;
pub(crate) mod intercept;
pub(crate) mod listeners;
pub(crate) mod metrics;
pub(crate) mod policy;
pub(crate) mod proxy;
pub(crate) mod retention;
pub(crate) mod rule_tx;
pub(crate) mod rules;
pub(crate) mod script;

use crate::actors::rule_store::RuleStoreMessage;
use crate::audit::AuditEvent;
use crate::services;
use relay_core_api::event::FlowEvent;
use relay_core_api::flow::FlowUpdate;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc};

/// Owns rule store actor channel, recent per-flow rule traces, and scoped rule transactions.
pub(crate) struct RuleDomain {
    pub(crate) rule_store: mpsc::Sender<RuleStoreMessage>,
    pub(crate) rule_traces: Arc<Mutex<services::rule_trace::RuleTraceStore>>,
    pub(crate) rule_transactions: Arc<Mutex<services::rule_tx::RuleTransactionRegistry>>,
}

/// Owns audit broadcast stream, in-memory ring buffer, and audit observability counters.
pub(crate) struct AuditDomain {
    pub(crate) audit_broadcast_tx: broadcast::Sender<AuditEvent>,
    pub(crate) audit_history: Arc<Mutex<VecDeque<AuditEvent>>>,
    pub(crate) audit_events_total: Arc<AtomicUsize>,
    pub(crate) audit_events_failed: Arc<AtomicUsize>,
    pub(crate) audit_events_lagged_total: Arc<AtomicUsize>,
}

/// Owns SQLite connection string, active retention policy, and background prune guard.
pub(crate) struct RetentionDomain {
    pub(crate) db_url: Option<String>,
    pub(crate) retention: Arc<std::sync::RwLock<relay_core_storage::RetentionPolicy>>,
    pub(crate) retention_task_started: AtomicBool,
}

/// Owns internal flow snapshot and typed lifecycle event broadcast buses.
pub(crate) struct EventBus {
    pub(crate) flow_broadcast_tx: broadcast::Sender<FlowUpdate>,
    pub(crate) flow_event_broadcast_tx: broadcast::Sender<FlowEvent>,
    pub(crate) flow_events_lagged_total: Arc<AtomicUsize>,
}
