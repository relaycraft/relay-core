use crate::CoreState;
use crate::actors::rule_store::RuleStoreMessage;
use crate::audit::{AuditActor, AuditEvent, AuditEventKind, AuditOutcome};
use crate::services;
use relay_core_lib::rule::Rule;
use serde_json::json;
use tokio::sync::oneshot;

impl CoreState {
    /// Apply a batch of temporary rules atomically as one scoped transaction.
    ///
    /// If any rule fails validation, no rules are changed and no transaction is created.
    /// When `ttl_secs` is `Some(n)` with `n > 0`, a background task automatically rolls the
    /// transaction back after `n` seconds unless committed or rolled back earlier.
    pub async fn begin_rule_transaction_from(
        &self,
        actor: AuditActor,
        rules: Vec<Rule>,
        ttl_secs: Option<u64>,
        note: Option<String>,
    ) -> Result<services::rule_tx::RuleTransactionInfo, String> {
        let normalized_ttl = services::rule_tx::validate_transaction_batch(&rules, ttl_secs)?;
        let existing = self.get_rules().await;
        let services::rule_tx::StagedRuleTransaction {
            next_rules,
            previous_rules,
            rule_ids,
            overwritten_rule_ids,
        } = services::rule_tx::stage_transaction_rules(&existing, rules);

        let tx_id = format!("tx-{}", uuid::Uuid::new_v4());
        self.set_rules_from(
            actor,
            "rule.tx.begin",
            tx_id.clone(),
            json!({
                "rule_ids": rule_ids,
                "overwritten_rule_ids": overwritten_rule_ids,
                "ttl_secs": normalized_ttl,
                "note": note,
            }),
            next_rules,
        )
        .await?;

        let info = services::rule_tx::make_transaction_info(
            tx_id.clone(),
            rule_ids,
            overwritten_rule_ids,
            normalized_ttl,
            note,
        );

        let cancel_handle = normalized_ttl.map(|secs| {
            let rule_store = self.rules.rule_store.clone();
            let registry = self.rules.rule_transactions.clone();
            let tx_id_bg = tx_id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                let tx = {
                    let mut guard = registry.lock().unwrap_or_else(|e| e.into_inner());
                    guard.take_expired(&tx_id_bg)
                };
                let Some(tx) = tx else {
                    return;
                };
                let (get_tx, get_rx) = oneshot::channel();
                if rule_store
                    .send(RuleStoreMessage::GetRules(get_tx))
                    .await
                    .is_err()
                {
                    return;
                }
                let current = get_rx.await.unwrap_or_default();
                let (restored, summary) =
                    services::rule_tx::apply_transaction_rollback(&current, &tx);
                if let Err(e) = rule_store.send(RuleStoreMessage::SetRules(restored)).await {
                    tracing::error!(
                        tx_id = %tx_id_bg,
                        error = %e,
                        "failed to auto-rollback expired rule transaction"
                    );
                } else {
                    tracing::info!(
                        tx_id = %summary.transaction_id,
                        removed = ?summary.removed_rule_ids,
                        restored = ?summary.restored_rule_ids,
                        "auto-rolled back expired rule transaction"
                    );
                }
            })
            .abort_handle()
        });

        let mut guard = self
            .rules
            .rule_transactions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(services::rule_tx::ActiveRuleTransaction {
            info: info.clone(),
            previous_rules,
            cancel_handle,
        });
        Ok(info)
    }
    /// Roll back an active temporary rule transaction immediately, removing newly added rules and
    /// restoring any rules it overwrote.
    pub async fn rollback_rule_transaction_from(
        &self,
        actor: AuditActor,
        transaction_id: &str,
    ) -> Result<services::rule_tx::RuleTransactionRollback, String> {
        let tx = {
            let mut guard = self
                .rules
                .rule_transactions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(transaction_id)
        }
        .ok_or_else(|| format!("Rule transaction not found: {transaction_id}"))?;

        let current = self.get_rules().await;
        let (restored, summary) = services::rule_tx::apply_transaction_rollback(&current, &tx);
        self.set_rules_from(
            actor,
            "rule.tx.rollback",
            transaction_id.to_string(),
            json!({
                "removed_rule_ids": summary.removed_rule_ids,
                "restored_rule_ids": summary.restored_rule_ids,
            }),
            restored,
        )
        .await?;
        Ok(summary)
    }
    /// Promote an active temporary rule transaction to permanent by cancelling its auto-rollback.
    pub async fn commit_rule_transaction_from(
        &self,
        actor: AuditActor,
        transaction_id: &str,
    ) -> Result<services::rule_tx::RuleTransactionInfo, String> {
        let tx = {
            let mut guard = self
                .rules
                .rule_transactions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(transaction_id)
        }
        .ok_or_else(|| format!("Rule transaction not found: {transaction_id}"))?;

        self.record_audit_event(AuditEvent::new(
            actor,
            AuditEventKind::RuleChanged,
            transaction_id.to_string(),
            AuditOutcome::Success,
            json!({
                "operation": "rule.tx.commit",
                "rule_ids": tx.info.rule_ids,
            }),
        ));
        Ok(tx.info)
    }
    /// List currently active temporary rule transactions.
    pub fn list_rule_transactions(&self) -> Vec<services::rule_tx::RuleTransactionInfo> {
        let guard = self
            .rules
            .rule_transactions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.list()
    }
}
