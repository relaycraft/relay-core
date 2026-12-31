use crate::CoreState;
use crate::actors::rule_store::RuleStoreMessage;
use crate::audit::{AuditActor, AuditEvent, AuditEventKind, AuditOutcome};
use crate::rule::{
    InterceptRule, InterceptRuleConfig, MockResponseRuleConfig, build_intercept_rules,
    build_mock_response_rule,
};
use relay_core_lib::rule::Rule;
use relay_core_lib::rule::engine::RuleEngine;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::oneshot;
use tracing::{debug, error};

impl CoreState {
    pub async fn get_rules(&self) -> Vec<Rule> {
        let (tx, rx) = oneshot::channel();
        if let Err(e) = self
            .rules
            .rule_store
            .send(RuleStoreMessage::GetRules(tx))
            .await
        {
            error!("Failed to send GetRules request: {}", e);
            return Vec::new();
        }
        rx.await
            .map_err(|e| {
                error!("Failed to receive Rules response: {}", e);
                e
            })
            .unwrap_or_default()
    }
    pub async fn set_rules(&self, rules: Vec<Rule>) {
        let _ = self
            .set_rules_from(
                AuditActor::Runtime,
                "rules.replace",
                "rule_set".to_string(),
                json!({}),
                rules,
            )
            .await;
    }
    pub async fn upsert_rule_from(
        &self,
        actor: AuditActor,
        operation: &str,
        target: String,
        details: serde_json::Value,
        rule: Rule,
    ) -> Result<(), String> {
        let rule_id = rule.id.clone();
        let mut rules = self.get_rules().await;
        rules.retain(|existing| existing.id != rule_id);
        rules.push(rule);
        self.set_rules_from(actor, operation, target, details, rules)
            .await
    }
    /// Count a rule action failure so it is visible in metrics, not only in a discarded trace.
    pub fn report_rule_exec_error(&self) {
        if let Err(e) = self
            .rules
            .rule_store
            .try_send(RuleStoreMessage::ReportExecError)
        {
            debug!("Failed to report rule exec error: {}", e);
        }
    }
    pub async fn delete_rule_from(
        &self,
        actor: AuditActor,
        operation: &str,
        target: String,
        details: serde_json::Value,
        rule_id: &str,
    ) -> Result<bool, String> {
        let mut rules = self.get_rules().await;
        let before = rules.len();
        rules.retain(|rule| rule.id != rule_id);
        if rules.len() == before {
            return Ok(false);
        }
        self.set_rules_from(actor, operation, target, details, rules)
            .await
            .map(|_| true)
    }
    pub async fn create_mock_response_rule_from(
        &self,
        actor: AuditActor,
        target: String,
        details: serde_json::Value,
        config: MockResponseRuleConfig,
    ) -> Result<String, String> {
        let rule_id = config.rule_id.clone();
        let rule = build_mock_response_rule(config);
        self.upsert_rule_from(actor, "rule.mock_create", target, details, rule)
            .await
            .map(|_| rule_id)
    }
    pub async fn create_intercept_rule_from(
        &self,
        actor: AuditActor,
        target: String,
        details: serde_json::Value,
        config: InterceptRuleConfig,
    ) -> Result<String, String> {
        let rule_id = config.rule_id.clone();
        let mut rules = self.get_rules().await;
        // Replace rather than append. Appending on a repeated call left two rules sharing an id — or
        // `{id}-0` / `{id}-1` for a two-stage rule — which made them indistinguishable and impossible
        // to remove by id. A caller re-sending an id means "this rule", not "one more like it".
        let stage_prefix = format!("{rule_id}-");
        rules.retain(|existing| existing.id != rule_id && !existing.id.starts_with(&stage_prefix));
        rules.extend(build_intercept_rules(config));
        self.set_rules_from(actor, "rule.intercept_create", target, details, rules)
            .await
            .map(|_| rule_id)
    }
    pub async fn upsert_legacy_intercept_rule_from(
        &self,
        actor: AuditActor,
        target: String,
        details: serde_json::Value,
        rule: InterceptRule,
    ) -> Result<(), String> {
        let rule_id = rule.id.clone();
        let mut rules = self.get_rules().await;
        rules.retain(|existing| {
            existing.id != rule_id && !existing.id.starts_with(&format!("{}-", rule_id))
        });
        rules.extend(rule.to_rules());
        self.set_rules_from(
            actor,
            "rule.intercept_legacy_upsert",
            target,
            details,
            rules,
        )
        .await
    }
    pub async fn set_rules_from(
        &self,
        actor: AuditActor,
        operation: &str,
        target: String,
        details: serde_json::Value,
        rules: Vec<Rule>,
    ) -> Result<(), String> {
        let rule_count = rules.len();

        // Reject unusable rules before they are stored. Compilation degrades an invalid regex, glob
        // or CIDR into a sentinel that never matches, so a rule with a typo used to be accepted,
        // reported as enabled, and silently do nothing (roadmap §24.6). Validating here covers every
        // path into the rule store, and reporting *all* problems at once avoids a fix-one-at-a-time
        // loop for the caller.
        let report = relay_core_lib::rule::engine::loader::validate_rules(rules.iter());

        // Warnings do not block: a rule staged before its actions are configured is a normal
        // workflow, but it is worth recording so "enabled but doing nothing" is diagnosable.
        for warning in &report.warnings {
            tracing::warn!("Rule validation warning: {}", warning);
        }

        if !report.is_ok() {
            let summary = report
                .errors
                .iter()
                .map(|error| error.to_string())
                .collect::<Vec<_>>()
                .join("; ");

            self.record_audit_event(AuditEvent::new(
                actor,
                AuditEventKind::RuleChanged,
                target,
                AuditOutcome::Failed,
                json!({
                    "operation": operation,
                    "rule_count": rule_count,
                    "details": details,
                    "error": summary,
                    "rejected": report.errors.len(),
                    "warnings": report.warnings.len(),
                }),
            ));

            return Err(format!("rule validation failed: {summary}"));
        }

        if let Err(e) = self
            .rules
            .rule_store
            .send(RuleStoreMessage::SetRules(rules))
            .await
        {
            error!("Failed to send SetRules request: {}", e);
            self.record_audit_event(AuditEvent::new(
                actor,
                AuditEventKind::RuleChanged,
                target,
                AuditOutcome::Failed,
                json!({
                    "operation": operation,
                    "rule_count": rule_count,
                    "details": details,
                    "error": e.to_string()
                }),
            ));
            return Err(e.to_string());
        }

        self.record_audit_event(AuditEvent::new(
            actor,
            AuditEventKind::RuleChanged,
            target,
            AuditOutcome::Success,
            json!({
                "operation": operation,
                "rule_count": rule_count,
                "details": details
            }),
        ));
        Ok(())
    }
    pub async fn set_legacy_rules(&self, rules: Vec<InterceptRule>) {
        let mut new_rules = Vec::new();
        for rule in rules {
            new_rules.extend(rule.to_rules());
        }
        self.set_rules(new_rules).await;
    }
    pub async fn get_rule_engine(&self) -> Arc<RuleEngine> {
        let (tx, rx) = oneshot::channel();
        if let Err(e) = self
            .rules
            .rule_store
            .send(RuleStoreMessage::GetRuleEngine(tx))
            .await
        {
            error!("Failed to send GetRuleEngine request: {}", e);
            return Arc::new(RuleEngine::new(Vec::new(), Vec::new(), None, None));
        }
        rx.await
            .map_err(|e| {
                error!("Failed to receive RuleEngine response: {}", e);
                e
            })
            .unwrap_or_else(|_| Arc::new(RuleEngine::new(Vec::new(), Vec::new(), None, None)))
    }
    /// Recent rule evaluations for `flow_id`, oldest first.
    ///
    /// Synchronous because the store is an in-memory index, not the flow store actor: a reader
    /// should not be able to deadlock a diagnostic query behind a busy proxy.
    pub fn rule_trace(&self, flow_id: &str) -> crate::services::rule_trace::RuleTraceSnapshot {
        let Ok(id) = uuid::Uuid::parse_str(flow_id) else {
            return Default::default();
        };
        self.rules
            .rule_traces
            .lock()
            .map(|traces| traces.snapshot(id))
            .unwrap_or_default()
    }
}
