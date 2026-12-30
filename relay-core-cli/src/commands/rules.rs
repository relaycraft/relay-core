use crate::args::RulesAction;
use crate::utils::{load_flow, load_rules};
use anyhow::{Context, Result};

use super::daemon_client::resolve_daemon;

pub async fn execute(action: RulesAction) -> Result<()> {
    match action {
        RulesAction::Validate { file } => match load_rules(&file) {
            Ok(rules) => println!("Valid rule set: {} rules found.", rules.len()),
            Err(e) => {
                eprintln!("Invalid rules file: {}", e);
                std::process::exit(1);
            }
        },
        RulesAction::Print { file, format } => match load_rules(&file) {
            Ok(rules) => {
                let output = if format == "json" {
                    serde_json::to_string_pretty(&rules)
                        .context("Failed to serialize rules as JSON")?
                } else {
                    serde_yaml::to_string(&rules).context("Failed to serialize rules as YAML")?
                };
                println!("{}", output);
            }
            Err(e) => {
                eprintln!("Failed to load rules: {}", e);
                std::process::exit(1);
            }
        },
        RulesAction::Test { file, flow } => {
            let rules = load_rules(&file)?;
            let flow_data = load_flow(&flow)?;

            println!(
                "Testing {} rules against flow {}...",
                rules.len(),
                flow_data.id
            );
            let mut matched = 0;
            for rule in rules {
                if rule.matches(&flow_data, "request") {
                    println!("✓ Rule '{}' matches request", rule.id);
                    matched += 1;
                } else if rule.matches(&flow_data, "response") {
                    println!("✓ Rule '{}' matches response", rule.id);
                    matched += 1;
                }
            }

            if matched == 0 {
                println!("No rules matched.");
                std::process::exit(1);
            }
        }
        RulesAction::List { api_url } => {
            // Two defects hid behind one default. The URL defaulted to `127.0.0.1:18082`, a port no
            // daemon binds (the control API defaults to 8082), and the request carried no
            // credential, which a token-protected daemon rejects. Either one alone made this
            // command fail against every live engine. Resolve the daemon and go through the shared
            // control client instead, as `flows` already did.
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let items = daemon.client("cli:relay rules list").rules().await?;
            if items.is_empty() {
                println!("No rules loaded.");
            } else {
                println!("{} active rules:", items.len());
                for (i, rule) in items.iter().enumerate() {
                    let id = rule.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                    let name = rule.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let active = rule
                        .get("active")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let stage = rule.get("stage").and_then(|v| v.as_str()).unwrap_or("?");
                    let status = if active { "✓" } else { "✗" };
                    println!("  {}. [{}] {} ({} {})", i + 1, status, id, stage, name);
                }
            }
        }
        RulesAction::Transactions { api_url, json } => {
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let url = format!("{}/api/v1/rules/transactions", daemon.base_url);
            let client = reqwest::Client::new();
            let mut req = client.get(&url);
            if let Some(token) = daemon.token.as_deref() {
                req = req.bearer_auth(token);
            }
            let val: serde_json::Value = req
                .send()
                .await
                .context("GET /api/v1/rules/transactions failed")?
                .error_for_status()
                .context("listing rule transactions failed")?
                .json()
                .await
                .context("decode rule transactions JSON")?;

            if json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                let list = val["transactions"].as_array().cloned().unwrap_or_default();
                if list.is_empty() {
                    println!("No active temporary rule transactions.");
                } else {
                    println!("{} active temporary rule transaction(s):", list.len());
                    for tx in &list {
                        let id = tx["transaction_id"].as_str().unwrap_or("?");
                        let count = tx["rule_ids"].as_array().map(Vec::len).unwrap_or(0);
                        let ttl = tx["ttl_secs"]
                            .as_u64()
                            .map(|s| format!("{s}s"))
                            .unwrap_or_else(|| "none".to_string());
                        let note = tx["note"].as_str().unwrap_or("");
                        println!("  - {id} ({count} rule(s), ttl={ttl}) {note}");
                    }
                }
            }
        }
        RulesAction::Commit { id, api_url, json } => {
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let url = format!("{}/api/v1/rules/transactions/{id}/commit", daemon.base_url);
            let client = reqwest::Client::new();
            let mut req = client.post(&url);
            if let Some(token) = daemon.token.as_deref() {
                req = req.bearer_auth(token);
            }
            let val: serde_json::Value = req
                .send()
                .await
                .context("POST /api/v1/rules/transactions/{id}/commit failed")?
                .error_for_status()
                .context("committing rule transaction failed")?
                .json()
                .await
                .context("decode commit response JSON")?;
            if json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                println!("Committed rule transaction {id} (rules are now permanent).");
            }
        }
        RulesAction::Rollback { id, api_url, json } => {
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let url = format!("{}/api/v1/rules/transactions/{id}", daemon.base_url);
            let client = reqwest::Client::new();
            let mut req = client.delete(&url);
            if let Some(token) = daemon.token.as_deref() {
                req = req.bearer_auth(token);
            }
            let val: serde_json::Value = req
                .send()
                .await
                .context("DELETE /api/v1/rules/transactions/{id} failed")?
                .error_for_status()
                .context("rolling back rule transaction failed")?
                .json()
                .await
                .context("decode rollback response JSON")?;
            if json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                let removed = val["removed_rule_ids"]
                    .as_array()
                    .map(Vec::len)
                    .unwrap_or(0);
                let restored = val["restored_rule_ids"]
                    .as_array()
                    .map(Vec::len)
                    .unwrap_or(0);
                println!("Rolled back transaction {id} (removed={removed}, restored={restored}).");
            }
        }
    }
    Ok(())
}
