//! CLI subcommands for managed listeners (`relay-core listeners list|start|stop`).

use crate::args::ListenersAction;
use anyhow::Result;
use relay_core_runtime::services::{ListenerMode, ListenerStartRequest};

use super::daemon_client::resolve_daemon;

pub async fn execute(action: ListenersAction) -> Result<()> {
    match action {
        ListenersAction::List { api_url, json } => {
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let items = daemon
                .client("cli:relay listeners list")
                .listeners()
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
                return Ok(());
            }
            if items.is_empty() {
                println!("No additional listeners running.");
            } else {
                println!("{} listener(s):", items.len());
                for item in &items {
                    let mode_desc = match &item.mode {
                        ListenerMode::Forward => "forward".to_string(),
                        ListenerMode::Reverse {
                            upstream,
                            preserve_host,
                            tls,
                            ..
                        } => {
                            let scheme = if *tls { "https-reverse" } else { "reverse" };
                            if *preserve_host {
                                format!("{scheme} -> {upstream} (preserve-host)")
                            } else {
                                format!("{scheme} -> {upstream}")
                            }
                        }
                    };
                    println!(
                        "  - {}  127.0.0.1:{}  [{:?}]  {}",
                        item.id, item.port, item.state, mode_desc
                    );
                }
            }
        }
        ListenersAction::Start {
            id,
            port,
            reverse,
            preserve_host,
            tls,
            tls_domain,
            tls_cert,
            tls_key,
            ca_cert,
            ca_key,
            api_url,
            json,
        } => {
            let mode = match reverse {
                Some(upstream) => ListenerMode::Reverse {
                    upstream,
                    preserve_host,
                    tls: tls || tls_cert.is_some() || tls_key.is_some(),
                    tls_domain,
                    tls_cert,
                    tls_key,
                },
                None => ListenerMode::Forward,
            };
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let status = daemon
                .client("cli:relay listeners start")
                .start_listener(&ListenerStartRequest {
                    id,
                    port,
                    mode,
                    ca_cert,
                    ca_key,
                })
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                println!(
                    "Listener '{}' started on 127.0.0.1:{}",
                    status.id, status.port
                );
            }
        }
        ListenersAction::Stop { id, api_url, json } => {
            let daemon = resolve_daemon(api_url.as_deref()).await?;
            let status = daemon
                .client("cli:relay listeners stop")
                .stop_listener(&id)
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                println!("Listener '{}' stopped.", status.id);
            }
        }
    }
    Ok(())
}
