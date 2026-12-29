//! Scoped temporary rule transactions with TTL auto-rollback and explicit commit/rollback
//! (roadmap §18).
//!
//! AI agents and interactive debugging sessions frequently need to inject temporary rules (mocks,
//! header overrides, faults) to test a hypothesis and guarantee cleanup afterward. Every
//! transaction snapshots any overwritten rule IDs so rolling back restores the exact previous rule
//! set rather than leaving orphaned or missing rules behind.

use relay_core_lib::rule::Rule;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::task::AbortHandle;

/// Default TTL applied by MCP when the caller does not specify one (5 minutes).
pub const DEFAULT_RULE_TX_TTL_SECS: u64 = 300;
/// Maximum allowed TTL (24 hours) so a temporary transaction cannot silently live forever.
pub const MAX_RULE_TX_TTL_SECS: u64 = 86_400;

/// Public snapshot of an active (or just-committed) temporary rule transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTransactionInfo {
    pub transaction_id: String,
    pub rule_ids: Vec<String>,
    pub overwritten_rule_ids: Vec<String>,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Summary returned when a temporary rule transaction is rolled back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTransactionRollback {
    pub transaction_id: String,
    pub removed_rule_ids: Vec<String>,
    pub restored_rule_ids: Vec<String>,
}

pub(crate) struct ActiveRuleTransaction {
    pub info: RuleTransactionInfo,
    pub previous_rules: HashMap<String, Rule>,
    pub cancel_handle: Option<AbortHandle>,
}

#[derive(Default)]
pub(crate) struct RuleTransactionRegistry {
    transactions: HashMap<String, ActiveRuleTransaction>,
}

impl RuleTransactionRegistry {
    pub fn insert(&mut self, tx: ActiveRuleTransaction) {
        self.transactions.insert(tx.info.transaction_id.clone(), tx);
    }

    pub fn remove(&mut self, tx_id: &str) -> Option<ActiveRuleTransaction> {
        let mut tx = self.transactions.remove(tx_id)?;
        if let Some(handle) = tx.cancel_handle.take() {
            handle.abort();
        }
        Some(tx)
    }

    /// Remove a transaction from within its own expiry task without aborting the running task.
    pub fn take_expired(&mut self, tx_id: &str) -> Option<ActiveRuleTransaction> {
        let mut tx = self.transactions.remove(tx_id)?;
        tx.cancel_handle = None;
        Some(tx)
    }

    pub fn list(&self) -> Vec<RuleTransactionInfo> {
        let mut items: Vec<RuleTransactionInfo> = self
            .transactions
            .values()
            .map(|tx| tx.info.clone())
            .collect();
        items.sort_by_key(|info| info.created_at_ms);
        items
    }
}

/// Validate a batch of transaction rules before mutating the rule store.
pub(crate) fn validate_transaction_batch(
    rules: &[Rule],
    ttl_secs: Option<u64>,
) -> Result<Option<u64>, String> {
    if rules.is_empty() {
        return Err("rule transaction must contain at least one rule".to_string());
    }
    let mut seen = HashSet::with_capacity(rules.len());
    for rule in rules {
        if !seen.insert(rule.id.as_str()) {
            return Err(format!(
                "duplicate rule id '{}' in rule transaction",
                rule.id
            ));
        }
    }
    match ttl_secs {
        None => Ok(None),
        Some(0) => Ok(None),
        Some(secs) if secs > MAX_RULE_TX_TTL_SECS => Err(format!(
            "ttl_secs ({secs}) exceeds maximum allowed ({MAX_RULE_TX_TTL_SECS})"
        )),
        Some(secs) => Ok(Some(secs)),
    }
}

pub(crate) struct StagedRuleTransaction {
    pub next_rules: Vec<Rule>,
    pub previous_rules: HashMap<String, Rule>,
    pub rule_ids: Vec<String>,
    pub overwritten_rule_ids: Vec<String>,
}

/// Build the next rule set and snapshot overwritten rules for a new transaction.
pub(crate) fn stage_transaction_rules(
    existing: &[Rule],
    incoming: Vec<Rule>,
) -> StagedRuleTransaction {
    let incoming_ids: HashSet<String> = incoming.iter().map(|r| r.id.clone()).collect();
    let mut previous_rules = HashMap::new();
    let mut overwritten_rule_ids = Vec::new();
    let mut next_rules = Vec::with_capacity(existing.len() + incoming.len());

    for rule in existing {
        if incoming_ids.contains(&rule.id) {
            overwritten_rule_ids.push(rule.id.clone());
            previous_rules.insert(rule.id.clone(), rule.clone());
        } else {
            next_rules.push(rule.clone());
        }
    }

    let rule_ids: Vec<String> = incoming.iter().map(|r| r.id.clone()).collect();
    next_rules.extend(incoming);
    StagedRuleTransaction {
        next_rules,
        previous_rules,
        rule_ids,
        overwritten_rule_ids,
    }
}

/// Compute the restored rule set when rolling back a transaction.
pub(crate) fn apply_transaction_rollback(
    current: &[Rule],
    tx: &ActiveRuleTransaction,
) -> (Vec<Rule>, RuleTransactionRollback) {
    let tx_ids: HashSet<&str> = tx.info.rule_ids.iter().map(String::as_str).collect();
    let mut next_rules: Vec<Rule> = current
        .iter()
        .filter(|r| !tx_ids.contains(r.id.as_str()))
        .cloned()
        .collect();

    let mut removed_rule_ids = Vec::new();
    let mut restored_rule_ids = Vec::new();

    for rule_id in &tx.info.rule_ids {
        if let Some(prev) = tx.previous_rules.get(rule_id) {
            next_rules.push(prev.clone());
            restored_rule_ids.push(rule_id.clone());
        } else {
            removed_rule_ids.push(rule_id.clone());
        }
    }

    let summary = RuleTransactionRollback {
        transaction_id: tx.info.transaction_id.clone(),
        removed_rule_ids,
        restored_rule_ids,
    };
    (next_rules, summary)
}

/// Build `RuleTransactionInfo` with epoch-millisecond timestamps.
pub(crate) fn make_transaction_info(
    transaction_id: String,
    rule_ids: Vec<String>,
    overwritten_rule_ids: Vec<String>,
    ttl_secs: Option<u64>,
    note: Option<String>,
) -> RuleTransactionInfo {
    let created_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let expires_at_ms =
        ttl_secs.map(|secs| created_at_ms.saturating_add(secs.saturating_mul(1000)));
    RuleTransactionInfo {
        transaction_id,
        rule_ids,
        overwritten_rule_ids,
        created_at_ms,
        expires_at_ms,
        ttl_secs,
        note,
    }
}
