use crate::rule::engine::actions;
use crate::rule::engine::compiled::CompiledRule;
use crate::rule::engine::compiler;
use crate::rule::engine::matcher;
use crate::rule::engine::state::{InMemoryRuleStateStore, RuleStateStore};
use crate::rule::engine::validator;
use crate::rule::model::{
    Action, Filter, Rule, RuleExecutionEvent, RuleGroup, RuleOutcome, RuleStage, RuleTermination,
    RuleTraceSummary,
};
use relay_core_api::flow::Flow;
use relay_core_api::policy::ProxyPolicy;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;

/// Override applied at the Connect stage to redirect connection targets.
#[derive(Debug, Clone)]
pub enum ConnectOverride {
    ForwardPort { host: String, port: u16 },
    RedirectIp { ip: IpAddr },
    SetTtl { ttl: u8 },
}

impl ConnectOverride {
    pub fn port(&self) -> Option<u16> {
        match self {
            ConnectOverride::ForwardPort { port, .. } => Some(*port),
            _ => None,
        }
    }
}

/// One rule's wire-visible effect from a stage.
///
/// `RuleTraceSummary::Modified` says *that* rules executed; this says what each of them changed, so
/// a `MutationApplied` event (§4-4) can explain a change without re-reading the rule set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleMutation {
    /// The rule that caused the change.
    pub rule_id: String,
    /// Fields it changed, named as they appear in a `Flow`.
    pub fields: Vec<String>,
}

pub struct ExecutionContext {
    pub trace: Vec<RuleExecutionEvent>,
    pub variables: HashMap<String, String>,
    pub policy: Option<Arc<ProxyPolicy>>,
    pub summary: RuleTraceSummary,
    pub state_store: Arc<dyn RuleStateStore>,
    // RE2: Throttle bytes/sec set by Throttle action.
    // Wiring into the body pipeline requires P1 streaming-first changes
    // (ThrottleBody wrapping in http.rs body forwarding path).
    pub throttle_bytes_per_sec: Option<u64>,
    /// RE1: Connect-stage override for L3/L4 transparent proxy actions.
    pub connect_override: Option<ConnectOverride>,
    /// Per-rule wire-visible effects, in application order. Only actions that were actually
    /// applied are recorded; a failed or skipped action contributes nothing.
    pub mutations: Vec<RuleMutation>,
}

impl ExecutionContext {
    pub fn is_terminated(&self) -> bool {
        matches!(self.summary, RuleTraceSummary::Terminated { .. })
    }
}

#[derive(Debug)]
pub struct RuleEngine {
    compiled_rules: Vec<CompiledRule>,
    policy: Option<Arc<ProxyPolicy>>,
    state_store: Arc<dyn RuleStateStore>,
}

impl RuleEngine {
    pub fn new(
        rules: Vec<Rule>,
        rule_groups: Vec<RuleGroup>,
        policy: Option<Arc<ProxyPolicy>>,
        state_store: Option<Arc<dyn RuleStateStore>>,
    ) -> Self {
        let mut all_rules = Vec::new();

        // Flatten rules
        for rule in rules {
            all_rules.push(rule);
        }

        // Flatten rule groups
        for group in rule_groups {
            if group.active {
                for rule in group.rules {
                    all_rules.push(rule);
                }
            }
        }

        // Sort by priority (descending)
        all_rules.sort_by_key(|r| std::cmp::Reverse(r.priority));

        // Compile all rules
        let compiled_rules = all_rules.into_iter().map(compiler::compile_rule).collect();

        Self {
            compiled_rules,
            policy,
            state_store: state_store.unwrap_or_else(|| Arc::new(InMemoryRuleStateStore::new())),
        }
    }

    pub fn has_rules_for_stage(&self, stage: RuleStage) -> bool {
        self.compiled_rules
            .iter()
            .any(|r| r.original.active && r.original.stage == stage)
    }

