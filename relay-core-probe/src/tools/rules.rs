use super::ToolError;
use super::{ToolOutcome, ToolSpec, ack_output_schema, ok_ack, ok_json, require_str, tool};
use crate::server::ProbeContext;
use relay_core_api::policy::{ProxyPolicy, ProxyPolicyPatch};
use relay_core_runtime::audit::AuditActor;
use relay_core_runtime::rule::MockResponseRuleConfig;
use relay_core_runtime::services::{DEFAULT_RULE_TX_TTL_SECS, MAX_RULE_TX_TTL_SECS};
use rmcp::model::Tool;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn set_rule_schema() -> Tool {
    tool(
        ToolSpec::write(
        "set_rule",
        "Read the api://rules resource before writing a rule. It lists every filter and action. \
         Add or replace one traffic rule. `actions` is an array of {type, config} objects; \
         a single action object is rejected. Filters use the same {type, config} shape, and a \
         string match is {mode, value}. A text body is {type: Text, value}. constraints may be null. \
         A rule with the same id is replaced.",
        json!({
            "type": "object",
            "required": ["rule"],
            "properties": {
                "rule": {
                    "type": "object",
                    "description": "One rule. actions is an array. Example: {\"id\":\"r1\",\"name\":\"r1\",\"active\":true,\"stage\":\"RequestHeaders\",\"priority\":200,\"termination\":\"Stop\",\"filter\":{\"type\":\"Url\",\"config\":{\"mode\":\"Contains\",\"value\":\"example\"}},\"actions\":[{\"type\":\"AddRequestHeader\",\"config\":{\"name\":\"X-Test\",\"value\":\"1\"}}],\"constraints\":null}",
                    "required": ["id", "name", "active", "stage", "termination", "filter", "actions"],
                    "properties": {
                        "id": { "type": "string" },
                        "name": { "type": "string" },
                        "active": { "type": "boolean" },
                        "stage": {
                            "type": "string",
                            "enum": ["Connect", "RequestHeaders", "RequestBody", "ResponseHeaders", "ResponseBody", "WebSocketMessage"]
                        },
                        "priority": { "type": "integer" },
                        "termination": { "type": "string", "enum": ["Continue", "Stop"] },
                        "filter": {
                            "type": "object",
                            "required": ["type"],
                            "description": "Adjacent tag. Url/Host/Path config is {mode, value}. And/Or config is an array of filters. All has no config.",
                            "properties": {
                                "type": { "type": "string" },
                                "config": { "description": "Shape depends on type: object, array, string, or number." }
                            }
                        },
                        "actions": {
                            "type": "array",
                            "description": "Each item is {type, config}. Unit actions such as Drop and Inspect omit config. MockResponse headers is an object, and its body is {type, value}.",
                            "items": {
                                "type": "object",
                                "required": ["type"],
                                "properties": {
                                    "type": { "type": "string" },
                                    "config": { "type": "object" }
                                }
                            }
                        },
                        "constraints": {
                            "type": ["object", "null"],
                            "properties": {
                                "timeout_ms": { "type": ["integer", "null"] }
                            }
                        }
                    }
                }
            }
        }),
        false,
        true,
    )
        .with_output(ack_output_schema(json!({
            "rule_id": { "type": "string" },
        }))),
    )
}

pub fn list_rules_schema() -> Tool {
    tool(
        ToolSpec::read_only(
            "list_rules",
            "List the rules currently loaded in the daemon. Use this before set_rule or delete_rule \
             so a change replaces or removes the rule that is actually active.",
            json!({ "type": "object", "properties": {} }),
        )
        .with_output(json!({
            "type": "object",
            "properties": {
                "count": { "type": "integer" },
                "rules": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["count", "rules"]
        })),
    )
}

pub fn delete_rule_schema() -> Tool {
    tool(
        ToolSpec::write(
            "delete_rule",
            "Delete a rule by ID.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string", "description": "Rule ID to delete" }
                }
            }),
            true,
            true,
        )
        .with_output(ack_output_schema(json!({
            "rule_id": { "type": "string" },
        }))),
    )
}

