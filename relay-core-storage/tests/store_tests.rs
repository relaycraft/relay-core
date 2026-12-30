use relay_core_storage::store::{AuditEventRecord, Store};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_DB_COUNTER: AtomicU64 = AtomicU64::new(0);

fn sqlite_url() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock drift")
        .as_nanos();
    let pid = std::process::id();
    let seq = TEST_DB_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_dir = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("test-dbs");
    std::fs::create_dir_all(&db_dir).expect("create test db dir");
    let db_path = db_dir.join(format!(
        "relay-core-storage-test-{}-{}-{}.db",
        pid, nanos, seq
    ));
    format!("sqlite://{}?mode=rwc", db_path.display())
}

#[tokio::test]
async fn test_rule_crud_and_replace() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");

    store
        .save_rule("rule-1", &json!({"name":"first","priority":1}))
        .await
        .expect("save rule-1 failed");
    store
        .save_rule("rule-2", &json!({"name":"second","priority":2}))
        .await
        .expect("save rule-2 failed");

    let mut rules = store.load_rules().await.expect("load rules failed");
    rules.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].0, "rule-1");
    assert_eq!(rules[1].0, "rule-2");

    store
        .delete_rule("rule-1")
        .await
        .expect("delete rule-1 failed");
    let rules = store.load_rules().await.expect("load after delete failed");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].0, "rule-2");

    let replacement = vec![
        ("rule-3".to_string(), json!({"name":"third"})),
        ("rule-4".to_string(), json!({"name":"fourth"})),
    ];
    store
        .replace_rules(&replacement)
        .await
        .expect("replace rules failed");

    let mut rules = store.load_rules().await.expect("load after replace failed");
    rules.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].0, "rule-3");
    assert_eq!(rules[1].0, "rule-4");
}

#[tokio::test]
async fn test_delete_rule_nonexistent_is_idempotent() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");

    store
        .delete_rule("rule-missing")
        .await
        .expect("delete on missing row should not fail");
    let rules = store.load_rules().await.expect("load rules failed");
    assert!(rules.is_empty(), "table should remain empty");
}

#[tokio::test]
async fn test_save_rule_upsert_updates_existing_row() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");

    store
        .save_rule("rule-upsert", &json!({"name":"v1","priority":1}))
        .await
        .expect("first save failed");
    store
        .save_rule("rule-upsert", &json!({"name":"v2","priority":99}))
        .await
        .expect("upsert save failed");

    let rules = store.load_rules().await.expect("load rules failed");
    assert_eq!(rules.len(), 1, "upsert should keep single row for same id");
    assert_eq!(rules[0].0, "rule-upsert");
    assert_eq!(rules[0].1["name"], "v2");
    assert_eq!(rules[0].1["priority"], 99);
}

#[tokio::test]
async fn test_replace_rules_with_empty_clears_table() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");

    store
        .save_rule("rule-a", &json!({"name":"a"}))
        .await
        .expect("save rule-a failed");
    store
        .save_rule("rule-b", &json!({"name":"b"}))
        .await
        .expect("save rule-b failed");

    store
        .replace_rules(&[])
        .await
        .expect("replace with empty failed");
    let rules = store.load_rules().await.expect("load rules failed");
    assert!(
        rules.is_empty(),
        "replace with empty should clear all rules"
    );
}

#[tokio::test]
async fn test_replace_rules_failure_rolls_back_previous_data() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");
    store
        .save_rule("rule-existing", &json!({"name":"existing"}))
        .await
        .expect("seed save failed");

    let replacement = vec![
        ("rule-dup".to_string(), json!({"name":"a"})),
        ("rule-dup".to_string(), json!({"name":"b"})),
    ];
    let result = store.replace_rules(&replacement).await;
    assert!(result.is_err(), "duplicate ids in replacement should fail");

    let rules = store.load_rules().await.expect("load rules failed");
    assert_eq!(rules.len(), 1, "failed replace should rollback transaction");
    assert_eq!(rules[0].0, "rule-existing");
    assert_eq!(rules[0].1["name"], "existing");
}

