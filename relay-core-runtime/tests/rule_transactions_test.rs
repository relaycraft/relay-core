//! Integration tests for scoped temporary rule transactions (roadmap §18).

use relay_core_lib::rule::model::{
    Action, Filter, Rule, RuleStage, RuleTermination, StringMatcher,
};
use relay_core_runtime::CoreState;
use relay_core_runtime::audit::AuditActor;
use std::time::Duration;

fn header_rule(id: &str, header_val: &str) -> Rule {
    Rule {
        id: id.to_string(),
        name: format!("rule-{id}"),
        active: true,
        stage: RuleStage::RequestHeaders,
        priority: 100,
        termination: RuleTermination::Continue,
        filter: Filter::Host(StringMatcher::Exact("api.example.com".to_string())),
        actions: vec![Action::AddRequestHeader {
            name: "X-Demo".to_string(),
            value: header_val.to_string(),
        }],
        constraints: None,
    }
}

#[tokio::test]
async fn rollback_removes_new_rules_and_restores_overwritten_rules() {
    let state = CoreState::new(None).await;
    state
        .upsert_rule_from(
            AuditActor::Runtime,
            "rule.upsert",
            "existing".to_string(),
            serde_json::json!({}),
            header_rule("existing", "original"),
        )
        .await
        .expect("seed existing rule");

    let tx = state
        .begin_rule_transaction_from(
            AuditActor::Probe,
            vec![
                header_rule("existing", "overwritten"),
                header_rule("temp-only", "temp"),
            ],
            Some(60),
            Some("test rollback".to_string()),
        )
        .await
        .expect("begin tx");

    assert_eq!(tx.overwritten_rule_ids, vec!["existing"]);
    assert_eq!(tx.rule_ids, vec!["existing", "temp-only"]);
    assert_eq!(state.list_rule_transactions().len(), 1);

    let during = state.get_rules().await;
    assert_eq!(during.len(), 2);
    let existing_during = during.iter().find(|r| r.id == "existing").unwrap();
    assert!(matches!(
        &existing_during.actions[0],
        Action::AddRequestHeader { name, value } if name == "X-Demo" && value == "overwritten"
    ));

    let rollback = state
        .rollback_rule_transaction_from(AuditActor::Probe, &tx.transaction_id)
        .await
        .expect("rollback tx");
    assert_eq!(rollback.removed_rule_ids, vec!["temp-only"]);
    assert_eq!(rollback.restored_rule_ids, vec!["existing"]);
    assert!(state.list_rule_transactions().is_empty());

    let after = state.get_rules().await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, "existing");
    assert!(matches!(
        &after[0].actions[0],
        Action::AddRequestHeader { name, value } if name == "X-Demo" && value == "original"
    ));
}

#[tokio::test]
async fn validation_failure_is_atomic_and_creates_no_transaction() {
    let state = CoreState::new(None).await;
    let mut bad_rule = header_rule("bad-regex", "v");
    bad_rule.filter = Filter::Url(StringMatcher::Regex("[unclosed".to_string()));

    let err = state
        .begin_rule_transaction_from(
            AuditActor::Probe,
            vec![header_rule("good", "v"), bad_rule],
            Some(60),
            None,
        )
        .await
        .expect_err("invalid rule must reject whole transaction");
    assert!(
        err.contains("rule validation failed"),
        "unexpected error: {err}"
    );
    assert!(state.get_rules().await.is_empty());
    assert!(state.list_rule_transactions().is_empty());
}

#[tokio::test]
async fn ttl_auto_rolls_back_expired_transaction() {
    let state = CoreState::new(None).await;
    state
        .upsert_rule_from(
            AuditActor::Runtime,
            "rule.upsert",
            "base".to_string(),
            serde_json::json!({}),
            header_rule("base", "v1"),
        )
        .await
        .expect("seed base rule");

    let tx = state
        .begin_rule_transaction_from(
            AuditActor::Probe,
            vec![header_rule("base", "v2"), header_rule("ephemeral", "tmp")],
            Some(1),
            Some("short ttl".to_string()),
        )
        .await
        .expect("begin short-ttl tx");
    assert_eq!(state.get_rules().await.len(), 2);

    // Wait up to 3 seconds for the 1s TTL auto-rollback to fire.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if state.list_rule_transactions().is_empty() && state.get_rules().await.len() == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "transaction {} did not auto-rollback before deadline",
            tx.transaction_id
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let rules = state.get_rules().await;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, "base");
    assert!(matches!(
        &rules[0].actions[0],
        Action::AddRequestHeader { name, value } if name == "X-Demo" && value == "v1"
    ));
}

#[tokio::test]
async fn commit_cancels_ttl_and_keeps_rules_permanent() {
    let state = CoreState::new(None).await;
    let tx = state
        .begin_rule_transaction_from(
            AuditActor::Probe,
            vec![header_rule("promoted", "keep")],
            Some(1),
            None,
        )
        .await
        .expect("begin tx");

    let committed = state
        .commit_rule_transaction_from(AuditActor::Probe, &tx.transaction_id)
        .await
        .expect("commit tx");
    assert_eq!(committed.rule_ids, vec!["promoted"]);
    assert!(state.list_rule_transactions().is_empty());

    // Wait past the original 1s TTL and verify the committed rule stays in place.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let rules = state.get_rules().await;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, "promoted");
}