pub fn mock_url_schema() -> Tool {
    tool(
        ToolSpec::write(
        "mock_url",
        "Quickly mock all requests matching a URL pattern to return a fixed response. \
         Creates a MockResponse rule with the given status, headers, and body. \
         The rule ends the exchange at the request-header stage and does not connect upstream, \
         so response-stage rules and onResponseHeaders / onResponse do not run. \
         Put any further changes in the mock body and headers.",
        json!({
            "type": "object",
            "required": ["url_pattern", "status"],
            "properties": {
                "url_pattern": { "type": "string", "description": "URL substring or regex to match" },
                "status":      { "type": "integer", "description": "HTTP status code to return" },
                "body":        { "type": "string",  "description": "Response body (default empty)" },
                "content_type":{ "type": "string",  "description": "Content-Type header (default application/json)" }
            }
        }),
        false,
        true,
    )
        .with_output(ack_output_schema(json!({
            "rule_id": { "type": "string" },
            "url_pattern": { "type": "string" },
        }))),
    )
}

pub fn get_policy_schema() -> Tool {
    tool(ToolSpec::read_only(
        "get_policy",
        "Get current proxy policy, including redaction, retention, and upstream. \
         `upstream.bypass_hosts` is present when set. A matching host is dialled directly. \
         `proxy_url`, auth, `fail_open`, and `bypass_hosts` are what later requests use after the last successful upstream change.",
        json!({
            "type": "object",
            "properties": {}
        }),
    ))
}

pub fn update_policy_schema() -> Tool {
    tool(
        ToolSpec::write(
        "update_policy",
        "Replace the current proxy policy with a full ProxyPolicy object. \
         `policy.upstream` uses `proxy_url`, optional `auth`, `bypass_hosts`, and `fail_open`. \
         A bypass entry is an IP, a `cidr:` network, or a hostname glob, and a matching host is dialled directly. \
         `get_policy` shows the write immediately. A new proxy URL, auth, `fail_open`, or `bypass_hosts` applies to later requests. \
         If the new proxy URL cannot be resolved and `fail_open` is false, the previous connector stays in use.",
        json!({
            "type": "object",
            "required": ["policy"],
            "properties": {
                "policy": {
                    "type": "object",
                    "description": "Full ProxyPolicy object. Include redaction to enable/disable desensitization."
                }
            }
        }),
        true,
        true,
    )
        .with_output(ack_output_schema(json!({}))),
    )
}

pub fn patch_policy_schema() -> Tool {
    tool(
        ToolSpec::write(
        "patch_policy",
        "Partially update proxy policy. Accepted fields are `redaction`, `tls`, `upstream_tls`, \
         `upstream`, and `retention`. A retention field you omit stays as it is; `null` removes that bound. \
         The default keeps 5000 flows and drops anything older than 7 days. Any other field is \
         rejected and the current policy is left unchanged. To change fields such as \
         request_timeout_ms, send a full policy via update_policy. \
         `tls` is `passthrough_hosts` and `drop_hosts`: CONNECT targets whose TLS is spliced \
         end-to-end (so a certificate-pinned client can work), or refused outright. Entries are \
         host, host:port, [ipv6]:port, a hostname glob, an IP, or `cidr:`; a bare host means any port, \
         and `drop` wins over `passthrough`. An omitted or empty `tls` object intercepts every tunnel. \
         `upstream_tls.verification` decides whether the certificate of a **target** this engine \
         dials is checked: `{\"mode\":\"native_roots\"}` (default), \
         `{\"mode\":\"custom_ca\",\"path\":\"/path/bundle.pem\"}` (trust exactly that bundle), or \
         `{\"mode\":\"insecure\",\"reason\":\"...\"}` (accept anything; the reason is required and logged). \
         It applies to later connections. An unreadable bundle or an empty reason is rejected before the policy is stored, so the reported policy never claims a trust setting the engine is not using. \
         `upstream` is `proxy_url`, optional `auth` (`username`, `password`), `bypass_hosts`, and `fail_open`. \
         A bypass entry is an IP, a `cidr:` network, or a hostname glob, and a matching host is dialled directly. \
         `get_policy` shows the write immediately. A new proxy URL, auth, `fail_open`, `bypass_hosts`, `tls`, or \
         `upstream_tls` applies to later connections. \
         If the new proxy URL cannot be resolved and `fail_open` is false, the previous connector stays in use.",
        json!({
            "type": "object",
            "required": ["patch"],
            "properties": {
                "patch": {
                    "type": "object",
                    "description": "ProxyPolicyPatch. Accepted: redaction, tls, upstream_tls, upstream, retention. Example: {\"upstream_tls\": {\"verification\": {\"mode\": \"custom_ca\", \"path\": \"/etc/relaycore/internal.pem\"}}}"
                }
            }
        }),
        false,
        true,
    )
        .with_output(ack_output_schema(json!({}))),
    )
}