#[tokio::test]
async fn test_concurrent_rule_writes() {
    let store = Arc::new(Store::connect(&sqlite_url()).await.expect("connect failed"));
    store.init().await.expect("init failed");

    let mut handles = Vec::new();
    for i in 0..20u32 {
        let store = Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            let id = format!("rule-{}", i);
            let payload = json!({ "idx": i, "active": true });
            store.save_rule(&id, &payload).await
        }));
    }

    for handle in handles {
        handle
            .await
            .expect("task join failed")
            .expect("save rule failed");
    }

    let rules = store.load_rules().await.expect("load rules failed");
    assert_eq!(
        rules.len(),
        20,
        "all concurrently written rules should exist"
    );
}

#[tokio::test]
async fn test_concurrent_upsert_same_rule_id_keeps_single_record() {
    let store = Arc::new(Store::connect(&sqlite_url()).await.expect("connect failed"));
    store.init().await.expect("init failed");

    let mut handles = Vec::new();
    for i in 0..16u32 {
        let store = Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            let payload = json!({ "idx": i, "active": true });
            store.save_rule("rule-shared", &payload).await
        }));
    }

    for handle in handles {
        handle
            .await
            .expect("task join failed")
            .expect("save rule failed");
    }

    let rules = store.load_rules().await.expect("load rules failed");
    assert_eq!(
        rules.len(),
        1,
        "same id concurrent upsert should keep one row"
    );
    assert_eq!(rules[0].0, "rule-shared");
    let idx = rules[0].1["idx"].as_u64().expect("idx should be numeric");
    assert!(idx < 16, "final idx should come from one concurrent writer");
}

#[tokio::test]
async fn test_save_flow_conflict_behavior() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");

    store
        .save_flow("flow-1", &json!({"url":"http://example.com"}))
        .await
        .expect("first save_flow failed");

    let second = store
        .save_flow("flow-1", &json!({"url":"http://example.com/updated"}))
        .await;

    assert!(
        second.is_err(),
        "save_flow currently uses INSERT and should fail on duplicate id"
    );
}

#[tokio::test]
async fn test_concurrent_save_flow_same_id_only_one_succeeds() {
    let store = Arc::new(Store::connect(&sqlite_url()).await.expect("connect failed"));
    store.init().await.expect("init failed");

    let mut handles = Vec::new();
    for i in 0..12u32 {
        let store = Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            store
                .save_flow(
                    "flow-shared",
                    &json!({"idx": i, "url":"http://example.com"}),
                )
                .await
        }));
    }

    let mut ok_count = 0usize;
    let mut err_count = 0usize;
    for handle in handles {
        match handle.await.expect("task join failed") {
            Ok(_) => ok_count += 1,
            Err(_) => err_count += 1,
        }
    }

    assert_eq!(
        ok_count, 1,
        "primary key constraint should allow only one successful insert"
    );
    assert_eq!(err_count, 11, "remaining concurrent inserts should fail");
}

#[tokio::test]
async fn test_audit_event_save_and_query_with_filters() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");

    store
        .save_audit_event(AuditEventRecord {
            id: "audit-1",
            timestamp_ms: 1_700_000_000_000,
            actor: "http",
            kind: "rule_changed",
            target: "rule-1",
            outcome: "success",
            content: &json!({
                "id":"audit-1",
                "timestamp_ms":1_700_000_000_000u64,
                "actor":"http",
                "kind":"rule_changed",
                "target":"rule-1",
                "outcome":"success",
                "details":{"k":"v1"}
            }),
        })
        .await
        .expect("save audit-1 failed");
    store
        .save_audit_event(AuditEventRecord {
            id: "audit-2",
            timestamp_ms: 1_700_000_000_100,
            actor: "probe",
            kind: "policy_updated",
            target: "policy",
            outcome: "failed",
            content: &json!({
                "id":"audit-2",
                "timestamp_ms":1_700_000_000_100u64,
                "actor":"probe",
                "kind":"policy_updated",
                "target":"policy",
                "outcome":"failed",
                "details":{"k":"v2"}
            }),
        })
        .await
        .expect("save audit-2 failed");

    let all = store
        .query_audit_events(None, None, None, None, None, 50)
        .await
        .expect("query all failed");
    assert_eq!(all.len(), 2);
    assert_eq!(all[0]["id"], "audit-2");
    assert_eq!(all[1]["id"], "audit-1");

    let filtered = store
        .query_audit_events(
            Some(1_700_000_000_050),
            None,
            Some("probe"),
            Some("policy_updated"),
            Some("failed"),
            10,
        )
        .await
        .expect("query filtered failed");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0]["id"], "audit-2");
}

