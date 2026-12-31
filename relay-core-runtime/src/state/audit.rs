use crate::audit::{AuditActor, AuditEvent, AuditEventKind, AuditOutcome};
use crate::{CoreAuditQuery, CoreAuditSnapshot, CoreState, log_format};
use relay_core_storage::store::AuditEventRecord;
use std::sync::atomic::Ordering;
use tokio::sync::broadcast;

impl CoreState {
    pub fn audit_snapshot(&self, limit: usize) -> CoreAuditSnapshot {
        let events = self.recent_audit_events();
        let start = events.len().saturating_sub(limit);
        CoreAuditSnapshot {
            events: events.into_iter().skip(start).collect(),
        }
    }
    /// Audit events matching `query`, newest first.
    ///
    /// Persisted events and the in-memory tail are **merged**, because persistence is asynchronous:
    /// reading only the store means an event that happened a millisecond ago is invisible, and a
    /// caller that just caused it is told "nothing happened". The in-memory history also holds the
    /// newest events when no store is configured at all.
    pub async fn query_audit_snapshot(&self, query: CoreAuditQuery) -> CoreAuditSnapshot {
        let limit = query.limit.clamp(1, 500);

        let mut events: Vec<AuditEvent> = Vec::new();
        if let Some(store) = &self.store {
            let rows = store
                .query_audit_events(
                    query.since_ms,
                    query.until_ms,
                    query.actor.as_ref().map(AuditActor::as_str),
                    query.kind.as_ref().map(AuditEventKind::as_str),
                    query.outcome.as_ref().map(AuditOutcome::as_str),
                    // A store read is capped by the same limit, so the in-memory tail can be added
                    // without the result growing past what the caller asked for.
                    limit,
                )
                .await
                .unwrap_or_default();

            for row in rows {
                if let Ok(event) = serde_json::from_value::<AuditEvent>(row) {
                    events.push(event);
                }
            }
        }

        let mut in_memory: Vec<AuditEvent> = self
            .recent_audit_events()
            .into_iter()
            .filter(|event| {
                query
                    .since_ms
                    .map(|v| event.timestamp_ms >= v)
                    .unwrap_or(true)
            })
            .filter(|event| {
                query
                    .until_ms
                    .map(|v| event.timestamp_ms <= v)
                    .unwrap_or(true)
            })
            .filter(|event| {
                query
                    .actor
                    .as_ref()
                    .map(|v| &event.actor == v)
                    .unwrap_or(true)
            })
            .filter(|event| {
                query
                    .kind
                    .as_ref()
                    .map(|v| &event.kind == v)
                    .unwrap_or(true)
            })
            .filter(|event| {
                query
                    .outcome
                    .as_ref()
                    .map(|v| &event.outcome == v)
                    .unwrap_or(true)
            })
            .collect();

        // Oldest-to-newest in memory; reverse for the newest-first order callers expect.
        in_memory.reverse();
        events.extend(in_memory);

        // An event can be in both places once its write lands; keep one copy of each.
        let mut seen = std::collections::HashSet::new();
        events.retain(|event| seen.insert(event.id.clone()));

        events.sort_by_key(|event| std::cmp::Reverse(event.timestamp_ms));
        events.truncate(limit);

        CoreAuditSnapshot { events }
    }
    pub fn subscribe_audit_events(&self) -> broadcast::Receiver<AuditEvent> {
        self.audit.audit_broadcast_tx.subscribe()
    }
    pub fn record_audit_events_lagged(&self, skipped: u64) {
        self.audit
            .audit_events_lagged_total
            .fetch_add(skipped as usize, Ordering::Relaxed);
    }
    pub fn recent_audit_events(&self) -> Vec<AuditEvent> {
        self.audit
            .audit_history
            .lock()
            .map(|events| events.iter().cloned().collect())
            .unwrap_or_default()
    }
    pub(crate) fn record_audit_event(&self, event: AuditEvent) {
        const AUDIT_HISTORY_LIMIT: usize = 200;
        self.audit
            .audit_events_total
            .fetch_add(1, Ordering::Relaxed);
        if event.outcome == AuditOutcome::Failed {
            self.audit
                .audit_events_failed
                .fetch_add(1, Ordering::Relaxed);
        }

        let details = log_format::audit_details_log(&event.kind, &event.details);
        tracing::info!(
            target: "relay_core_audit",
            event_id = %event.id,
            actor = %event.actor.as_str(),
            kind = %event.kind.as_str(),
            target = %event.target,
            outcome = %event.outcome.as_str(),
            details = %details
        );

        if let Ok(mut history) = self.audit.audit_history.lock() {
            if history.len() >= AUDIT_HISTORY_LIMIT {
                history.pop_front();
            }
            history.push_back(event.clone());
        }

        if let Some(store) = self.store.clone() {
            let event_json = serde_json::to_value(&event).unwrap_or_default();
            let event_id = event.id.clone();
            let timestamp_ms = event.timestamp_ms;
            let actor = event.actor.as_str().to_string();
            let kind = event.kind.as_str().to_string();
            let target = event.target.clone();
            let outcome = event.outcome.as_str().to_string();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    if let Err(e) = store
                        .save_audit_event(AuditEventRecord {
                            id: &event_id,
                            timestamp_ms,
                            actor: &actor,
                            kind: &kind,
                            target: &target,
                            outcome: &outcome,
                            content: &event_json,
                        })
                        .await
                    {
                        tracing::error!("Failed to persist audit event: {}", e);
                    }
                });
            }
        }

        let _ = self.audit.audit_broadcast_tx.send(event);
    }
}