    /// Ids of the enabled rules targeting `stage`, in execution order.
    ///
    /// Lets a caller report which rules were skipped when a stage cannot be evaluated — for example
    /// when a body exceeded the inspection budget — so "my rule did not fire" becomes answerable.
    pub fn rules_for_stage(&self, stage: &RuleStage) -> Vec<String> {
        self.compiled_rules
            .iter()
            .filter(|r| r.original.active && &r.original.stage == stage)
            .map(|r| r.original.id.clone())
            .collect()
    }

    /// The policy this engine was built with, if any.
    ///
    /// Hosts need it to size body-inspection budgets consistently instead of each hardcoding a
    /// default that can drift from `ProxyPolicy::rule_body_inspect_budget`.
    pub fn policy(&self) -> Option<&Arc<ProxyPolicy>> {
        self.policy.as_ref()
    }

    /// Would any enabled rule for `stage` actually consume the body?
    ///
    /// Body-stage rules that only act on metadata (status, headers, method, URL) do not need the
    /// body to be buffered, so a caller deciding a BodyPlan can keep streaming for them. Only rules
    /// that read or rewrite the body justify the cost of materializing it.
    ///
    /// This is used to answer "does this stage need the body?" without the caller having to
    /// enumerate rule variants itself.
    pub fn stage_consumes_body(&self, stage: RuleStage) -> bool {
        self.compiled_rules
            .iter()
            .filter(|r| r.original.active && r.original.stage == stage)
            .any(|r| {
                // A body-content filter can only be evaluated against the body itself.
                filter_reads_body(&r.original.filter)
                    // Any of these actions rewrites or reads the body.
                    || r.original.actions.iter().any(action_touches_body)
            })
    }