pub async fn list_rules(ctx: &Arc<ProbeContext>) -> Result<ToolOutcome, ToolError> {
    let rules = ctx.rules.get_rules().await;
    let count = rules.len();
    ok_json(&json!({ "count": count, "rules": rules }))
}

pub async fn set_rule(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let rule_val = args.get("rule").ok_or("Missing 'rule' parameter")?;
    let rule = relay_core_api::rule::parse_rule(rule_val)?;

    let rule_id = rule.id.clone();
    ctx.rules
        .upsert_rule_from(
            AuditActor::Probe,
            "rule.upsert",
            rule_id.clone(),
            json!({ "tool": "set_rule" }),
            rule,
        )
        .await?;

    ok_ack(
        format!("Rule '{}' set successfully.", rule_id),
        json!({ "rule_id": rule_id }),
    )
}

pub async fn delete_rule(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let id = require_str(&args, "id")?.to_string();
    let deleted = ctx
        .rules
        .delete_rule_from(
            AuditActor::Probe,
            "rule.delete",
            id.clone(),
            json!({ "tool": "delete_rule" }),
            &id,
        )
        .await?;

    if deleted {
        ok_ack(format!("Rule '{}' deleted.", id), json!({ "rule_id": id }))
    } else {
        Err(format!("Rule '{}' not found.", id).into())
    }
}

pub async fn mock_url(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let url_pattern = require_str(&args, "url_pattern")?.to_string();
    let status = args
        .get("status")
        .and_then(Value::as_u64)
        .ok_or("Missing 'status' parameter")? as u16;
    let body = args
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let content_type = args
        .get("content_type")
        .and_then(Value::as_str)
        .unwrap_or("application/json")
        .to_string();

    // Derived from the call: `mock_url` upserts by id, so a stable id is what makes a retry an
    // update rather than a duplicate.
    let rule_id = super::stable_rule_id("probe-mock", &[&url_pattern, &status.to_string()]);
    ctx.rules
        .create_mock_response_rule_from(
            AuditActor::Probe,
            rule_id.clone(),
            json!({
                "tool": "mock_url",
                "url_pattern": url_pattern,
                "status": status
            }),
            MockResponseRuleConfig {
                rule_id: rule_id.clone(),
                url_pattern: url_pattern.clone(),
                name: format!("probe-mock:{}", url_pattern),
                status,
                content_type,
                body,
            },
        )
        .await?;

    ok_ack(
        format!(
            "Mock created (rule_id: {}). All requests matching '{}' will return {}.",
            rule_id, url_pattern, status
        ),
        json!({
            "rule_id": rule_id,
            "url_pattern": url_pattern,
            "status": status,
        }),
    )
}

pub async fn get_policy(ctx: &Arc<ProbeContext>) -> Result<ToolOutcome, ToolError> {
    ok_json(&ctx.policy.policy_snapshot())
}