#[tokio::test]
async fn test_flow_upsert_and_load_roundtrip() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");

    store
        .upsert_flow("flow-1", &json!({"id":"flow-1","step":1}))
        .await
        .expect("first upsert failed");
    store
        .upsert_flow("flow-1", &json!({"id":"flow-1","step":2}))
        .await
        .expect("second upsert failed");

    let loaded = store
        .load_flow("flow-1")
        .await
        .expect("load flow failed")
        .expect("flow should exist");
    assert_eq!(loaded["step"], 2);
}

#[tokio::test]
async fn test_flow_summary_query_with_offset_and_filters() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");

    store
        .upsert_flow_summary(&relay_core_api::modification::FlowSummary {
            id: "flow-1".to_string(),
            method: "GET".to_string(),
            url: "http://a.example.com/a".to_string(),
            host: "a.example.com".to_string(),
            path: "/a".to_string(),
            status: Some(200),
            duration_ms: Some(10),
            tags: vec![],
            start_time_ms: 1000,
            has_error: false,
            is_websocket: false,
            grpc_status: None,
            grpc_message: None,
        })
        .await
        .expect("upsert summary 1 failed");
    store
        .upsert_flow_summary(&relay_core_api::modification::FlowSummary {
            id: "flow-2".to_string(),
            method: "POST".to_string(),
            url: "http://a.example.com/b".to_string(),
            host: "a.example.com".to_string(),
            path: "/b".to_string(),
            status: Some(503),
            duration_ms: Some(20),
            tags: vec!["error".to_string()],
            start_time_ms: 2000,
            has_error: true,
            is_websocket: false,
            grpc_status: None,
            grpc_message: None,
        })
        .await
        .expect("upsert summary 2 failed");
    store
        .upsert_flow_summary(&relay_core_api::modification::FlowSummary {
            id: "flow-3".to_string(),
            method: "GET".to_string(),
            url: "ws://ws.example.com/socket".to_string(),
            host: "ws.example.com".to_string(),
            path: "/socket".to_string(),
            status: Some(101),
            duration_ms: Some(30),
            tags: vec![],
            start_time_ms: 3000,
            has_error: false,
            is_websocket: true,
            grpc_status: None,
            grpc_message: None,
        })
        .await
        .expect("upsert summary 3 failed");

    let page = store
        .query_flow_summaries(&relay_core_api::modification::FlowQuery {
            host: Some("example.com".to_string()),
            path_contains: None,
            method: None,
            status_min: None,
            status_max: None,
            has_error: None,
            is_websocket: None,
            limit: Some(1),
            offset: Some(1),
            include_connect: false,
        })
        .await
        .expect("query page failed");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].id, "flow-2");

    let errored = store
        .query_flow_summaries(&relay_core_api::modification::FlowQuery {
            host: Some("a.example.com".to_string()),
            path_contains: None,
            method: None,
            status_min: Some(500),
            status_max: None,
            has_error: Some(true),
            is_websocket: Some(false),
            limit: Some(10),
            offset: Some(0),
            include_connect: false,
        })
        .await
        .expect("query filters failed");
    assert_eq!(errored.len(), 1);
    assert_eq!(errored[0].id, "flow-2");
}

