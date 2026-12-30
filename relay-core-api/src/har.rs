use crate::event::CloseReason;
use crate::flow::{
    BodyData, Cookie, Flow, HttpLayer, HttpRequest, HttpResponse, Layer, NetworkInfo,
    ResponseTiming, TransportProtocol,
};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use url::Url;
use uuid::Uuid;

/// Tag applied to every flow created via HAR 1.2 import so operators and rules can distinguish
/// imported captures from live proxied traffic.
pub const IMPORTED_HAR_TAG: &str = "imported-har";

/// Resource limits enforced when importing a HAR 1.2 document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarImportLimits {
    /// Maximum entries imported from a single HAR document (default: 500).
    pub max_entries: usize,
    /// Maximum text/base64 body length kept per request or response (default: 10 MiB).
    pub max_body_bytes: usize,
}

impl Default for HarImportLimits {
    fn default() -> Self {
        Self {
            max_entries: 500,
            max_body_bytes: 10 * 1024 * 1024,
        }
    }
}

/// Result of parsing a HAR 1.2 document into [`Flow`] instances.
#[derive(Debug, Clone)]
pub struct HarImportParsed {
    pub flows: Vec<Flow>,
    pub skipped: usize,
    pub warnings: Vec<String>,
}

/// Convert a Flow to a HAR 1.2 entry.
/// Used by both the HTTP API and MCP probe for consistent output.
pub fn flow_to_har_entry(flow: &Flow) -> Value {
    let (request, response) = match &flow.layer {
        Layer::Http(http) => (&http.request, http.response.as_ref()),
        Layer::WebSocket(ws) => (&ws.handshake_request, Some(&ws.handshake_response)),
        // Not an HTTP exchange: there is nothing to measure, so report no timings rather than a set
        // of zeroes that read as measurements.
        _ => {
            return json!({
                "startedDateTime": flow.start_time.to_rfc3339(),
                "time": -1,
                "request": {},
                "response": {},
                "timings": {},
                "cache": {},
            });
        }
    };

    let req_headers: Vec<Value> = request
        .headers
        .iter()
        .map(|(k, v)| json!({ "name": k, "value": v }))
        .collect();
    let req_query: Vec<Value> = request
        .query
        .iter()
        .map(|(k, v)| json!({ "name": k, "value": v }))
        .collect();
    let req_cookies: Vec<Value> = request
        .cookies
        .iter()
        .map(|c| json!({ "name": c.name, "value": c.value }))
        .collect();

    let req_content_type = request
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.clone());

    let mut req_json = json!({
        "method": request.method,
        "url": request.url.to_string(),
        "httpVersion": request.version,
        "headers": req_headers,
        "queryString": req_query,
        "cookies": req_cookies,
        "headersSize": har_headers_size(&request.headers, &request.method, request.url.path(), request.url.query(), &request.version),
        "bodySize": request.body.as_ref().map(|b| b.size).unwrap_or(0),
    });
    if let Some(body) = &request.body
        && !body.content.is_empty()
    {
        req_json["postData"] = json!({
            "mimeType": req_content_type.unwrap_or_default(),
            "text": body.content,
        });
    }

    let resp_headers: Vec<Value> = response
        .map(|r| {
            r.headers
                .iter()
                .map(|(k, v)| json!({ "name": k, "value": v }))
                .collect()
        })
        .unwrap_or_default();
    let resp_cookies: Vec<Value> = response
        .map(|r| {
            r.cookies
                .iter()
                .map(|c| json!({ "name": c.name, "value": c.value }))
                .collect()
        })
        .unwrap_or_default();

    let mut resp_json = json!({});
    // HAR says `-1` means the phase was not measured and `0` means it was measured as instantaneous.
    // Every phase therefore starts as not-measured; only real observations replace that.
    let mut timings = json!({
        "send": -1, "wait": -1, "receive": -1,
        "connect": -1, "ssl": -1, "dns": -1, "blocked": -1,
    });

    if let Some(resp) = response {
        let resp_content_type = resp
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let redirect_url = resp
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();

        resp_json = json!({
            "status": resp.status,
            "statusText": resp.status_text,
            "httpVersion": resp.version,
            "headers": resp_headers,
            "cookies": resp_cookies,
            "content": {
                "size": resp.body.as_ref().map(|b| b.size).unwrap_or(0),
                "mimeType": resp_content_type,
                "text": resp.body.as_ref().map(|b| b.content.as_str()).unwrap_or(""),
            },
            "redirectURL": redirect_url,
            "headersSize": har_headers_size(&resp.headers, "", "", None, &resp.version),
            "bodySize": resp.body.as_ref().map(|b| b.size).unwrap_or(0),
        });

        // HAR's default is that `text` is literal. A captured binary body is stored base64, so
        // exporting it without this key tells every consumer the bytes are text — the same class of
        // lie as reporting an unmeasured timing as `0`.
        if let Some(body) = &resp.body
            && body.encoding == "base64"
        {
            resp_json["content"]["encoding"] = json!("base64");
        }

        if let Some(ttfb) = resp.timing.time_to_first_byte {
            timings["wait"] = json!(ttfb);
        }
        // `receive` is the remainder of the exchange, so it is only meaningful when both ends were
        // observed; otherwise it stays unknown rather than being derived from a fabricated zero.
        if let (Some(ttfb), Some(ttlb)) = (
            resp.timing.time_to_first_byte,
            resp.timing.time_to_last_byte,
        ) {
            timings["receive"] = json!(ttlb.saturating_sub(ttfb));
        }
        if let Some(c) = resp.timing.connect_time_ms {
            timings["connect"] = json!(c);
        }
        if let Some(s) = resp.timing.ssl_time_ms {
            timings["ssl"] = json!(s);
        }
    }

    // The total is the exchange's own duration when it was observed, and unknown otherwise.
    let total_time = response
        .and_then(|r| r.timing.time_to_last_byte)
        .map(|ms| ms as i64)
        .unwrap_or(-1);

    json!({
        "startedDateTime": flow.start_time.to_rfc3339(),
        "time": total_time,
        "request": req_json,
        "response": resp_json,
        "timings": timings,
        "cache": {},
        "_relaycore": {
            "flow_id": flow.id.to_string(),
            "client_ip": flow.network.client_ip,
            "server_ip": flow.network.server_ip,
            "tags": flow.tags,
        }
    })
}