pub async fn update_policy(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let policy_val = args.get("policy").ok_or("Missing 'policy' parameter")?;
    let policy: ProxyPolicy = serde_json::from_value(policy_val.clone())
        .map_err(|e| format!("Invalid policy JSON: {}", e))?;

    ctx.policy
        .update_policy_from(AuditActor::Probe, "probe.policy".to_string(), policy);
    ok_ack("Policy updated.", json!({}))
}

pub async fn patch_policy(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let patch_val = args.get("patch").ok_or("Missing 'patch' parameter")?;
    let patch: ProxyPolicyPatch = serde_json::from_value(patch_val.clone())
        .map_err(|e| format!("Invalid patch JSON: {}", e))?;

    ctx.policy
        .patch_policy_from(AuditActor::Probe, "probe.policy.patch".to_string(), patch);
    ok_ack("Policy patched.", json!({}))
}

pub fn apply_temporary_rules_schema() -> Tool {
    tool(
        ToolSpec::write(
            "apply_temporary_rules",
            "Apply a batch of temporary rules atomically inside a scoped transaction with automatic \
             TTL rollback. Overwritten rule IDs are snapshotted so `rollback_rule_transaction` (or \
             TTL expiry) restores the exact prior rule set. Use `commit_rule_transaction` to make \
             the rules permanent. Read `api://rules` before authoring rules.",
            json!({
                "type": "object",
                "required": ["rules"],
                "properties": {
                    "rules": {
                        "type": "array",
                        "minItems": 1,
                        "description": "Non-empty array of Rule objects to apply atomically.",
                        "items": { "type": "object" }
                    },
                    "ttl_secs": {
                        "type": "integer",
                        "description": format!(
                            "Auto-rollback timeout in seconds (default: {DEFAULT_RULE_TX_TTL_SECS}, max: {MAX_RULE_TX_TTL_SECS}; 0 disables auto-expiry until explicit rollback/commit)."
                        )
                    },
                    "note": {
                        "type": "string",
                        "description": "Optional short note describing why these temporary rules were added."
                    }
                }
            }),
            false,
            false,
        )
        .with_output(ack_output_schema(json!({
            "transaction_id": { "type": "string" },
            "rule_ids": { "type": "array", "items": { "type": "string" } },
            "overwritten_rule_ids": { "type": "array", "items": { "type": "string" } },
            "ttl_secs": { "type": ["integer", "null"] }
        }))),
    )
}

pub fn rollback_rule_transaction_schema() -> Tool {
    tool(
        ToolSpec::write(
            "rollback_rule_transaction",
            "Immediately roll back a temporary rule transaction created by `apply_temporary_rules`, \
             removing newly added rules and restoring any overwritten rules.",
            json!({
                "type": "object",
                "required": ["transaction_id"],
                "properties": {
                    "transaction_id": { "type": "string", "description": "Transaction ID returned by apply_temporary_rules" }
                }
            }),
            true,
            true,
        )
        .with_output(ack_output_schema(json!({
            "transaction_id": { "type": "string" },
            "removed_rule_ids": { "type": "array", "items": { "type": "string" } },
            "restored_rule_ids": { "type": "array", "items": { "type": "string" } }
        }))),
    )
}

pub fn commit_rule_transaction_schema() -> Tool {
    tool(
        ToolSpec::write(
            "commit_rule_transaction",
            "Promote an active temporary rule transaction to permanent by cancelling its TTL auto-rollback.",
            json!({
                "type": "object",
                "required": ["transaction_id"],
                "properties": {
                    "transaction_id": { "type": "string", "description": "Transaction ID returned by apply_temporary_rules" }
                }
            }),
            false,
            true,
        )
        .with_output(ack_output_schema(json!({
            "transaction_id": { "type": "string" },
            "rule_ids": { "type": "array", "items": { "type": "string" } }
        }))),
    )
}