    pub async fn execute(&self, stage: RuleStage, flow: &mut Flow) -> ExecutionContext {
        let mut ctx = ExecutionContext {
            trace: vec![],
            variables: HashMap::new(),
            policy: self.policy.clone(),
            summary: RuleTraceSummary::NoMatch,
            state_store: self.state_store.clone(),
            throttle_bytes_per_sec: None,
            connect_override: None,
            mutations: vec![],
        };

        let mut terminated = false;
        let mut modified_rules = Vec::new();

        for compiled_rule in &self.compiled_rules {
            let rule = &compiled_rule.original;

            if !rule.active {
                continue;
            }

            if rule.stage != stage {
                continue;
            }

            // Validate filter stage (using pre-compiled filter)
            if !validator::validate_filter_stage(&compiled_rule.filter, &stage) {
                ctx.trace.push(RuleExecutionEvent {
                    rule_id: rule.id.clone(),
                    stage: stage.clone(),
                    matched: false,
                    duration_us: 0,
                    outcome: RuleOutcome::Failed(format!("Filter invalid for stage {:?}", stage)),
                });
                continue;
            }

            // Validate action stage
            let mut actions_valid = true;
            for action in &rule.actions {
                if !validator::validate_action_stage(action, &stage) {
                    ctx.trace.push(RuleExecutionEvent {
                        rule_id: rule.id.clone(),
                        stage: stage.clone(),
                        matched: false,
                        duration_us: 0,
                        outcome: RuleOutcome::Failed(format!(
                            "Action {:?} not allowed in stage {:?}",
                            action, stage
                        )),
                    });
                    actions_valid = false;
                    break;
                }
            }
            if !actions_valid {
                continue;
            }

            // Match (using pre-compiled filter)
            let start = std::time::Instant::now();
            let matched = matcher::matches(&compiled_rule.filter, flow);

            if matched {
                let timeout_ms = rule.constraints.as_ref().and_then(|c| c.timeout_ms);

                let action_execution = async {
                    let mut rule_outcome = RuleOutcome::MatchedAndExecuted;
                    let mut rule_terminated = false;
                    let mut fields: Vec<String> = Vec::new();

                    for action in &rule.actions {
                        match actions::execute_action(action, flow, &mut ctx).await {
                            // Applied: record what it touched. A field named by two actions of the
                            // same rule is one change, so the list stays a set of fields.
                            actions::ActionOutcome::Continue => {
                                record_fields(&mut fields, action);
                            }
                            actions::ActionOutcome::Terminated(reason) => {
                                record_fields(&mut fields, action);
                                rule_outcome = RuleOutcome::MatchedAndTerminated;
                                ctx.summary = RuleTraceSummary::Terminated {
                                    rule_id: rule.id.clone(),
                                    reason,
                                };
                                rule_terminated = true;
                                break;
                            }
                            // Not applied: it changed nothing, so it names nothing.
                            actions::ActionOutcome::Failed(err) => {
                                rule_outcome = RuleOutcome::Failed(err);
                                break;
                            }
                        }
                    }
                    (rule_outcome, rule_terminated, fields)
                };

                let (rule_outcome, rule_terminated, fields) = if let Some(ms) = timeout_ms {
                    match tokio::time::timeout(
                        std::time::Duration::from_millis(ms),
                        action_execution,
                    )
                    .await
                    {
                        Ok(res) => res,
                        Err(_) => (
                            RuleOutcome::Failed(format!("Rule execution timed out after {}ms", ms)),
                            false,
                            Vec::new(),
                        ),
                    }
                } else {
                    action_execution.await
                };

                if !fields.is_empty() {
                    ctx.mutations.push(RuleMutation {
                        rule_id: rule.id.clone(),
                        fields,
                    });
                }

                if rule_terminated {
                    terminated = true;
                }

                ctx.trace.push(RuleExecutionEvent {
                    rule_id: rule.id.clone(),
                    stage: stage.clone(),
                    matched: true,
                    duration_us: start.elapsed().as_micros() as u64,
                    outcome: rule_outcome.clone(),
                });

                // A failing rule used to be recorded only in the trace, which every caller discards,
                // so an action that could not run was invisible. Log it where it happens.
                if let RuleOutcome::Failed(reason) = &rule_outcome {
                    tracing::warn!(
                        rule_id = %rule.id,
                        stage = ?stage,
                        "Rule action failed: {}",
                        reason
                    );
                }

                // A rule that is enabled but cannot be evaluated is indistinguishable from one that
                // simply did not match, unless the skip is stated.
                if matches!(rule_outcome, RuleOutcome::Skipped) {
                    tracing::debug!(
                        rule_id = %rule.id,
                        stage = ?stage,
                        "Rule skipped"
                    );
                }

                if matches!(rule_outcome, RuleOutcome::MatchedAndExecuted) {
                    modified_rules.push(rule.id.clone());
                }

                if terminated {
                    break;
                }

                if let RuleTermination::Stop = rule.termination {
                    break;
                }
            } else {
                // "Evaluated and declined" is a fact a consumer needs. Without it, the trace only
                // contained rules that fired, so a trace with no entry for a rule was
                // indistinguishable from one where the rule was never loaded.
                ctx.trace.push(RuleExecutionEvent {
                    rule_id: rule.id.clone(),
                    stage: stage.clone(),
                    matched: false,
                    duration_us: start.elapsed().as_micros() as u64,
                    outcome: RuleOutcome::NotMatched,
                });
            }
        }

        if !terminated && !modified_rules.is_empty() {
            ctx.summary = RuleTraceSummary::Modified {
                rule_ids: modified_rules.clone(),
            };
        }

        flow.rule_variables = ctx.variables.clone();
        flow.matched_rules = modified_rules.clone();

        ctx
    }
}

/// Add the fields an applied action touched, keeping first-seen order and no duplicates.
fn record_fields(fields: &mut Vec<String>, action: &Action) {
    for field in actions::mutated_fields(action) {
        if !fields.iter().any(|existing| existing == field) {
            fields.push((*field).to_string());
        }
    }
}

/// Does this filter need the body bytes to be evaluated?
fn filter_reads_body(filter: &Filter) -> bool {
    match filter {
        Filter::ResponseBody(_) | Filter::WebSocketMessage(_) => true,
        Filter::And(inner) | Filter::Or(inner) => inner.iter().any(filter_reads_body),
        Filter::Not(inner) => filter_reads_body(inner),
        _ => false,
    }
}