// ── Schema versioning and migrations (§24.8) ────────────────────────────────────────
//
// Every schema statement is `CREATE TABLE IF NOT EXISTS`, so an existing database was silently left
// on its old shape: a new column could never appear, and nothing recorded which shape a file was in.

#[tokio::test]
async fn test_fresh_database_reports_the_current_schema_version() {
    let store = Store::connect(&sqlite_url()).await.expect("connect");
    store.init().await.expect("init");

    assert_eq!(
        store.schema_version().await.expect("version"),
        relay_core_storage::store::SCHEMA_VERSION,
        "a freshly initialised database must be stamped with the current schema version"
    );
}

#[tokio::test]
async fn test_migration_is_idempotent() {
    let store = Store::connect(&sqlite_url()).await.expect("connect");
    store.init().await.expect("init");
    let after_first = store.schema_version().await.expect("version");

    // Re-running init and migrate must not advance or corrupt anything.
    store.init().await.expect("re-init");
    store.migrate().await.expect("re-migrate");

    assert_eq!(store.schema_version().await.expect("version"), after_first);
}

/// A database written before versioning existed reports 0. Opening it must bring it forward rather
/// than leaving it stranded.
#[tokio::test]
async fn test_unversioned_database_is_migrated_forward() {
    let url = sqlite_url();

    // Build a database the way the old code would have: schema present, no version recorded.
    {
        let store = Store::connect(&url).await.expect("connect");
        store.init().await.expect("init");
        sqlx::query("PRAGMA user_version = 0;")
            .execute(store.pool_for_tests())
            .await
            .expect("reset version");
        assert_eq!(store.schema_version().await.expect("version"), 0);
    }

    // Re-opening it must migrate forward to the current version.
    let reopened = Store::connect(&url).await.expect("reconnect");
    reopened.init().await.expect("init on legacy db");

    assert_eq!(
        reopened.schema_version().await.expect("version"),
        relay_core_storage::store::SCHEMA_VERSION,
        "a pre-versioning database must be brought up to the current version, not left behind"
    );
}

/// A file written by a newer build must be refused rather than silently reshaped.
#[tokio::test]
async fn test_future_schema_version_is_refused() {
    let url = sqlite_url();
    let store = Store::connect(&url).await.expect("connect");
    store.init().await.expect("init");

    sqlx::query(&format!(
        "PRAGMA user_version = {};",
        relay_core_storage::store::SCHEMA_VERSION + 1
    ))
    .execute(store.pool_for_tests())
    .await
    .expect("stamp future version");

    let err = store
        .migrate()
        .await
        .expect_err("a newer schema version must be refused");
    let msg = err.to_string();
    assert!(
        msg.contains("newer"),
        "the error must explain the version mismatch, got: {msg}"
    );
}

// ── Retention (§24.8) ───────────────────────────────────────────────────────────────
//
// Nothing pruned the database: flows, summaries and audit events grew for the life of the file.

async fn seed_flow(store: &Store, id: &str, created_at: i64) {
    store
        .upsert_flow(id, &json!({"id": id, "start_time": "2026-01-01T00:00:00Z"}))
        .await
        .expect("upsert flow");
    // `upsert_flow` stamps created_at itself, so set the timestamp explicitly to age the row.
    sqlx::query("UPDATE flows SET created_at = ? WHERE id = ?;")
        .bind(created_at)
        .bind(id)
        .execute(store.pool_for_tests())
        .await
        .expect("age flow");
}

#[tokio::test]
async fn test_unbounded_policy_deletes_nothing() {
    let store = Store::connect(&sqlite_url()).await.expect("connect");
    store.init().await.expect("init");
    for i in 0..5 {
        seed_flow(&store, &format!("f{i}"), 1_700_000_000 + i).await;
    }

    let pruned = store
        .prune(relay_core_storage::RetentionPolicy::unbounded())
        .await
        .expect("prune");

    assert_eq!(
        pruned.total(),
        0,
        "an unbounded policy must keep everything"
    );
    assert_eq!(store.count_flows().await.expect("count"), 5);
}