pub fn list_rule_transactions_schema() -> Tool {
    tool(
        ToolSpec::read_only(
            "list_rule_transactions",
            "List currently active temporary rule transactions, including their rule IDs and expiry timestamps.",
            json!({ "type": "object", "properties": {} }),
        )
        .with_output(json!({
            "type": "object",
            "properties": {
                "count": { "type": "integer" },
                "transactions": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["count", "transactions"]
        })),
    )
}

pub async fn apply_temporary_rules(
    ctx: &Arc<ProbeContext>,
    args: Value,
) -> Result<ToolOutcome, ToolError> {
    let items = args
        .get("rules")
        .and_then(Value::as_array)
        .ok_or_else(|| ToolError::invalid_arg("Missing 'rules' array parameter"))?;
    let mut parsed = Vec::with_capacity(items.len());
    for raw in items {
        let rule = relay_core_api::rule::parse_rule(raw).map_err(ToolError::invalid_arg)?;
        parsed.push(rule);
    }

    let ttl_secs =
        match args.get("ttl_secs") {
            None | Some(Value::Null) => Some(DEFAULT_RULE_TX_TTL_SECS),
            Some(v) => Some(v.as_u64().ok_or_else(|| {
                ToolError::invalid_arg("'ttl_secs' must be a non-negative integer")
            })?),
        };
    let note = args.get("note").and_then(Value::as_str).map(str::to_string);

    let info = ctx
        .rules
        .begin_rule_transaction_from(AuditActor::Probe, parsed, ttl_secs, note)
        .await
        .map_err(ToolError::invalid_arg)?;

    ok_ack(
        format!(
            "Applied {} temporary rule(s) in transaction '{}'.",
            info.rule_ids.len(),
            info.transaction_id
        ),
        json!({
            "transaction_id": info.transaction_id,
            "rule_ids": info.rule_ids,
            "overwritten_rule_ids": info.overwritten_rule_ids,
            "created_at_ms": info.created_at_ms,
            "expires_at_ms": info.expires_at_ms,
            "ttl_secs": info.ttl_secs,
            "note": info.note,
        }),
    )
}

pub async fn rollback_rule_transaction(
    ctx: &Arc<ProbeContext>,
    args: Value,
) -> Result<ToolOutcome, ToolError> {
    let tx_id = require_str(&args, "transaction_id")?.to_string();
    let summary = ctx
        .rules
        .rollback_rule_transaction_from(AuditActor::Probe, &tx_id)
        .await
        .map_err(|e| {
            if e.contains("not found") {
                ToolError::not_found(e)
            } else {
                ToolError::internal(e)
            }
        })?;

    ok_ack(
        format!(
            "Rolled back rule transaction '{}' (removed {}, restored {}).",
            summary.transaction_id,
            summary.removed_rule_ids.len(),
            summary.restored_rule_ids.len()
        ),
        json!({
            "transaction_id": summary.transaction_id,
            "removed_rule_ids": summary.removed_rule_ids,
            "restored_rule_ids": summary.restored_rule_ids,
        }),
    )
}

pub async fn commit_rule_transaction(
    ctx: &Arc<ProbeContext>,
    args: Value,
) -> Result<ToolOutcome, ToolError> {
    let tx_id = require_str(&args, "transaction_id")?.to_string();
    let info = ctx
        .rules
        .commit_rule_transaction_from(AuditActor::Probe, &tx_id)
        .await
        .map_err(|e| {
            if e.contains("not found") {
                ToolError::not_found(e)
            } else {
                ToolError::internal(e)
            }
        })?;

    ok_ack(
        format!(
            "Committed rule transaction '{}' ({} rule(s) are now permanent).",
            info.transaction_id,
            info.rule_ids.len()
        ),
        json!({
            "transaction_id": info.transaction_id,
            "rule_ids": info.rule_ids,
        }),
    )
}

pub async fn list_rule_transactions(ctx: &Arc<ProbeContext>) -> Result<ToolOutcome, ToolError> {
    let transactions = ctx.rules.list_rule_transactions();
    ok_json(&json!({
        "count": transactions.len(),
        "transactions": transactions,
    }))
}
