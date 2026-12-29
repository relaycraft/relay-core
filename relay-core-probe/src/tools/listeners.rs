//! Managed listener tools (reverse proxy & multi-listener coexistence, decision 0015).

use super::{
    ToolError, ToolOutcome, ToolSpec, ack_output_schema, ok_ack, ok_json, require_str, tool,
};
use crate::server::ProbeContext;
use relay_core_runtime::services::{ListenerControlError, ListenerMode, ListenerStartRequest};
use rmcp::model::Tool;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

fn map_error(err: ListenerControlError) -> ToolError {
    match err {
        ListenerControlError::InvalidConfig(msg) => ToolError::invalid_arg(msg),
        ListenerControlError::NotFound(msg) => ToolError::not_found(msg),
        ListenerControlError::Conflict(msg) => ToolError::unavailable("listener_conflict", msg),
        ListenerControlError::StartFailed(msg) => ToolError::internal(msg),
    }
}

pub fn list_listeners_schema() -> Tool {
    tool(
        ToolSpec::read_only(
            "list_listeners",
            "List all additional managed proxy listeners (forward or reverse proxy) currently \
             registered on this daemon, including their bound ports and states.",
            json!({ "type": "object", "properties": {} }),
        )
        .with_output(json!({
            "type": "object",
            "properties": {
                "count": { "type": "integer" },
                "listeners": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["count", "listeners"]
        })),
    )
}

pub fn start_listener_schema() -> Tool {
    tool(
        ToolSpec::write(
            "start_listener",
            "Start an additional managed forward or reverse proxy listener that shares this \
             daemon's rules, scripts, policy and flow store. Binds synchronously so port \
             conflicts fail immediately. Pass `upstream` (e.g. `http://127.0.0.1:3000`) for \
             reverse proxy mode.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string", "description": "Unique listener identifier (e.g. 'api-reverse')" },
                    "port": { "type": "integer", "description": "Loopback listen port (0 picks an ephemeral port, default 0)" },
                    "mode": { "type": "string", "enum": ["forward", "reverse"], "description": "Listener mode; defaults to 'reverse' when `upstream` is given, otherwise 'forward'" },
                    "upstream": { "type": "string", "description": "Fixed HTTP/HTTPS upstream URL for reverse proxy mode (e.g. 'http://127.0.0.1:3000')" },
                    "preserve_host": { "type": "boolean", "description": "Reverse mode only: keep the client's original Host header instead of rewriting to the upstream authority (default false)" },
                    "tls": { "type": "boolean", "description": "Reverse mode only: terminate inbound HTTPS TLS using the daemon CA (or custom tls_cert/tls_key)" },
                    "tls_domain": { "type": "string", "description": "Reverse mode with tls=true: domain or IP for the auto-CA server certificate (default 'localhost')" },
                    "tls_cert": { "type": "string", "description": "Reverse mode only: custom server certificate chain PEM path (requires tls_key)" },
                    "tls_key": { "type": "string", "description": "Reverse mode only: custom server private key PEM path (requires tls_cert)" },
                    "ca_cert": { "type": "string", "description": "Optional override path to CA certificate PEM" },
                    "ca_key": { "type": "string", "description": "Optional override path to CA private key PEM" }
                }
            }),
            false,
            false,
        )
        .with_output(ack_output_schema(json!({
            "listener": { "type": "object" }
        }))),
    )
}

pub fn stop_listener_schema() -> Tool {
    tool(
        ToolSpec::write(
            "stop_listener",
            "Stop a managed listener by id without disturbing the primary proxy or other listeners.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string", "description": "Listener id to stop" }
                }
            }),
            true,
            true,
        )
        .with_output(ack_output_schema(json!({
            "listener": { "type": "object" }
        }))),
    )
}

pub async fn list_listeners(ctx: &Arc<ProbeContext>) -> Result<ToolOutcome, ToolError> {
    let listeners = ctx.listeners.list_listeners();
    ok_json(&json!({
        "count": listeners.len(),
        "listeners": listeners,
    }))
}

pub async fn start_listener(
    ctx: &Arc<ProbeContext>,
    args: Value,
) -> Result<ToolOutcome, ToolError> {
    let id = require_str(&args, "id")?.to_string();
    let port = match args.get("port") {
        None | Some(Value::Null) => 0,
        Some(v) => v
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .ok_or_else(|| ToolError::invalid_arg("port must be an integer between 0 and 65535"))?,
    };
    let upstream = args
        .get("upstream")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let preserve_host = args
        .get("preserve_host")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tls_cert = args
        .get("tls_cert")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let tls_key = args
        .get("tls_key")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let tls = args
        .get("tls")
        .and_then(Value::as_bool)
        .unwrap_or(tls_cert.is_some() || tls_key.is_some());
    let tls_domain = args
        .get("tls_domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mode_str = args.get("mode").and_then(Value::as_str);
    let mode = match (mode_str, upstream) {
        (Some("forward"), _) => ListenerMode::Forward,
        (Some("reverse"), Some(upstream)) | (None, Some(upstream)) => ListenerMode::Reverse {
            upstream,
            preserve_host,
            tls,
            tls_domain,
            tls_cert,
            tls_key,
        },
        (Some("reverse"), None) => {
            return Err(ToolError::invalid_arg(
                "reverse mode requires an `upstream` URL",
            ));
        }
        (None, None) => ListenerMode::Forward,
        (Some(other), _) => {
            return Err(ToolError::invalid_arg(format!(
                "invalid listener mode '{other}' (expected 'forward' or 'reverse')"
            )));
        }
    };

    let ca_cert = args
        .get("ca_cert")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let ca_key = args
        .get("ca_key")
        .and_then(Value::as_str)
        .map(PathBuf::from);

    let status = ctx
        .listeners
        .start_listener(ListenerStartRequest {
            id,
            port,
            mode,
            ca_cert,
            ca_key,
        })
        .await
        .map_err(map_error)?;

    let message = format!(
        "Listener '{}' is running on 127.0.0.1:{}",
        status.id, status.port
    );
    ok_ack(message, json!({ "listener": status }))
}

pub async fn stop_listener(ctx: &Arc<ProbeContext>, args: Value) -> Result<ToolOutcome, ToolError> {
    let id = require_str(&args, "id")?;
    let status = ctx.listeners.stop_listener(&id).map_err(map_error)?;
    let message = format!("Listener '{}' stopped", status.id);
    ok_ack(message, json!({ "listener": status }))
}