/// Wrap pre-converted HAR entries in a standard HAR 1.2 `log` envelope.
///
/// Single source of truth shared by the HTTP API and MCP probe so creator metadata and envelope
/// version cannot drift between adapters.
pub fn entries_to_har_log(entries: Vec<Value>) -> Value {
    json!({
        "log": {
            "version": "1.2",
            "creator": { "name": "RelayCore", "version": env!("CARGO_PKG_VERSION") },
            "entries": entries
        }
    })
}

/// Convert a slice of flows into a complete HAR 1.2 `log` document.
pub fn flows_to_har_log(flows: &[Flow]) -> Value {
    let entries = flows.iter().map(flow_to_har_entry).collect();
    entries_to_har_log(entries)
}

/// Parse a HAR 1.2 document (`{ "log": { "entries": [...] } }` or `{ "entries": [...] }`) into
/// [`Flow`]s, bounded by `limits`.
///
/// Tolerates archives produced by Chrome DevTools, Firefox, Charles, Proxyman, mitmproxy, and
/// RelayCore itself. Malformed entries are skipped with warnings rather than rejecting the whole
/// archive, and every imported flow receives a fresh UUID plus the `imported-har` tag.
pub fn flows_from_har_log(
    har: &Value,
    limits: &HarImportLimits,
) -> Result<HarImportParsed, String> {
    let entries = har
        .get("log")
        .and_then(|log| log.get("entries"))
        .or_else(|| har.get("entries"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            "invalid HAR 1.2 document: expected 'log.entries' (or top-level 'entries') array"
                .to_string()
        })?;

    let mut flows = Vec::with_capacity(entries.len().min(limits.max_entries));
    let mut skipped = 0usize;
    let mut warnings = Vec::new();

    for (idx, entry) in entries.iter().enumerate() {
        if flows.len() >= limits.max_entries {
            let remaining = entries.len().saturating_sub(idx);
            skipped += remaining;
            warnings.push(format!(
                "HAR entry limit ({}) reached; skipped {remaining} remaining entries",
                limits.max_entries
            ));
            break;
        }
        match har_entry_to_flow(entry, limits, idx) {
            Ok((flow, entry_warnings)) => {
                warnings.extend(entry_warnings);
                flows.push(flow);
            }
            Err(reason) => {
                skipped += 1;
                if warnings.len() < 32 {
                    warnings.push(format!("entry[{idx}] skipped: {reason}"));
                }
            }
        }
    }

    Ok(HarImportParsed {
        flows,
        skipped,
        warnings,
    })
}

