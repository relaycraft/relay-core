use crate::CoreState;
use crate::state::events::{redact_flow, redact_flow_summary};
use relay_core_api::flow::Flow;
use relay_core_api::modification::FlowSummary;
use relay_core_api::policy::RedactionPolicy;
use relay_core_storage::store::Store;
use std::sync::atomic::Ordering;

pub(crate) fn storage_retention(
    retention: &relay_core_api::policy::RetentionPolicy,
) -> relay_core_storage::RetentionPolicy {
    relay_core_storage::RetentionPolicy {
        max_flows: retention.max_flows,
        max_age_secs: retention.max_age_secs,
        max_audit_events: retention.max_audit_events,
    }
}

/// Whether enabling redaction should rewrite history already persisted on disk.
///
/// Only the off → on transition: re-running the pass on every policy edit would rewrite the whole
/// database for changes that cannot have exposed anything new, and turning redaction *off* must
/// never rewrite (the user is asking to stop, not to lose data).
pub(crate) fn should_redact_history(was_enabled: bool, now_enabled: bool) -> bool {
    !was_enabled && now_enabled
}

impl CoreState {
    /// Retroactively apply the current redaction policy to history already on disk.
    ///
    /// Enabling redaction used to affect only new writes, so a database that had run without it kept
    /// its original secrets indefinitely. Returns how many rows were rewritten, and does nothing when
    /// redaction is disabled — a pass that would change nothing is not worth the IO.
    pub async fn redact_stored_history(&self) -> Option<u64> {
        let url = self.retention.db_url.clone()?;
        let policy = self.current_redaction_policy();
        if !policy.enabled {
            return Some(0);
        }

        let store = match Store::connect(&url).await {
            Ok(store) => store,
            Err(e) => {
                tracing::error!("Retroactive redaction: could not open the store: {}", e);
                return None;
            }
        };

        Self::redact_history_with(&store, &policy).await
    }
    /// Rewrite stored history under a redaction policy.
    ///
    /// Shared by the explicit [`CoreState::redact_stored_history`] entry point and by
    /// [`CoreState::update_policy_from`], which runs it the moment redaction is switched on —
    /// otherwise enabling redaction would only protect writes made *after* the switch, leaving every
    /// secret already on disk readable forever.
    pub(crate) async fn redact_history_with(
        store: &Store,
        policy: &RedactionPolicy,
    ) -> Option<u64> {
        if !policy.enabled {
            return Some(0);
        }

        // Reuse the exact helpers the output and persistence paths use, so the three cannot diverge.
        let flows = store
            .redact_existing_flows(|value| {
                match serde_json::from_value::<Flow>(value.clone()) {
                    Ok(flow) => serde_json::to_value(redact_flow(flow, policy)).unwrap_or_default(),
                    // Unreadable row: leave it untouched rather than replacing it with null.
                    Err(_) => value.clone(),
                }
            })
            .await;

        let summaries = store
            .redact_existing_flow_summaries(|value| {
                match serde_json::from_value::<FlowSummary>(value.clone()) {
                    Ok(summary) => serde_json::to_value(redact_flow_summary(summary, policy))
                        .unwrap_or_default(),
                    Err(_) => value.clone(),
                }
            })
            .await;

        match (flows, summaries) {
            (Ok(flows), Ok(summaries)) => {
                tracing::info!(
                    "Retroactive redaction rewrote {} flows and {} summaries",
                    flows,
                    summaries
                );
                Some(flows + summaries)
            }
            (Err(e), _) | (_, Err(e)) => {
                tracing::error!("Retroactive redaction failed: {}", e);
                None
            }
        }
    }
    /// Apply the policy's storage bounds.
    ///
    /// The default policy is already bounded. An unbounded value is written through as well, so a
    /// host can turn pruning off; the background task notices and skips the pass.
    pub(crate) fn apply_retention_from(&self, retention: &relay_core_api::policy::RetentionPolicy) {
        self.set_retention_policy(storage_retention(retention));
    }
    pub fn set_retention_policy(&self, policy: relay_core_storage::RetentionPolicy) {
        if let Ok(mut current) = self.retention.retention.write() {
            *current = policy;
        }
        self.ensure_retention_task();
    }
    /// Start the prune loop the first time a bound exists. Later updates only change the policy
    /// the loop already reads.
    pub(crate) fn ensure_retention_task(&self) {
        if self.retention_policy().is_unbounded() {
            return;
        }
        if self
            .retention
            .retention_task_started
            .swap(true, Ordering::Relaxed)
        {
            return;
        }
        self.spawn_retention_task();
    }
    /// The active retention policy.
    pub fn retention_policy(&self) -> relay_core_storage::RetentionPolicy {
        self.retention
            .retention
            .read()
            .map(|p| *p)
            .unwrap_or_else(|_| relay_core_storage::RetentionPolicy::unbounded())
    }
    /// Run one prune pass now, returning what was removed. Useful for tests and for an operator
    /// triggered cleanup.
    pub async fn prune_now(&self) -> Option<relay_core_storage::PrunedCounts> {
        let url = self.retention.db_url.clone()?;
        let policy = self.retention_policy();
        if policy.is_unbounded() {
            return None;
        }

        let store = match Store::connect(&url).await {
            Ok(store) => store,
            Err(e) => {
                tracing::error!("Retention: could not open the store: {}", e);
                return None;
            }
        };

        match store.prune(policy).await {
            Ok(counts) => {
                if counts.total() > 0 {
                    tracing::info!(
                        "Retention pruned {} flows, {} summaries, {} audit events",
                        counts.flows,
                        counts.flow_summaries,
                        counts.audit_events
                    );
                }
                Some(counts)
            }
            Err(e) => {
                tracing::error!("Retention prune failed: {}", e);
                None
            }
        }
    }
    fn spawn_retention_task(&self) {
        let Some(url) = self.retention.db_url.clone() else {
            return;
        };
        let retention = self.retention.retention.clone();

        tokio::spawn(async move {
            // A short initial delay avoids competing with startup, and the interval keeps the work
            // predictable rather than tied to traffic.
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(300));
            loop {
                ticker.tick().await;

                let policy = retention
                    .read()
                    .map(|p| *p)
                    .unwrap_or_else(|_| relay_core_storage::RetentionPolicy::unbounded());
                if policy.is_unbounded() {
                    continue;
                }

                match Store::connect(&url).await {
                    Ok(store) => {
                        if let Err(e) = store.prune(policy).await {
                            tracing::error!("Retention prune failed: {}", e);
                        }
                    }
                    Err(e) => tracing::error!("Retention: could not open the store: {}", e),
                }
            }
        });
    }
}