#[tokio::test]
async fn test_max_flows_keeps_the_newest() {
    let store = Store::connect(&sqlite_url()).await.expect("connect");
    store.init().await.expect("init");
    for i in 0..5 {
        seed_flow(&store, &format!("f{i}"), 1_700_000_000 + i).await;
    }

    let pruned = store
        .prune(relay_core_storage::RetentionPolicy {
            max_flows: Some(2),
            ..Default::default()
        })
        .await
        .expect("prune");

    assert_eq!(pruned.flows, 3, "three of five flows should be evicted");
    assert_eq!(store.count_flows().await.expect("count"), 2);

    // The survivors must be the most recent ones, not an arbitrary two.
    assert!(
        store.load_flow("f4").await.expect("load").is_some(),
        "the newest flow must survive"
    );
    assert!(
        store.load_flow("f0").await.expect("load").is_none(),
        "the oldest flow must be evicted"
    );
}

#[tokio::test]
async fn test_max_age_evicts_expired_flows_only() {
    let store = Store::connect(&sqlite_url()).await.expect("connect");
    store.init().await.expect("init");

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    seed_flow(&store, "ancient", now - 10_000).await;
    seed_flow(&store, "recent", now - 10).await;

    let pruned = store
        .prune(relay_core_storage::RetentionPolicy {
            max_age_secs: Some(3600),
            ..Default::default()
        })
        .await
        .expect("prune");

    assert_eq!(pruned.flows, 1, "only the expired flow should be evicted");
    assert!(store.load_flow("ancient").await.expect("load").is_none());
    assert!(store.load_flow("recent").await.expect("load").is_some());
}

#[tokio::test]
async fn test_audit_retention_is_bounded_separately_from_traffic() {
    let store = Store::connect(&sqlite_url()).await.expect("connect");
    store.init().await.expect("init");

    for i in 0..4u64 {
        store
            .save_audit_event(AuditEventRecord {
                id: &format!("a{i}"),
                timestamp_ms: 1_700_000_000_000 + i,
                actor: "test",
                kind: "RuleChanged",
                target: "t",
                outcome: "Success",
                content: &json!({}),
            })
            .await
            .expect("audit");
    }
    // Traffic history must not be affected by an audit-only bound.
    seed_flow(&store, "keepme", 1_700_000_000).await;

    store
        .prune(relay_core_storage::RetentionPolicy {
            max_audit_events: Some(1),
            ..Default::default()
        })
        .await
        .expect("prune");

    assert_eq!(store.count_audit_events().await.expect("count"), 1);
    assert_eq!(
        store.count_flows().await.expect("count"),
        1,
        "an audit bound must not evict traffic history"
    );
}

// ── The stored query must agree with the in-memory matcher ──────────────────────────
//
// `flow_matches_filter` compares a filter against the same fields with `str::contains`, so `%`
// and `_` are ordinary characters there. SQLite `LIKE` gives them wildcard meaning, so an
// unescaped filter returned a superset of what the live list showed.

fn summary(id: &str, host: &str, start_time_ms: i64) -> relay_core_api::modification::FlowSummary {
    relay_core_api::modification::FlowSummary {
        id: id.to_string(),
        method: "GET".to_string(),
        url: format!("http://{host}/p"),
        host: host.to_string(),
        path: "/p".to_string(),
        status: Some(200),
        duration_ms: Some(1),
        tags: vec![],
        start_time_ms,
        has_error: false,
        is_websocket: false,
        grpc_status: None,
        grpc_message: None,
    }
}

fn host_query(host: &str) -> relay_core_api::modification::FlowQuery {
    relay_core_api::modification::FlowQuery {
        host: Some(host.to_string()),
        path_contains: None,
        method: None,
        status_min: None,
        status_max: None,
        has_error: None,
        is_websocket: None,
        include_connect: false,
        limit: Some(50),
        offset: Some(0),
    }
}

async fn store_with(summaries: &[relay_core_api::modification::FlowSummary]) -> Store {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");
    for summary in summaries {
        store
            .upsert_flow_summary(summary)
            .await
            .expect("upsert summary failed");
    }
    store
}