fn har_entry_to_flow(
    entry: &Value,
    limits: &HarImportLimits,
    idx: usize,
) -> Result<(Flow, Vec<String>), String> {
    let mut warnings = Vec::new();
    let req_obj = entry
        .get("request")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing request object".to_string())?;

    let raw_url = req_obj
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing request.url".to_string())?;
    let url = Url::parse(raw_url).map_err(|e| format!("invalid request.url '{raw_url}': {e}"))?;

    let method = req_obj
        .get("method")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let req_version = normalize_http_version(
        req_obj
            .get("httpVersion")
            .and_then(Value::as_str)
            .unwrap_or("HTTP/1.1"),
    );
    let req_headers = parse_har_name_value_pairs(req_obj.get("headers"));
    let req_cookies = parse_har_cookies(req_obj.get("cookies"));
    let req_query = {
        let parsed = parse_har_name_value_pairs(req_obj.get("queryString"));
        if parsed.is_empty() {
            url.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        } else {
            parsed
        }
    };
    let req_body = parse_har_post_data(req_obj.get("postData"), limits, idx, &mut warnings);

    let start_time = entry
        .get("startedDateTime")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);

    let total_ms = non_negative_ms(entry.get("time"));
    let timings = entry.get("timings");
    let wait_ms = timings.and_then(|t| non_negative_ms(t.get("wait")));
    let receive_ms = timings.and_then(|t| non_negative_ms(t.get("receive")));
    let connect_ms = timings.and_then(|t| non_negative_ms(t.get("connect")));
    let ssl_ms = timings.and_then(|t| non_negative_ms(t.get("ssl")));
    let ttlb = match (wait_ms, receive_ms) {
        (Some(w), Some(r)) => Some(w.saturating_add(r)),
        _ => total_ms,
    };

    let response = entry
        .get("response")
        .and_then(Value::as_object)
        .and_then(|resp| {
            let status = resp.get("status").and_then(Value::as_u64)?;
            if status == 0 || status > 599 {
                return None;
            }
            let status_u16 = status as u16;
            let status_text = resp
                .get("statusText")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let resp_version = normalize_http_version(
                resp.get("httpVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(&req_version),
            );
            let resp_headers = parse_har_name_value_pairs(resp.get("headers"));
            let resp_cookies = parse_har_cookies(resp.get("cookies"));
            let resp_body =
                parse_har_response_content(resp.get("content"), limits, idx, &mut warnings);

            Some(HttpResponse {
                status: status_u16,
                status_text,
                version: resp_version,
                headers: resp_headers,
                cookies: resp_cookies,
                body: resp_body,
                timing: ResponseTiming {
                    time_to_first_byte: wait_ms,
                    time_to_last_byte: ttlb,
                    connect_time_ms: connect_ms,
                    ssl_time_ms: ssl_ms,
                },
                trailers: Vec::new(),
                sse_events: Vec::new(),
                upstream_certificates: Vec::new(),
            })
        });

    let end_time = ttlb
        .or(total_ms)
        .map(|ms| start_time + Duration::milliseconds(ms as i64))
        .or_else(|| response.as_ref().map(|_| start_time));

    let relay_ext = entry.get("_relaycore").and_then(Value::as_object);
    let client_ip = relay_ext
        .and_then(|m| m.get("client_ip"))
        .and_then(Value::as_str)
        .unwrap_or("127.0.0.1")
        .to_string();
    let server_ip = relay_ext
        .and_then(|m| m.get("server_ip"))
        .and_then(Value::as_str)
        .or_else(|| entry.get("serverIPAddress").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or("0.0.0.0")
        .to_string();

    let mut tags: Vec<String> = relay_ext
        .and_then(|m| m.get("tags"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if !tags.iter().any(|t| t == IMPORTED_HAR_TAG) {
        tags.push(IMPORTED_HAR_TAG.to_string());
    }

    let tls = url.scheme().eq_ignore_ascii_case("https");
    let server_port = url
        .port_or_known_default()
        .unwrap_or(if tls { 443 } else { 80 });
    let server_host = url.host_str().map(|h| format!("{h}:{server_port}"));
    let sni = if tls {
        url.host_str().map(str::to_string)
    } else {
        None
    };

    let close_reason = response.as_ref().map(|_| CloseReason::Completed);
    let protocol_stack = if tls {
        vec!["tcp".to_string(), "tls".to_string(), "http".to_string()]
    } else {
        vec!["tcp".to_string(), "http".to_string()]
    };

    let flow = Flow {
        id: Uuid::new_v4(),
        start_time,
        end_time,
        close_reason,
        network: NetworkInfo {
            client_ip,
            client_port: 0,
            server_ip,
            server_port,
            server_host,
            protocol: TransportProtocol::TCP,
            tls,
            tls_version: None,
            sni,
            alpn: None,
        },
        layer: Layer::Http(HttpLayer {
            request: HttpRequest {
                method,
                url,
                version: req_version,
                headers: req_headers,
                cookies: req_cookies,
                query: req_query,
                body: req_body,
                trailers: Vec::new(),
            },
            response,
            error: None,
        }),
        tags,
        meta: HashMap::new(),
        resilience_trace: None,
        rule_variables: HashMap::new(),
        matched_rules: Vec::new(),
        connection_id: None,
        parent_flow_id: None,
        protocol_stack,
    };

    Ok((flow, warnings))
}

fn normalize_http_version(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "HTTP/1.1".to_string();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "h2" | "http/2" | "http/2.0" => "HTTP/2.0".to_string(),
        "h3" | "http/3" | "http/3.0" => "HTTP/3.0".to_string(),
        "http/1.0" => "HTTP/1.0".to_string(),
        "http/1.1" => "HTTP/1.1".to_string(),
        _ => trimmed.to_string(),
    }
}

fn non_negative_ms(v: Option<&Value>) -> Option<u64> {
    let num = v?.as_f64()?;
    if !num.is_finite() || num < 0.0 {
        None
    } else {
        Some(num.round() as u64)
    }
}

fn parse_har_name_value_pairs(val: Option<&Value>) -> Vec<(String, String)> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?;
            let value = item.get("value").and_then(Value::as_str).unwrap_or("");
            Some((name.to_string(), value.to_string()))
        })
        .collect()
}

