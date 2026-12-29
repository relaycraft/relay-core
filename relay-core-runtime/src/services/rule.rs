use crate::CoreState;
use crate::audit::AuditActor;
use crate::rule::{InterceptRuleConfig, MockResponseRuleConfig};
use crate::services::rule_tx::{RuleTransactionInfo, RuleTransactionRollback};
use async_trait::async_trait;
use relay_core_lib::rule::Rule;
use relay_core_lib::rule::engine::RuleEngine;
use serde_json::Value;
use std::sync::Arc;

#[async_trait]
pub trait RuleService: Send + Sync {
    async fn get_rules(&self) -> Vec<Rule>;

    /// Record that a rule action failed while executing.
    ///
    /// The rule engine already knew this and wrote it into a per-stage trace that every caller
    /// discards, so `relay_core_rule_exec_errors_total` had no producer anywhere and read as a
    /// permanent zero — a metric that looked healthy precisely because it was never wired.
    fn report_rule_exec_error(&self);
    async fn get_rule_engine(&self) -> Arc<RuleEngine>;
    async fn upsert_rule_from(
        &self,
        actor: AuditActor,
        operation: &str,
        target: String,
        details: Value,
        rule: Rule,
    ) -> Result<(), String>;
    async fn delete_rule_from(
        &self,
        actor: AuditActor,
        operation: &str,
        target: String,
        details: Value,
        rule_id: &str,
    ) -> Result<bool, String>;
    async fn create_mock_response_rule_from(
        &self,
        actor: AuditActor,
        target: String,
        details: Value,
        config: MockResponseRuleConfig,
    ) -> Result<String, String>;
    async fn create_intercept_rule_from(
        &self,
        actor: AuditActor,
        target: String,
        details: Value,
        config: InterceptRuleConfig,
    ) -> Result<String, String>;

    /// Apply a batch of temporary rules as a single transaction with optional TTL auto-rollback.
    async fn begin_rule_transaction_from(
        &self,
        _actor: AuditActor,
        _rules: Vec<Rule>,
        _ttl_secs: Option<u64>,
        _note: Option<String>,
    ) -> Result<RuleTransactionInfo, String> {
        Err("rule transactions are not supported by this host".to_string())
    }

    /// Roll back an active temporary rule transaction, removing added rules and restoring any
    /// overwritten rules.
    async fn rollback_rule_transaction_from(
        &self,
        _actor: AuditActor,
        _transaction_id: &str,
    ) -> Result<RuleTransactionRollback, String> {
        Err("rule transactions are not supported by this host".to_string())
    }

    /// Promote an active temporary rule transaction to permanent (cancels auto-rollback).
    async fn commit_rule_transaction_from(
        &self,
        _actor: AuditActor,
        _transaction_id: &str,
    ) -> Result<RuleTransactionInfo, String> {
        Err("rule transactions are not supported by this host".to_string())
    }

    /// List currently active temporary rule transactions.
    fn list_rule_transactions(&self) -> Vec<RuleTransactionInfo> {
        Vec::new()
    }
}

#[async_trait]
impl RuleService for CoreState {
    async fn get_rules(&self) -> Vec<Rule> {
        CoreState::get_rules(self).await
    }

    fn report_rule_exec_error(&self) {
        CoreState::report_rule_exec_error(self);
    }

    async fn get_rule_engine(&self) -> Arc<RuleEngine> {
        CoreState::get_rule_engine(self).await
    }

    async fn upsert_rule_from(
        &self,
        actor: AuditActor,
        operation: &str,
        target: String,
        details: Value,
        rule: Rule,
    ) -> Result<(), String> {
        CoreState::upsert_rule_from(self, actor, operation, target, details, rule).await
    }

    async fn delete_rule_from(
        &self,
        actor: AuditActor,
        operation: &str,
        target: String,
        details: Value,
        rule_id: &str,
    ) -> Result<bool, String> {
        CoreState::delete_rule_from(self, actor, operation, target, details, rule_id).await
    }

    async fn create_mock_response_rule_from(
        &self,
        actor: AuditActor,
        target: String,
        details: Value,
        config: MockResponseRuleConfig,
    ) -> Result<String, String> {
        CoreState::create_mock_response_rule_from(self, actor, target, details, config).await
    }

    async fn create_intercept_rule_from(
        &self,
        actor: AuditActor,
        target: String,
        details: Value,
        config: InterceptRuleConfig,
    ) -> Result<String, String> {
        CoreState::create_intercept_rule_from(self, actor, target, details, config).await
    }

    async fn begin_rule_transaction_from(
        &self,
        actor: AuditActor,
        rules: Vec<Rule>,
        ttl_secs: Option<u64>,
        note: Option<String>,
    ) -> Result<RuleTransactionInfo, String> {
        CoreState::begin_rule_transaction_from(self, actor, rules, ttl_secs, note).await
    }

    async fn rollback_rule_transaction_from(
        &self,
        actor: AuditActor,
        transaction_id: &str,
    ) -> Result<RuleTransactionRollback, String> {
        CoreState::rollback_rule_transaction_from(self, actor, transaction_id).await
    }

    async fn commit_rule_transaction_from(
        &self,
        actor: AuditActor,
        transaction_id: &str,
    ) -> Result<RuleTransactionInfo, String> {
        CoreState::commit_rule_transaction_from(self, actor, transaction_id).await
    }

    fn list_rule_transactions(&self) -> Vec<RuleTransactionInfo> {
        CoreState::list_rule_transactions(self)
    }
}