#[tokio::test]
async fn test_host_filter_matches_like_metacharacters_literally() {
    let store = store_with(&[
        summary("percent-literal", "a%b.example.com", 1000),
        summary("percent-wildcard", "axxb.example.com", 2000),
        summary("underscore-literal", "a_b.example.com", 3000),
        summary("underscore-wildcard", "axb.example.com", 4000),
        summary("backslash-literal", "a\\b.example.com", 5000),
    ])
    .await;

    for (filter, expected) in [
        ("a%b.example.com", "percent-literal"),
        ("a_b.example.com", "underscore-literal"),
        ("a\\b.example.com", "backslash-literal"),
    ] {
        let page = store
            .query_flow_summaries(&host_query(filter))
            .await
            .expect("query failed");
        let ids: Vec<&str> = page.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![expected],
            "filter {filter:?} must be a literal substring match, not a LIKE pattern"
        );
    }

    // A substring of the literal host still matches.
    let page = store
        .query_flow_summaries(&host_query("%b.example"))
        .await
        .expect("query failed");
    assert_eq!(
        page.len(),
        1,
        "a filter with wildcards is still a substring"
    );
    assert_eq!(page[0].id, "percent-literal");
}

#[tokio::test]
async fn test_equal_start_times_keep_a_stable_capture_order() {
    let store = store_with(&[
        summary("first", "a.example.com", 7000),
        summary("second", "a.example.com", 7000),
        summary("third", "a.example.com", 7000),
    ])
    .await;

    let ids: Vec<String> = store
        .query_flow_summaries(&host_query("a.example.com"))
        .await
        .expect("query failed")
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(
        ids,
        vec!["first", "second", "third"],
        "equal start times must fall back to capture order instead of an arbitrary one"
    );

    // Paging over a tie group must neither drop nor repeat a row.
    let mut paged = Vec::new();
    for offset in [0, 1, 2] {
        let mut query = host_query("a.example.com");
        query.limit = Some(1);
        query.offset = Some(offset);
        let page = store
            .query_flow_summaries(&query)
            .await
            .expect("paged query failed");
        assert_eq!(page.len(), 1, "offset {offset} must still return a row");
        paged.push(page[0].id.clone());
    }
    assert_eq!(paged, vec!["first", "second", "third"]);
}

// ── Tunnels in a stored history (§4-1) ──────────────────────────────────────────────
//
// The live filter leaves CONNECT flows out of a request list unless asked (see
// `flow_matches_query`). A persisted history has to answer the same way, or a page loaded from
// SQLite would contain rows the live list hides — the two would disagree about what "the flows"
// means, and paging over the difference would neither drop consistently nor repeat consistently.

#[tokio::test]
async fn test_stored_tunnels_are_hidden_unless_asked_for() {
    let store = Store::connect(&sqlite_url()).await.expect("connect failed");
    store.init().await.expect("init failed");

    store
        .upsert_flow_summary(&summary("req-1", "a.example.com", 1000))
        .await
        .expect("upsert request");
    let mut tunnel = summary("tunnel-1", "a.example.com", 2000);
    tunnel.method = "CONNECT".to_string();
    tunnel.tags = vec!["connect".to_string()];
    store
        .upsert_flow_summary(&tunnel)
        .await
        .expect("upsert tunnel");

    let all = relay_core_api::modification::FlowQuery {
        limit: Some(50),
        offset: Some(0),
        ..Default::default()
    };
    let listed = store.query_flow_summaries(&all).await.expect("query");
    assert_eq!(
        listed.len(),
        1,
        "a stored list must show the request, not the tunnel: {listed:?}"
    );
    assert_eq!(listed[0].id, "req-1");

    let asked = relay_core_api::modification::FlowQuery {
        include_connect: true,
        ..all.clone()
    };
    let with_tunnels = store.query_flow_summaries(&asked).await.expect("query");
    assert_eq!(
        with_tunnels.len(),
        2,
        "asking for tunnels must reach them: {with_tunnels:?}"
    );
}