fn parse_har_cookies(val: Option<&Value>) -> Vec<Cookie> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?.to_string();
            let value = item
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Some(Cookie {
                name,
                value,
                path: item.get("path").and_then(Value::as_str).map(str::to_string),
                domain: item
                    .get("domain")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                expires: item
                    .get("expires")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                http_only: item.get("httpOnly").and_then(Value::as_bool),
                secure: item.get("secure").and_then(Value::as_bool),
            })
        })
        .collect()
}

fn parse_har_post_data(
    val: Option<&Value>,
    limits: &HarImportLimits,
    idx: usize,
    warnings: &mut Vec<String>,
) -> Option<BodyData> {
    let obj = val?.as_object()?;
    let encoding = obj
        .get("encoding")
        .and_then(Value::as_str)
        .filter(|e| e.eq_ignore_ascii_case("base64"))
        .map(|_| "base64".to_string())
        .unwrap_or_else(|| "utf-8".to_string());

    let text = if let Some(t) = obj.get("text").and_then(Value::as_str) {
        t.to_string()
    } else {
        let params = obj.get("params").and_then(Value::as_array)?;
        params
            .iter()
            .filter_map(|p| {
                let k = p.get("name")?.as_str()?;
                let v = p.get("value").and_then(Value::as_str).unwrap_or("");
                Some(format!("{k}={v}"))
            })
            .collect::<Vec<_>>()
            .join("&")
    };

    if text.is_empty() {
        return None;
    }
    if text.len() > limits.max_body_bytes {
        warnings.push(format!(
            "entry[{idx}] request body ({} bytes) exceeded limit ({} bytes); omitted",
            text.len(),
            limits.max_body_bytes
        ));
        return None;
    }

    let size = if encoding == "base64" {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(&text)
            .map(|b| b.len() as u64)
            .unwrap_or(text.len() as u64)
    } else {
        text.len() as u64
    };

    Some(BodyData {
        encoding,
        content: text,
        size,
        grpc: None,
    })
}

fn parse_har_response_content(
    val: Option<&Value>,
    limits: &HarImportLimits,
    idx: usize,
    warnings: &mut Vec<String>,
) -> Option<BodyData> {
    let obj = val?.as_object()?;
    let text = obj.get("text").and_then(Value::as_str)?;
    if text.is_empty() {
        return None;
    }
    if text.len() > limits.max_body_bytes {
        warnings.push(format!(
            "entry[{idx}] response body ({} bytes) exceeded limit ({} bytes); omitted",
            text.len(),
            limits.max_body_bytes
        ));
        return None;
    }

    let encoding = obj
        .get("encoding")
        .and_then(Value::as_str)
        .filter(|e| e.eq_ignore_ascii_case("base64"))
        .map(|_| "base64".to_string())
        .unwrap_or_else(|| "utf-8".to_string());

    let declared_size = obj
        .get("size")
        .and_then(Value::as_i64)
        .filter(|&s| s >= 0)
        .map(|s| s as u64);
    let size = declared_size.unwrap_or_else(|| {
        if encoding == "base64" {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD
                .decode(text)
                .map(|b| b.len() as u64)
                .unwrap_or(text.len() as u64)
        } else {
            text.len() as u64
        }
    });

    Some(BodyData {
        encoding,
        content: text.to_string(),
        size,
        grpc: None,
    })
}

fn har_headers_size(
    headers: &[(String, String)],
    method: &str,
    path: &str,
    query: Option<&str>,
    version: &str,
) -> u64 {
    let start_line = if method.is_empty() {
        version.len() + 1 + 3 + 1 + 3 + 2
    } else {
        let q = query.map(|q| q.len() + 1).unwrap_or(0);
        method.len() + 1 + path.len() + q + 1 + version.len() + 2
    };
    let headers_bytes: usize = headers.iter().map(|(k, v)| k.len() + 2 + v.len() + 2).sum();
    (start_line + headers_bytes + 2) as u64
}