/// Does this action read or rewrite the body?
fn action_touches_body(action: &Action) -> bool {
    matches!(
        action,
        Action::SetRequestBody { .. }
            | Action::SetResponseBody { .. }
            | Action::TransformRequestBody { .. }
            | Action::TransformResponseBody { .. }
            | Action::FaultInject {
                fault: crate::rule::model::FaultKind::TruncateBody { .. },
                ..
            }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::model::{
        Action, BodySource, Filter, Rule, RuleConstraints, RuleOutcome, RuleStage, RuleTermination,
        StringMatcher,
    };
    use chrono::Utc;
    use relay_core_api::flow::{Flow, HttpRequest, Layer, NetworkInfo, TransportProtocol};
    use url::Url;
    use uuid::Uuid;

    fn create_test_flow() -> Flow {
        Flow {
            id: Uuid::new_v4(),
            start_time: Utc::now(),
            end_time: None,
            close_reason: None,
            network: NetworkInfo {
                client_ip: "127.0.0.1".to_string(),
                client_port: 12345,
                server_ip: "1.1.1.1".to_string(),
                server_port: 80,
                server_host: None,
                protocol: TransportProtocol::TCP,
                tls: false,
                tls_version: None,
                sni: None,
                alpn: None,
            },
            layer: Layer::Http(relay_core_api::flow::HttpLayer {
                request: HttpRequest {
                    method: "GET".to_string(),
                    url: Url::parse("http://example.com").unwrap(),
                    version: "HTTP/1.1".to_string(),
                    headers: vec![],
                    cookies: vec![],
                    query: vec![],
                    body: None,
                    trailers: Vec::new(),
                },
                response: None,
                error: None,
            }),
            tags: vec![],
            meta: std::collections::HashMap::new(),
            resilience_trace: None,
            rule_variables: std::collections::HashMap::new(),
            matched_rules: vec![],
            connection_id: None,
            parent_flow_id: None,
            protocol_stack: vec![],
        }
    }

    /// A rule that changed the wire must say what it changed. `RuleTraceSummary::Modified` only
    /// reports *that* rules ran, which is not enough to explain a change to a UI or an agent (§4-4).
    #[tokio::test]
    async fn applied_actions_record_which_fields_the_rule_changed() {
        let rule = Rule {
            id: "rewrite-url".to_string(),
            name: "Rewrite URL".to_string(),
            active: true,
            stage: RuleStage::RequestHeaders,
            priority: 0,
            termination: RuleTermination::Continue,
            filter: Filter::All,
            actions: vec![
                Action::SetRequestUrl {
                    url: "https://example.com/rewritten".to_string(),
                },
                // Two actions touching the same field must collapse to one entry.
                Action::AddRequestHeader {
                    name: "x-a".to_string(),
                    value: "1".to_string(),
                },
                Action::UpdateRequestHeader {
                    name: "x-a".to_string(),
                    value: "2".to_string(),
                    add_if_missing: true,
                },
                // Bookkeeping only: names no field.
                Action::SetVariable {
                    name: "seen".to_string(),
                    value: "1".to_string(),
                },
            ],
            constraints: None,
        };

        let engine = RuleEngine::new(vec![rule], vec![], None, None);
        let mut flow = create_test_flow();
        let ctx = engine.execute(RuleStage::RequestHeaders, &mut flow).await;

        assert_eq!(
            ctx.mutations,
            vec![RuleMutation {
                rule_id: "rewrite-url".to_string(),
                fields: vec!["request.url".to_string(), "request.headers".to_string()],
            }],
            "the mutation should name the fields this rule actually changed"
        );
    }

    /// A rule whose filters did not match is still part of the evaluation record.
    #[tokio::test]
    async fn a_rule_that_does_not_match_is_still_traced() {
        let rule = Rule {
            id: "post-only".to_string(),
            name: "POST only".to_string(),
            active: true,
            stage: RuleStage::RequestHeaders,
            priority: 0,
            termination: RuleTermination::Continue,
            filter: Filter::Method(StringMatcher::Exact("POST".to_string())),
            actions: vec![Action::AddRequestHeader {
                name: "x-should-not-appear".to_string(),
                value: "1".to_string(),
            }],
            constraints: None,
        };

        let engine = RuleEngine::new(vec![rule], vec![], None, None);
        let mut flow = create_test_flow(); // GET
        let ctx = engine.execute(RuleStage::RequestHeaders, &mut flow).await;

        assert_eq!(
            ctx.trace.len(),
            1,
            "the evaluated rule must be in the trace"
        );
        assert!(!ctx.trace[0].matched);
        assert_eq!(ctx.trace[0].outcome, RuleOutcome::NotMatched);
        assert!(
            ctx.mutations.is_empty(),
            "a rule that did not match changed nothing"
        );
    }

    /// A rule that matched but failed changed nothing, so it must not appear as a mutation —
    /// reporting it would tell a consumer to look for a change that never happened.
    #[tokio::test]
    async fn failed_actions_are_not_reported_as_mutations() {
        let rule = Rule {
            id: "throttle".to_string(),
            name: "Throttle".to_string(),
            active: true,
            stage: RuleStage::RequestHeaders,
            priority: 0,
            termination: RuleTermination::Continue,
            filter: Filter::All,
            // `Throttle` rejects 0 kbps, so the action fails instead of applying.
            actions: vec![Action::Throttle { kbps: 0 }],
            constraints: None,
        };
        let engine = RuleEngine::new(vec![rule], vec![], None, None);
        let mut flow = create_test_flow();
        let ctx = engine.execute(RuleStage::RequestHeaders, &mut flow).await;

        assert!(matches!(ctx.trace[0].outcome, RuleOutcome::Failed(_)));
        assert!(
            ctx.mutations.is_empty(),
            "a failed action changed nothing, got {:?}",
            ctx.mutations
        );
    }

    /// A stage that matched nothing must not report a mutation at all.
    #[tokio::test]
    async fn stages_without_a_match_report_no_mutation() {
        let rule = Rule {
            id: "get-only".to_string(),
            name: "GET only".to_string(),
            active: true,
            stage: RuleStage::RequestHeaders,
            priority: 0,
            termination: RuleTermination::Continue,
            filter: Filter::Method(StringMatcher::Exact("POST".to_string())),
            actions: vec![Action::SetRequestUrl {
                url: "https://example.com/other".to_string(),
            }],
            constraints: None,
        };

        let engine = RuleEngine::new(vec![rule], vec![], None, None);
        let mut flow = create_test_flow();
        let ctx = engine.execute(RuleStage::RequestHeaders, &mut flow).await;

        assert!(ctx.mutations.is_empty(), "got {:?}", ctx.mutations);
    }

    #[tokio::test]
    async fn test_rule_timeout() {
        let rule = Rule {
            id: "test-rule-timeout".to_string(),
            name: "Test Rule Timeout".to_string(),
            active: true,
            stage: RuleStage::RequestHeaders,
            priority: 0,
            termination: RuleTermination::Continue,
            filter: Filter::All,
            actions: vec![
                Action::Delay {
                    ms: 200,
                    jitter_ms: None,
                    seed: None,
                }, // Delay 200ms
            ],
            constraints: Some(RuleConstraints {
                timeout_ms: Some(50), // Timeout 50ms
            }),
        };

        let engine = RuleEngine::new(vec![rule], vec![], None, None);
        let mut flow = create_test_flow();

        // Execute in RequestHeaders stage
        let ctx = engine.execute(RuleStage::RequestHeaders, &mut flow).await;

        // Expect 1 trace entry with Failed outcome due to timeout
        assert_eq!(ctx.trace.len(), 1);
        if let RuleOutcome::Failed(msg) = &ctx.trace[0].outcome {
            assert!(msg.contains("timed out"));
        } else {
            panic!("Expected Failed outcome, got {:?}", ctx.trace[0].outcome);
        }
    }

    #[tokio::test]
    async fn test_filter_stage_validation_failure() {
        let rule = Rule {
            id: "test-rule-1".to_string(),
            name: "Test Rule 1".to_string(),
            active: true,
            stage: RuleStage::Connect, // Stage is Connect
            priority: 0,
            termination: RuleTermination::Continue,
            filter: Filter::Path(StringMatcher::Exact("/foo".to_string())), // Path filter invalid in Connect
            actions: vec![],
            constraints: None,
        };

        let engine = RuleEngine::new(vec![rule], vec![], None, None);
        let mut flow = create_test_flow();

        // Execute in Connect stage
        let ctx = engine.execute(RuleStage::Connect, &mut flow).await;

        // Expect 1 trace entry with Failed outcome
        assert_eq!(ctx.trace.len(), 1);
        if let RuleOutcome::Failed(msg) = &ctx.trace[0].outcome {
            assert!(msg.contains("Filter invalid"));
        } else {
            panic!("Expected Failed outcome, got {:?}", ctx.trace[0].outcome);
        }
    }

    #[tokio::test]
    async fn test_action_stage_validation_failure() {
        let rule = Rule {
            id: "test-rule-2".to_string(),
            name: "Test Rule 2".to_string(),
            active: true,
            stage: RuleStage::Connect, // Stage is Connect
            priority: 0,
            termination: RuleTermination::Continue,
            filter: Filter::All, // Valid filter
            actions: vec![
                Action::SetResponseBody {
                    body: BodySource::Text("foo".to_string()),
                }, // Invalid action in Connect
            ],
            constraints: None,
        };

        let engine = RuleEngine::new(vec![rule], vec![], None, None);
        let mut flow = create_test_flow();

        // Execute in Connect stage
        let ctx = engine.execute(RuleStage::Connect, &mut flow).await;

        // Expect 1 trace entry with Failed outcome
        assert_eq!(ctx.trace.len(), 1);
        if let RuleOutcome::Failed(msg) = &ctx.trace[0].outcome {
            assert!(msg.contains("Action"));
            assert!(msg.contains("not allowed"));
        } else {
            panic!("Expected Failed outcome, got {:?}", ctx.trace[0].outcome);
        }
    }

    #[test]
    fn policy_accessor_exposes_the_configured_budget() {
        // Hosts size their body-inspection budget from the policy, so the accessor has to return
        // exactly what the engine was built with rather than a private default.
        let policy = Arc::new(ProxyPolicy {
            rule_body_inspect_budget: 4096,
            ..Default::default()
        });

        let engine = RuleEngine::new(vec![], vec![], Some(policy), None);
        assert_eq!(
            engine.policy().map(|p| p.rule_body_inspect_budget),
            Some(4096)
        );

        let no_policy = RuleEngine::new(vec![], vec![], None, None);
        assert!(no_policy.policy().is_none());
    }

    #[test]
    fn stage_consumes_body_is_false_for_metadata_only_body_stage_rules() {
        // A ResponseBody rule that only sets the status does not need the body bytes, so a caller
        // can keep streaming instead of buffering.
        let engine = RuleEngine::new(
            vec![Rule {
                id: "status-only".to_string(),
                name: "status only".to_string(),
                active: true,
                stage: RuleStage::ResponseBody,
                priority: 0,
                termination: RuleTermination::Continue,
                filter: Filter::All,
                actions: vec![Action::SetResponseStatus { status: 500 }],
                constraints: None,
            }],
            vec![],
            None,
            None,
        );

        assert!(engine.has_rules_for_stage(RuleStage::ResponseBody));
        assert!(
            !engine.stage_consumes_body(RuleStage::ResponseBody),
            "metadata-only actions must not force the body to be buffered"
        );
    }

    #[test]
    fn stage_consumes_body_is_true_for_body_filters_and_body_actions() {
        let body_filter_engine = RuleEngine::new(
            vec![Rule {
                id: "body-filter".to_string(),
                name: "body filter".to_string(),
                active: true,
                stage: RuleStage::ResponseBody,
                priority: 0,
                termination: RuleTermination::Continue,
                filter: Filter::ResponseBody(StringMatcher::Contains("needle".to_string())),
                actions: vec![Action::Tag {
                    key: "hit".to_string(),
                    value: "1".to_string(),
                }],
                constraints: None,
            }],
            vec![],
            None,
            None,
        );
        assert!(body_filter_engine.stage_consumes_body(RuleStage::ResponseBody));

        let body_action_engine = RuleEngine::new(
            vec![Rule {
                id: "body-action".to_string(),
                name: "body action".to_string(),
                active: true,
                stage: RuleStage::RequestBody,
                priority: 0,
                termination: RuleTermination::Continue,
                filter: Filter::All,
                actions: vec![Action::SetRequestBody {
                    body: BodySource::Text("replaced".to_string()),
                }],
                constraints: None,
            }],
            vec![],
            None,
            None,
        );
        assert!(body_action_engine.stage_consumes_body(RuleStage::RequestBody));
    }

    #[test]
    fn stage_consumes_body_ignores_inactive_rules() {
        let engine = RuleEngine::new(
            vec![Rule {
                id: "inactive".to_string(),
                name: "inactive".to_string(),
                active: false,
                stage: RuleStage::RequestBody,
                priority: 0,
                termination: RuleTermination::Continue,
                filter: Filter::All,
                actions: vec![Action::SetRequestBody {
                    body: BodySource::Text("x".to_string()),
                }],
                constraints: None,
            }],
            vec![],
            None,
            None,
        );

        assert!(!engine.has_rules_for_stage(RuleStage::RequestBody));
        assert!(!engine.stage_consumes_body(RuleStage::RequestBody));
    }

    #[test]
    fn test_has_rules_for_stage_respects_active_flag() {
        let inactive_rule = Rule {
            id: "inactive-rh".to_string(),
            name: "Inactive".to_string(),
            active: false,
            stage: RuleStage::RequestHeaders,
            priority: 10,
            termination: RuleTermination::Continue,
            filter: Filter::All,
            actions: vec![Action::Tag {
                key: "k".to_string(),
                value: "v".to_string(),
            }],
            constraints: None,
        };
        let active_connect_rule = Rule {
            id: "active-connect".to_string(),
            name: "Active Connect".to_string(),
            active: true,
            stage: RuleStage::Connect,
            priority: 10,
            termination: RuleTermination::Continue,
            filter: Filter::All,
            actions: vec![Action::Drop],
            constraints: None,
        };

        let engine = RuleEngine::new(vec![inactive_rule, active_connect_rule], vec![], None, None);
        assert!(
            !engine.has_rules_for_stage(RuleStage::RequestHeaders),
            "inactive rules should not count for stage presence"
        );
        assert!(engine.has_rules_for_stage(RuleStage::Connect));
    }

    #[tokio::test]
    async fn test_execute_orders_rules_by_priority_descending() {
        let low = Rule {
            id: "low-pri".to_string(),
            name: "low".to_string(),
            active: true,
            stage: RuleStage::RequestHeaders,
            priority: 1,
            termination: RuleTermination::Continue,
            filter: Filter::All,
            actions: vec![Action::Tag {
                key: "order".to_string(),
                value: "low".to_string(),
            }],
            constraints: None,
        };
        let high = Rule {
            id: "high-pri".to_string(),
            name: "high".to_string(),
            active: true,
            stage: RuleStage::RequestHeaders,
            priority: 100,
            termination: RuleTermination::Continue,
            filter: Filter::All,
            actions: vec![Action::Tag {
                key: "order".to_string(),
                value: "high".to_string(),
            }],
            constraints: None,
        };
        let engine = RuleEngine::new(vec![low, high], vec![], None, None);
        let mut flow = create_test_flow();

        let ctx = engine.execute(RuleStage::RequestHeaders, &mut flow).await;
        assert_eq!(ctx.trace.len(), 2);
        assert_eq!(ctx.trace[0].rule_id, "high-pri");
        assert_eq!(ctx.trace[1].rule_id, "low-pri");
        assert_eq!(
            flow.tags,
            vec!["order:high".to_string(), "order:low".to_string()]
        );
    }
}
