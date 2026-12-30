use relay_core_runtime::CoreState;
pub use relay_core_runtime::rule::InterceptRule;
use relay_core_runtime::services::{
    AuditService, CoreListenerService, FlowReadService, InterceptService, ListenerService,
    PolicyService, RuleService, RuntimeStatusService, ScriptService,
};
use std::sync::Arc;
use tauri::{Manager, Runtime};

pub mod commands;
pub mod interceptor;
pub mod transport;

/// Narrow-trait context for Tauri commands — most data operations go through here.
pub struct TauriContext {
    pub flows: Arc<dyn FlowReadService>,
    pub rules: Arc<dyn RuleService>,
    pub intercepts: Arc<dyn InterceptService>,
    pub policy: Arc<dyn PolicyService>,
    pub audit: Arc<dyn AuditService>,
    pub status: Arc<dyn RuntimeStatusService>,
    pub script: Arc<dyn ScriptService>,
    pub listeners: Arc<dyn ListenerService>,
}

impl TauriContext {
    pub fn new(core: Arc<CoreState>) -> Self {
        Self {
            flows: core.clone(),
            rules: core.clone(),
            intercepts: core.clone(),
            policy: core.clone(),
            audit: core.clone(),
            status: core.clone(),
            script: core.clone(),
            listeners: Arc::new(CoreListenerService::new(core)),
        }
    }
}

pub struct RelayCoreState {
    pub core: Arc<CoreState>,
    pub ctx: Arc<TauriContext>,
}

impl Default for RelayCoreState {
    fn default() -> Self {
        Self::new()
    }
}

impl RelayCoreState {
    pub fn new() -> Self {
        tauri::async_runtime::block_on(async { Self::new_async().await })
    }

    pub async fn new_async() -> Self {
        let core = Arc::new(CoreState::new(None).await);
        Self {
            ctx: Arc::new(TauriContext::new(core.clone())),
            core,
        }
    }
}

pub fn init<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::<R>::new("relay-core-tauri")
        .setup(|app, _api| {
            println!("RelayCore Adapter Initialized");
            app.manage(RelayCoreState::new());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::start_core_proxy,
            commands::stop_core_proxy,
            commands::get_core_status,
            commands::get_core_metrics,
            commands::get_policy,
            commands::update_policy,
            commands::patch_policy,
            commands::get_pending_intercepts,
            commands::get_recent_audit,
            commands::search_flows,
            commands::get_flow_detail,
            commands::inspect_flow,
            commands::explain_flow_rules,
            commands::get_flow_rule_trace,
            commands::server_replay_flow,
            commands::export_har,
            commands::import_har,
            commands::analyze_traffic,
            commands::clear_captured_flows,
            commands::resume_flow,
            commands::list_rules,
            commands::upsert_rule,
            commands::delete_rule,
            commands::list_rule_transactions,
            commands::begin_rule_transaction,
            commands::commit_rule_transaction,
            commands::rollback_rule_transaction,
            commands::set_intercept_rule,
            commands::list_listeners,
            commands::start_listener,
            commands::stop_listener,
            commands::load_script,
            commands::get_ca_cert_path,
            commands::install_ca_cert
        ])
        .build()
}