/// A history written before `is_connect` existed must not lose its tunnels from the opt-in list.
#[tokio::test]
async fn test_migration_backfills_tunnels_from_the_stored_summary() {
    let url = sqlite_url();
    let store = Store::connect(&url).await.expect("connect failed");
    store.init().await.expect("init failed");

    let mut tunnel = summary("tunnel-old", "old.example.com", 1000);
    tunnel.method = "CONNECT".to_string();
    tunnel.tags = vec!["connect".to_string()];
    store
        .upsert_flow_summary(&tunnel)
        .await
        .expect("upsert tunnel");

    // Simulate the pre-migration state: the column exists but was never populated, and the file
    // still claims to be on version 1.
    sqlx::query("UPDATE flow_summaries SET is_connect = 0;")
        .execute(store.pool_for_tests())
        .await
        .expect("clear column");
    sqlx::query("PRAGMA user_version = 1;")
        .execute(store.pool_for_tests())
        .await
        .expect("stamp version 1");

    store.migrate().await.expect("migrate forward");

    let asked = relay_core_api::modification::FlowQuery {
        include_connect: true,
        limit: Some(50),
        offset: Some(0),
        ..Default::default()
    };
    let rows = store.query_flow_summaries(&asked).await.expect("query");
    assert_eq!(
        rows.len(),
        1,
        "the migration must recognise the tunnel already in the file, not only future writes"
    );
    assert_eq!(rows[0].id, "tunnel-old");
}

// ── Lazy Body storage (SCHEMA_VERSION = 3) ─────────────────────────────────────────

#[tokio::test]
async fn test_lazy_body_externalizes_large_bodies_and_hydrates_on_load() {
    let store = Store::connect(&sqlite_url()).await.expect("connect");
    store.init().await.expect("init");
    assert_eq!(
        store.schema_version().await.unwrap(),
        relay_core_storage::store::SCHEMA_VERSION
    );

    let big_req = "R".repeat(relay_core_storage::store::LAZY_BODY_THRESHOLD_BYTES + 128);
    let big_resp = "S".repeat(relay_core_storage::store::LAZY_BODY_THRESHOLD_BYTES + 512);
    let flow = json!({
        "id": "lazy-1",
        "layer": {
            "type": "Http",
            "data": {
                "request": {
                    "method": "POST",
                    "body": { "encoding": "utf-8", "content": big_req, "size": big_req.len() }
                },
                "response": {
                    "status": 200,
                    "body": { "encoding": "base64", "content": big_resp, "size": big_resp.len() }
                }
            }
        }
    });

    store.upsert_flow("lazy-1", &flow).await.expect("upsert");
    assert_eq!(
        store.count_flow_bodies().await.unwrap(),
        2,
        "both request and response bodies above threshold must live in flow_bodies"
    );

    // Metadata read keeps flows row lightweight without the payload bytes.
    let meta = store.load_flow_metadata("lazy-1").await.unwrap().unwrap();
    assert_eq!(
        meta["layer"]["data"]["request"]["body"]["encoding"],
        "__lazy__"
    );
    assert_eq!(meta["layer"]["data"]["request"]["body"]["content"], "");
    assert_eq!(
        meta["layer"]["data"]["response"]["body"]["size"],
        big_resp.len()
    );

    // Full load transparently hydrates both bodies identically to what was saved.
    let loaded = store.load_flow("lazy-1").await.unwrap().unwrap();
    assert_eq!(
        loaded["layer"]["data"]["request"]["body"]["encoding"],
        "utf-8"
    );
    assert_eq!(
        loaded["layer"]["data"]["request"]["body"]["content"],
        big_req
    );
    assert_eq!(
        loaded["layer"]["data"]["response"]["body"]["encoding"],
        "base64"
    );
    assert_eq!(
        loaded["layer"]["data"]["response"]["body"]["content"],
        big_resp
    );
}

