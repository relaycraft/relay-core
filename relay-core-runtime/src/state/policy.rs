use crate::CoreState;
use crate::actors::rule_store::RuleStoreMessage;
use crate::audit::{AuditActor, AuditEvent, AuditEventKind, AuditOutcome};
use crate::state::retention::should_redact_history;
use relay_core_api::policy::{ProxyPolicy, ProxyPolicyPatch, RedactionPolicy};
use serde_json::json;
use tracing::error;

impl CoreState {
    pub fn update_policy(&self, policy: ProxyPolicy) {
        self.update_policy_from(AuditActor::Runtime, "policy".to_string(), policy);
    }
    pub fn patch_policy_from(&self, actor: AuditActor, target: String, patch: ProxyPolicyPatch) {
        let mut policy = self.policy_snapshot();
        policy.apply_patch(patch);
        self.update_policy_from(actor, target, policy);
    }
    pub fn policy_snapshot(&self) -> ProxyPolicy {
        self.policy_tx.borrow().clone()
    }
    pub fn update_policy_from(&self, actor: AuditActor, target: String, policy: ProxyPolicy) {
        // Validate before storing. A policy that names an unreadable CA bundle must not be reported
        // by the API while the running proxy keeps older (possibly insecure) trust settings: that
        // is the exact discrepancy a security setting must not have.
        if let Err(error) = relay_core_lib::proxy::upstream_tls::validate(&policy.upstream_tls) {
            tracing::error!(
                actor = ?actor,
                target = %target,
                "policy rejected: {error}"
            );
            // A rejected security setting is an event worth keeping: "who tried to change trust,
            // and why it was refused" otherwise exists only in a log line.
            self.record_audit_event(AuditEvent::new(
                actor,
                AuditEventKind::PolicyUpdated,
                target,
                AuditOutcome::Failed,
                json!({ "rejected": error }),
            ));
            return;
        }

        let details = json!({
            "strict_http_semantics": policy.strict_http_semantics,
            "request_timeout_ms": policy.request_timeout_ms,
            "max_body_size": policy.max_body_size,
            "transparent_enabled": policy.transparent_enabled,
            "redaction_enabled": policy.redaction.enabled,
            "redact_bodies": policy.redaction.redact_bodies
        });

        // Read the previous value before overwriting it: turning redaction *on* has to cover what is
        // already on disk, or the secrets written under the old policy stay readable forever.
        let redaction_was_enabled = self.current_redaction_policy().enabled;
        let redaction_now_enabled = policy.redaction.enabled;

        // Keep the persistence-time redaction view in step with the output-time view.
        if let Ok(mut current) = self.redaction_handle.write() {
            *current = policy.redaction.clone();
        }
        let effective_policy = policy.clone();
        self.policy_tx.send_replace(policy);

        // MapLocal reads `sandbox_root` off the engine, not off `policy_tx`. Publishing here is
        // what makes a policy edit reach the next rule execution. The engine is rebuilt from the
        // rules it already holds, so the order of set_rules and update_policy does not matter.
        if let Err(error) = self
            .rules
            .rule_store
            .try_send(RuleStoreMessage::SetPolicy(Box::new(
                effective_policy.clone(),
            )))
        {
            error!("Failed to publish policy to the rule engine: {error}");
        }

        // Retention travels with policy, so a host that can set policy can bound storage. Applying
        // it here (rather than behind a dedicated command) is what makes the bound reachable at all.
        self.apply_retention_from(&effective_policy.retention);

        if should_redact_history(redaction_was_enabled, redaction_now_enabled)
            && let Some(store) = self.store.clone()
            && tokio::runtime::Handle::try_current().is_ok()
        {
            let redaction = effective_policy.redaction;
            tokio::spawn(async move {
                if let Some(rows) = CoreState::redact_history_with(&store, &redaction).await {
                    tracing::info!(
                        "Redaction enabled: rewrote {} previously stored row(s)",
                        rows
                    );
                }
            });
        }
        self.record_audit_event(AuditEvent::new(
            actor,
            AuditEventKind::PolicyUpdated,
            target,
            AuditOutcome::Success,
            details,
        ));
    }
    pub(crate) fn current_redaction_policy(&self) -> RedactionPolicy {
        self.policy_tx.borrow().redaction.clone()
    }
}