#[tokio::test]
async fn test_lazy_body_cascades_on_prune_clear_and_retroactive_redaction() {
    let store = Store::connect(&sqlite_url()).await.expect("connect");
    store.init().await.expect("init");

    let secret_body = format!(
        "secret-token-{}",
        "A".repeat(relay_core_storage::store::LAZY_BODY_THRESHOLD_BYTES)
    );
    let mk = |id: &str| {
        json!({
            "id": id,
            "layer": {
                "type": "Http",
                "data": {
                    "request": { "method": "GET", "body": null },
                    "response": {
                        "status": 200,
                        "body": { "encoding": "utf-8", "content": secret_body, "size": secret_body.len() }
                    }
                }
            }
        })
    };

    store.upsert_flow("f-1", &mk("f-1")).await.unwrap();
    store.upsert_flow("f-2", &mk("f-2")).await.unwrap();
    assert_eq!(store.count_flow_bodies().await.unwrap(), 2);

    // Retroactive redaction must hydrate, redact, and rewrite flow_bodies on disk!
    let changed = store
        .redact_existing_flows(|val| {
            let mut next = val.clone();
            if let Some(body) = next
                .pointer_mut("/layer/data/response/body")
                .and_then(|v| v.as_object_mut())
                && let Some(c) = body.get("content").and_then(|v| v.as_str())
                && c.contains("secret-token-")
            {
                let replaced = c.replace("secret-token-", "[REDACTED]-");
                body.insert("content".to_string(), json!(replaced));
            }
            next
        })
        .await
        .expect("redact_existing_flows");
    assert_eq!(changed, 2);

    let loaded = store.load_flow("f-1").await.unwrap().unwrap();
    let content = loaded["layer"]["data"]["response"]["body"]["content"]
        .as_str()
        .unwrap();
    assert!(
        content.starts_with("[REDACTED]-") && !content.contains("secret-token-"),
        "externalized body must be redacted on disk"
    );

    // Prune to 1 flow -> flow_bodies must cascade to 1 row (no orphans).
    let pruned = store
        .prune(relay_core_storage::RetentionPolicy {
            max_flows: Some(1),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(pruned.flows, 1);
    assert_eq!(store.count_flow_bodies().await.unwrap(), 1);

    // Clear captured flows -> flow_bodies must drop to 0 rows.
    store.clear_captured_flows().await.unwrap();
    assert_eq!(store.count_flow_bodies().await.unwrap(), 0);
}

#[tokio::test]
async fn test_v2_database_migrates_forward_to_v3_and_preserves_inline_flows() {
    let store = Store::connect(&sqlite_url()).await.expect("connect");
    store.init().await.expect("init");

    // Simulate a legacy v2 DB: drop flow_bodies, stamp user_version=2, insert an inline flow directly.
    sqlx::query("DROP TABLE flow_bodies;")
        .execute(store.pool_for_tests())
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 2;")
        .execute(store.pool_for_tests())
        .await
        .unwrap();

    let legacy_inline = json!({
        "id": "legacy-v2",
        "layer": {
            "type": "Http",
            "data": {
                "request": { "method": "GET", "body": null },
                "response": {
                    "status": 200,
                    "body": { "encoding": "utf-8", "content": "X".repeat(6000), "size": 6000 }
                }
            }
        }
    });
    sqlx::query("INSERT INTO flows (id, content, created_at) VALUES (?, ?, ?);")
        .bind("legacy-v2")
        .bind(&legacy_inline)
        .bind(1_700_000_000i64)
        .execute(store.pool_for_tests())
        .await
        .unwrap();

    // Rolling forward migrates v2 -> v3 cleanly and legacy inline flows stay readable.
    store.migrate().await.expect("migrate v2 -> v3");
    assert_eq!(store.schema_version().await.unwrap(), 3);
    let loaded = store.load_flow("legacy-v2").await.unwrap().unwrap();
    assert_eq!(
        loaded["layer"]["data"]["response"]["body"]["content"]
            .as_str()
            .unwrap()
            .len(),
        6000
    );
}
