//! Read-time semantic content inspection for captured HTTP bodies (roadmap §14).
//!
//! Nothing in this module runs on the proxy forwarding hot path and nothing it produces is stored
//! back into the capture. A detail read (HTTP API, MCP, TUI, or desktop UI) calls [`inspect_flow`]
//! or [`inspect_body`] to obtain a single, structured semantic view — GraphQL, JSON, XML,
//! `application/x-www-form-urlencoded`, `multipart/form-data`, gRPC, text, or bounded hex/base64
//! binary — with explicit size/part/field budgets and non-fatal fallback on malformed payloads.

use crate::binary_codecs::{decode_cbor, decode_msgpack};
use crate::flow::{BodyData, Direction, Flow, Layer, WebSocketLayer, WebSocketMessage};
use crate::grpc::GrpcBody;
use crate::socketio::{SocketIoPacket, looks_like_socketio_url, parse_socketio_frame};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Resource limits enforced by the semantic content inspector.
///
/// Any payload larger than `max_bytes` bypasses structured parsing and falls back to a bounded
/// preview with `budget_exceeded: true` so hostile or huge captures cannot stall a detail read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectBudget {
    /// Maximum raw body bytes inspected by structured parsers (default: 1 MiB).
    pub max_bytes: usize,
    /// Maximum multipart parts expanded (default: 256).
    pub max_parts: usize,
    /// Maximum form fields expanded (default: 1024).
    pub max_fields: usize,
    /// Maximum raw bytes rendered into a hex preview (default: 256).
    pub max_hex_bytes: usize,
    /// Maximum UTF-8 characters rendered into a text preview (default: 8192).
    pub max_text_chars: usize,
}

impl Default for InspectBudget {
    fn default() -> Self {
        Self {
            max_bytes: 1024 * 1024,
            max_parts: 256,
            max_fields: 1024,
            max_hex_bytes: 256,
            max_text_chars: 8192,
        }
    }
}

/// Content metadata extracted from HTTP headers and capture envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ContentMetadata {
    /// Normalized lowercase `type/subtype` from `Content-Type`, without parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// `charset` parameter from `Content-Type`, if declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charset: Option<String>,
    /// `boundary` parameter from `multipart/*` `Content-Type`, if declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<String>,
    /// Filename extracted from `Content-Disposition` (`filename*` preferred over `filename`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    /// Value of `Content-Encoding` header, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_encoding: Option<String>,
    /// Declared/observed original body size in bytes (`BodyData.size`).
    pub body_size: u64,
    /// Raw byte length available in the captured body buffer.
    pub stored_bytes: usize,
}

/// One key/value field from `application/x-www-form-urlencoded`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormField {
    pub name: String,
    pub value: String,
}

/// One part from a `multipart/*` body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultipartPart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub size: usize,
    pub is_binary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hex_preview: Option<String>,
    pub truncated: bool,
}

/// Structured semantic representation of one captured HTTP body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InspectedContent {
    Empty,
    GraphqlRequest {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation_name: Option<String>,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variables: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extensions: Option<Value>,
        /// Present when the request is a batched JSON array of GraphQL operations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        batch_count: Option<usize>,
    },
    GraphqlResponse {
        has_data: bool,
        error_count: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        errors: Vec<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extensions: Option<Value>,
    },
    Json {
        value: Value,
        root_type: String,
    },
    MessagePack {
        value: Value,
        root_type: String,
    },
    Cbor {
        value: Value,
        root_type: String,
    },
    FormUrlEncoded {
        fields: Vec<FormField>,
        total_fields: usize,
        truncated: bool,
    },
    Multipart {
        boundary: String,
        parts: Vec<MultipartPart>,
        total_parts: usize,
        truncated: bool,
    },
    Xml {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        root_tag: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        declaration: Option<String>,
        text: String,
        truncated: bool,
    },
    Grpc {
        body: GrpcBody,
        total_payload_bytes: u64,
        is_unary: bool,
    },
    Text {
        text: String,
        line_count: usize,
        truncated: bool,
    },
    Binary {
        hex_preview: String,
        preview_bytes: usize,
        total_bytes: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base64_preview: Option<String>,
        truncated: bool,
    },
}

/// Inspection outcome for one HTTP direction (`request` or `response`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BodyInspection {
    pub direction: String,
    pub metadata: ContentMetadata,
    pub content: InspectedContent,
    pub budget_exceeded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_error: Option<String>,
}

/// Semantic inspection of one captured WebSocket message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectedWebSocketMessage {
    pub message_id: String,
    pub direction: Direction,
    pub opcode: String,
    pub size: u64,
    pub content: InspectedWebSocketContent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_error: Option<String>,
}

/// Decoded payload of a WebSocket message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InspectedWebSocketContent {
    SocketIo {
        packet: SocketIoPacket,
    },
    Json {
        value: Value,
        root_type: String,
    },
    MessagePack {
        value: Value,
        root_type: String,
    },
    Cbor {
        value: Value,
        root_type: String,
    },
    Text {
        text: String,
        line_count: usize,
        truncated: bool,
    },
    Binary {
        hex_preview: String,
        preview_bytes: usize,
        total_bytes: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base64_preview: Option<String>,
        truncated: bool,
    },
}

/// Semantic inspection of an entire captured flow's HTTP bodies and WebSocket frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowInspection {
    pub flow_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<BodyInspection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<BodyInspection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub websocket_messages: Vec<InspectedWebSocketMessage>,
}

/// Inspect HTTP bodies or WebSocket frames of a captured flow.
///
/// For HTTP flows, inspects request and response bodies (promoting GraphQL responses when the
/// request is GraphQL). For WebSocket flows, inspects up to `budget.max_parts` messages (Socket.IO,
/// JSON, MessagePack/CBOR when negotiated by subprotocol, or bounded text/binary).
pub fn inspect_flow(flow: &Flow, budget: &InspectBudget) -> FlowInspection {
    match &flow.layer {
        Layer::Http(http) => {
            let request =
                http.request.body.as_ref().map(|body| {
                    inspect_body("request", &http.request.headers, body, false, budget)
                });

            let request_is_graphql = matches!(
                request.as_ref().map(|r| &r.content),
                Some(InspectedContent::GraphqlRequest { .. })
            ) || header_value(&http.request.headers, "content-type")
                .is_some_and(|ct| parse_mime_type(ct).as_deref() == Some("application/graphql"))
                || http
                    .request
                    .url
                    .path()
                    .to_ascii_lowercase()
                    .contains("graphql");

            let response = http.response.as_ref().and_then(|resp| {
                resp.body.as_ref().map(|body| {
                    inspect_body("response", &resp.headers, body, request_is_graphql, budget)
                })
            });

            FlowInspection {
                flow_id: flow.id.to_string(),
                request,
                response,
                websocket_messages: Vec::new(),
            }
        }
        Layer::WebSocket(ws) => FlowInspection {
            flow_id: flow.id.to_string(),
            request: None,
            response: None,
            websocket_messages: inspect_websocket_layer(ws, budget),
        },
        _ => FlowInspection {
            flow_id: flow.id.to_string(),
            request: None,
            response: None,
            websocket_messages: Vec::new(),
        },
    }
}

fn inspect_websocket_layer(
    ws: &WebSocketLayer,
    budget: &InspectBudget,
) -> Vec<InspectedWebSocketMessage> {
    let is_socketio = looks_like_socketio_url(ws.handshake_request.url.as_str());
    let subprotocol = header_value(&ws.handshake_response.headers, "sec-websocket-protocol")
        .or_else(|| header_value(&ws.handshake_request.headers, "sec-websocket-protocol"))
        .map(str::to_ascii_lowercase);

    ws.messages
        .iter()
        .take(budget.max_parts)
        .map(|msg| inspect_websocket_message(msg, is_socketio, subprotocol.as_deref(), budget))
        .collect()
}

fn inspect_websocket_message(
    msg: &WebSocketMessage,
    is_socketio_hint: bool,
    subprotocol: Option<&str>,
    budget: &InspectBudget,
) -> InspectedWebSocketMessage {
    let (raw_bytes, mut parse_error) = extract_raw_bytes(&msg.content);

    let content = if raw_bytes.len() > budget.max_bytes {
        parse_error = parse_error.or_else(|| {
            Some(format!(
                "message ({} bytes) exceeds inspection budget ({} bytes)",
                raw_bytes.len(),
                budget.max_bytes
            ))
        });
        ws_fallback_preview(&raw_bytes, budget)
    } else if msg.opcode.eq_ignore_ascii_case("text") {
        if let Ok(text) = std::str::from_utf8(&raw_bytes) {
            if let Some(packet) = parse_socketio_frame(text, is_socketio_hint) {
                InspectedWebSocketContent::SocketIo { packet }
            } else if looks_like_json(&raw_bytes)
                && let Ok(value) = serde_json::from_str::<Value>(text)
            {
                let root_type = json_root_type(&value).to_string();
                InspectedWebSocketContent::Json { value, root_type }
            } else {
                let line_count = text.lines().count().max(1);
                let (preview, truncated) = truncate_chars(text, budget.max_text_chars);
                InspectedWebSocketContent::Text {
                    text: preview,
                    line_count,
                    truncated,
                }
            }
        } else {
            ws_fallback_preview(&raw_bytes, budget)
        }
    } else if msg.opcode.eq_ignore_ascii_case("binary") {
        if subprotocol.is_some_and(|p| p.contains("msgpack")) {
            match decode_msgpack(&raw_bytes) {
                Ok(value) => {
                    let root_type = json_root_type(&value).to_string();
                    InspectedWebSocketContent::MessagePack { value, root_type }
                }
                Err(err) => {
                    parse_error = Some(format!("invalid MessagePack: {err}"));
                    ws_fallback_preview(&raw_bytes, budget)
                }
            }
        } else if subprotocol.is_some_and(|p| p.contains("cbor")) {
            match decode_cbor(&raw_bytes) {
                Ok(value) => {
                    let root_type = json_root_type(&value).to_string();
                    InspectedWebSocketContent::Cbor { value, root_type }
                }
                Err(err) => {
                    parse_error = Some(format!("invalid CBOR: {err}"));
                    ws_fallback_preview(&raw_bytes, budget)
                }
            }
        } else {
            ws_fallback_preview(&raw_bytes, budget)
        }
    } else {
        ws_fallback_preview(&raw_bytes, budget)
    };

    InspectedWebSocketMessage {
        message_id: msg.id.to_string(),
        direction: msg.direction.clone(),
        opcode: msg.opcode.clone(),
        size: msg.content.size,
        content,
        parse_error,
    }
}

fn ws_fallback_preview(bytes: &[u8], budget: &InspectBudget) -> InspectedWebSocketContent {
    match fallback_preview(bytes, budget) {
        InspectedContent::Text {
            text,
            line_count,
            truncated,
        } => InspectedWebSocketContent::Text {
            text,
            line_count,
            truncated,
        },
        InspectedContent::Binary {
            hex_preview,
            preview_bytes,
            total_bytes,
            base64_preview,
            truncated,
        } => InspectedWebSocketContent::Binary {
            hex_preview,
            preview_bytes,
            total_bytes,
            base64_preview,
            truncated,
        },
        _ => unreachable!("fallback_preview only emits Text or Binary"),
    }
}

/// Inspect one captured HTTP body with its headers under `budget`.
pub fn inspect_body(
    direction: &str,
    headers: &[(String, String)],
    body: &BodyData,
    is_graphql_response_hint: bool,
    budget: &InspectBudget,
) -> BodyInspection {
    let content_type = header_value(headers, "content-type");
    let content_disposition = header_value(headers, "content-disposition");
    let declared_encoding = header_value(headers, "content-encoding").map(str::to_string);

    let (mime_type, charset, boundary) = match content_type {
        Some(ct) => parse_content_type(ct),
        None => (None, None, None),
    };
    let filename = content_disposition.and_then(parse_disposition_filename);

    let (raw_bytes, decode_err) = extract_raw_bytes(body);

    let metadata = ContentMetadata {
        mime_type: mime_type.clone(),
        charset,
        boundary: boundary.clone(),
        filename,
        declared_encoding,
        body_size: body.size,
        stored_bytes: raw_bytes.len(),
    };

    if let Some(grpc) = &body.grpc {
        let total_payload_bytes = grpc.total_payload_bytes();
        let is_unary = grpc.is_unary();
        return BodyInspection {
            direction: direction.to_string(),
            metadata,
            content: InspectedContent::Grpc {
                body: grpc.clone(),
                total_payload_bytes,
                is_unary,
            },
            budget_exceeded: false,
            parse_error: decode_err,
        };
    }

    if raw_bytes.is_empty() {
        return BodyInspection {
            direction: direction.to_string(),
            metadata,
            content: InspectedContent::Empty,
            budget_exceeded: false,
            parse_error: decode_err,
        };
    }

    if raw_bytes.len() > budget.max_bytes {
        return BodyInspection {
            direction: direction.to_string(),
            metadata,
            content: fallback_preview(&raw_bytes, budget),
            budget_exceeded: true,
            parse_error: decode_err.or_else(|| {
                Some(format!(
                    "body ({} bytes) exceeds inspection budget ({} bytes)",
                    raw_bytes.len(),
                    budget.max_bytes
                ))
            }),
        };
    }

    let mut parse_error = decode_err;
    let mime = mime_type.as_deref().unwrap_or("");

    // 1. Direct GraphQL MIME (`application/graphql`)
    if mime == "application/graphql"
        && let Ok(text) = std::str::from_utf8(&raw_bytes)
    {
        let (op_type, op_name) = extract_graphql_operation(text);
        return BodyInspection {
            direction: direction.to_string(),
            metadata,
            content: InspectedContent::GraphqlRequest {
                operation_type: op_type,
                operation_name: op_name,
                query: truncate_chars(text, budget.max_text_chars).0,
                variables: None,
                extensions: None,
                batch_count: None,
            },
            budget_exceeded: false,
            parse_error,
        };
    }

    // 2. Multipart (`multipart/*` with boundary)
    if mime.starts_with("multipart/") {
        if let Some(ref b) = boundary {
            match parse_multipart(&raw_bytes, b, budget) {
                Ok((parts, total_parts, truncated)) => {
                    return BodyInspection {
                        direction: direction.to_string(),
                        metadata,
                        content: InspectedContent::Multipart {
                            boundary: b.clone(),
                            parts,
                            total_parts,
                            truncated,
                        },
                        budget_exceeded: false,
                        parse_error,
                    };
                }
                Err(err) => {
                    parse_error = Some(err);
                }
            }
        } else {
            parse_error =
                Some("multipart Content-Type is missing a boundary parameter".to_string());
        }
    }

    // 3. Form URL-encoded (`application/x-www-form-urlencoded`)
    if mime == "application/x-www-form-urlencoded" {
        if let Ok(text) = std::str::from_utf8(&raw_bytes) {
            let (fields, total_fields, truncated) = parse_form_urlencoded(text, budget.max_fields);
            return BodyInspection {
                direction: direction.to_string(),
                metadata,
                content: InspectedContent::FormUrlEncoded {
                    fields,
                    total_fields,
                    truncated,
                },
                budget_exceeded: false,
                parse_error,
            };
        } else {
            parse_error = Some("form-urlencoded body is not valid UTF-8".to_string());
        }
    }

    // 4. JSON (and GraphQL over JSON)
    let looks_json_mime = mime == "application/json"
        || mime == "text/json"
        || mime.ends_with("+json")
        || (mime.is_empty() && looks_like_json(&raw_bytes));

    if looks_json_mime {
        match serde_json::from_slice::<Value>(&raw_bytes) {
            Ok(value) => {
                if direction == "request" {
                    if let Some(gql) = try_decode_graphql_request(&value, budget.max_text_chars) {
                        return BodyInspection {
                            direction: direction.to_string(),
                            metadata,
                            content: gql,
                            budget_exceeded: false,
                            parse_error,
                        };
                    }
                } else if direction == "response"
                    && is_graphql_response_hint
                    && let Some(gql) = try_decode_graphql_response(&value)
                {
                    return BodyInspection {
                        direction: direction.to_string(),
                        metadata,
                        content: gql,
                        budget_exceeded: false,
                        parse_error,
                    };
                }

                let root_type = json_root_type(&value).to_string();
                return BodyInspection {
                    direction: direction.to_string(),
                    metadata,
                    content: InspectedContent::Json { value, root_type },
                    budget_exceeded: false,
                    parse_error,
                };
            }
            Err(err) => {
                if !mime.is_empty() {
                    parse_error = Some(format!("invalid JSON: {err}"));
                }
            }
        }
    }

    // 5. MessagePack (`application/msgpack`, `application/x-msgpack`, `application/vnd.msgpack`, `*+msgpack`)
    let looks_msgpack_mime = mime == "application/msgpack"
        || mime == "application/x-msgpack"
        || mime == "application/vnd.msgpack"
        || mime.ends_with("+msgpack");
    if looks_msgpack_mime {
        match decode_msgpack(&raw_bytes) {
            Ok(value) => {
                let root_type = json_root_type(&value).to_string();
                return BodyInspection {
                    direction: direction.to_string(),
                    metadata,
                    content: InspectedContent::MessagePack { value, root_type },
                    budget_exceeded: false,
                    parse_error,
                };
            }
            Err(err) => {
                parse_error = Some(format!("invalid MessagePack: {err}"));
            }
        }
    }

    // 6. CBOR (`application/cbor`, `*+cbor`)
    let looks_cbor_mime = mime == "application/cbor" || mime.ends_with("+cbor");
    if looks_cbor_mime {
        match decode_cbor(&raw_bytes) {
            Ok(value) => {
                let root_type = json_root_type(&value).to_string();
                return BodyInspection {
                    direction: direction.to_string(),
                    metadata,
                    content: InspectedContent::Cbor { value, root_type },
                    budget_exceeded: false,
                    parse_error,
                };
            }
            Err(err) => {
                parse_error = Some(format!("invalid CBOR: {err}"));
            }
        }
    }

    // 7. XML (`application/xml`, `text/xml`, `*+xml`)
    let looks_xml_mime = mime == "application/xml" || mime == "text/xml" || mime.ends_with("+xml");
    if looks_xml_mime {
        if let Ok(text) = std::str::from_utf8(&raw_bytes) {
            let trimmed = text.trim_start();
            if trimmed.starts_with('<') {
                let (declaration, root_tag) = extract_xml_summary(trimmed);
                let (preview, truncated) = truncate_chars(text, budget.max_text_chars);
                return BodyInspection {
                    direction: direction.to_string(),
                    metadata,
                    content: InspectedContent::Xml {
                        root_tag,
                        declaration,
                        text: preview,
                        truncated,
                    },
                    budget_exceeded: false,
                    parse_error,
                };
            } else {
                parse_error = Some("XML body does not start with '<'".to_string());
            }
        } else {
            parse_error = Some("XML body is not valid UTF-8".to_string());
        }
    }

    // 6. Fallback: Text or Binary hex/base64 preview
    BodyInspection {
        direction: direction.to_string(),
        metadata,
        content: fallback_preview(&raw_bytes, budget),
        budget_exceeded: false,
        parse_error,
    }
}

fn extract_raw_bytes(body: &BodyData) -> (Vec<u8>, Option<String>) {
    if body.encoding.eq_ignore_ascii_case("base64") {
        match base64::engine::general_purpose::STANDARD.decode(&body.content) {
            Ok(bytes) => (bytes, None),
            Err(err) => (
                body.content.as_bytes().to_vec(),
                Some(format!("failed to decode base64 body envelope: {err}")),
            ),
        }
    } else {
        (body.content.as_bytes().to_vec(), None)
    }
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn parse_mime_type(ct: &str) -> Option<String> {
    let media = ct.split(';').next()?.trim().to_ascii_lowercase();
    if media.is_empty() { None } else { Some(media) }
}

fn parse_content_type(ct: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut parts = ct.split(';');
    let mime = parts
        .next()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut charset = None;
    let mut boundary = None;
    for param in parts {
        let Some((k, v)) = param.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = unquote(v.trim());
        if val.is_empty() {
            continue;
        }
        if key == "charset" && charset.is_none() {
            charset = Some(val);
        } else if key == "boundary" && boundary.is_none() {
            boundary = Some(val);
        }
    }
    (mime, charset, boundary)
}

fn parse_disposition_filename(header: &str) -> Option<String> {
    let mut fallback_filename = None;
    for param in header.split(';').skip(1) {
        let Some((k, v)) = param.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        if key == "filename*" {
            // RFC 5987: charset'lang'percent-encoded-value
            if let Some((_, encoded)) = val.rsplit_once('\'') {
                return Some(percent_decode(encoded, false));
            }
            return Some(unquote(val));
        } else if key == "filename" && fallback_filename.is_none() {
            let name = unquote(val);
            if !name.is_empty() {
                fallback_filename = Some(name);
            }
        }
    }
    fallback_filename
}

fn parse_disposition_name(header: &str) -> Option<String> {
    for param in header.split(';').skip(1) {
        let Some((k, v)) = param.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case("name") {
            let val = unquote(v.trim());
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn unquote(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else {
        trimmed.to_string()
    }
}

fn looks_like_json(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| b == b'{' || b == b'[')
}

fn json_root_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn try_decode_graphql_request(value: &Value, max_query_chars: usize) -> Option<InspectedContent> {
    match value {
        Value::Object(map) => decode_graphql_object(map, None, max_query_chars),
        Value::Array(items) if !items.is_empty() => {
            // Batched GraphQL request: every item must look like a GraphQL object with a string `query`.
            let all_graphql = items.iter().all(|item| {
                item.as_object()
                    .and_then(|o| o.get("query"))
                    .and_then(Value::as_str)
                    .is_some()
            });
            if !all_graphql {
                return None;
            }
            let first = items[0].as_object()?;
            decode_graphql_object(first, Some(items.len()), max_query_chars)
        }
        _ => None,
    }
}

fn decode_graphql_object(
    map: &serde_json::Map<String, Value>,
    batch_count: Option<usize>,
    max_query_chars: usize,
) -> Option<InspectedContent> {
    let query_str = map.get("query")?.as_str()?;
    if query_str.trim().is_empty() {
        return None;
    }
    let (parsed_type, parsed_name) = extract_graphql_operation(query_str);
    let explicit_name = map
        .get("operationName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    Some(InspectedContent::GraphqlRequest {
        operation_type: parsed_type,
        operation_name: explicit_name.or(parsed_name),
        query: truncate_chars(query_str, max_query_chars).0,
        variables: map.get("variables").cloned().filter(|v| !v.is_null()),
        extensions: map.get("extensions").cloned().filter(|v| !v.is_null()),
        batch_count,
    })
}

fn try_decode_graphql_response(value: &Value) -> Option<InspectedContent> {
    let map = value.as_object()?;
    let has_data_key = map.contains_key("data");
    let has_errors_key = map.contains_key("errors");
    if !has_data_key && !has_errors_key {
        return None;
    }
    let errors = map
        .get("errors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let data = map.get("data").cloned();
    let has_data = data.as_ref().is_some_and(|d| !d.is_null());
    Some(InspectedContent::GraphqlResponse {
        has_data,
        error_count: errors.len(),
        errors,
        data,
        extensions: map.get("extensions").cloned().filter(|v| !v.is_null()),
    })
}

/// Extract `(operation_type, operation_name)` from a GraphQL query document.
fn extract_graphql_operation(query: &str) -> (Option<String>, Option<String>) {
    // Strip leading whitespace and `#` comment lines.
    let mut rest = query;
    loop {
        rest = rest.trim_start();
        if let Some(after_comment) = rest.strip_prefix('#') {
            match after_comment.find('\n') {
                Some(idx) => rest = &after_comment[idx + 1..],
                None => return (None, None),
            }
        } else {
            break;
        }
    }

    if rest.starts_with('{') {
        return (Some("query".to_string()), None);
    }

    for kw in ["query", "mutation", "subscription"] {
        if let Some(after_kw) = rest.strip_prefix(kw) {
            let next_boundary = after_kw
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || c == '{' || c == '(');
            if !next_boundary {
                continue;
            }
            let after_ws = after_kw.trim_start();
            let name: String = after_ws
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let op_name = if name.is_empty() { None } else { Some(name) };
            return (Some(kw.to_string()), op_name);
        }
    }

    (None, None)
}

fn parse_form_urlencoded(text: &str, max_fields: usize) -> (Vec<FormField>, usize, bool) {
    let mut fields = Vec::new();
    let mut total = 0usize;
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        total += 1;
        if fields.len() < max_fields {
            let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
            fields.push(FormField {
                name: percent_decode(raw_k, true),
                value: percent_decode(raw_v, true),
            });
        }
    }
    let truncated = total > fields.len();
    (fields, total, truncated)
}

fn percent_decode(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_multipart(
    bytes: &[u8],
    boundary: &str,
    budget: &InspectBudget,
) -> Result<(Vec<MultipartPart>, usize, bool), String> {
    let delimiter = format!("--{boundary}").into_bytes();
    let positions = find_all_subslices(bytes, &delimiter);
    if positions.is_empty() {
        return Err(format!(
            "multipart boundary '--{boundary}' not found in body"
        ));
    }

    let mut parts = Vec::new();
    let mut total_parts = 0usize;

    for window in positions.windows(2) {
        let start = window[0] + delimiter.len();
        let end = window[1];
        if start >= end {
            continue;
        }
        // Check closing delimiter `--` right after the previous boundary.
        if bytes[start..].starts_with(b"--") {
            break;
        }
        let mut slice = &bytes[start..end];
        // Strip leading CRLF or LF after boundary line.
        if let Some(rest) = slice.strip_prefix(b"\r\n") {
            slice = rest;
        } else if let Some(rest) = slice.strip_prefix(b"\n") {
            slice = rest;
        }
        // Strip trailing CRLF or LF before next boundary.
        if let Some(rest) = slice.strip_suffix(b"\r\n") {
            slice = rest;
        } else if let Some(rest) = slice.strip_suffix(b"\n") {
            slice = rest;
        }

        total_parts += 1;
        if parts.len() >= budget.max_parts {
            continue;
        }

        let (header_bytes, payload) = split_part_headers_and_body(slice);
        let mut name = None;
        let mut filename = None;
        let mut content_type = None;

        if let Ok(header_str) = std::str::from_utf8(header_bytes) {
            for line in header_str.lines() {
                let Some((k, v)) = line.split_once(':') else {
                    continue;
                };
                let k = k.trim();
                let v = v.trim();
                if k.eq_ignore_ascii_case("content-disposition") {
                    name = parse_disposition_name(v);
                    filename = parse_disposition_filename(v);
                } else if k.eq_ignore_ascii_case("content-type") {
                    content_type = Some(v.to_string());
                }
            }
        }

        let is_binary = is_likely_binary(payload);
        let (text_preview, hex_preview, truncated) = if is_binary {
            let preview_len = payload.len().min(budget.max_hex_bytes);
            (
                None,
                Some(encode_hex(&payload[..preview_len])),
                payload.len() > preview_len,
            )
        } else {
            let text = std::str::from_utf8(payload).unwrap_or("");
            let (preview, truncated) = truncate_chars(text, budget.max_text_chars);
            (Some(preview), None, truncated)
        };

        parts.push(MultipartPart {
            name,
            filename,
            content_type,
            size: payload.len(),
            is_binary,
            text_preview,
            hex_preview,
            truncated,
        });
    }

    if total_parts == 0 {
        return Err("multipart body contained boundary markers but no parts".to_string());
    }

    let truncated = total_parts > parts.len();
    Ok((parts, total_parts, truncated))
}

fn find_all_subslices(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }
    let mut positions = Vec::new();
    let mut i = 0;
    while i + needle.len() <= haystack.len() {
        if &haystack[i..i + needle.len()] == needle {
            positions.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    positions
}

fn split_part_headers_and_body(slice: &[u8]) -> (&[u8], &[u8]) {
    if let Some(pos) = find_subslice(slice, b"\r\n\r\n") {
        return (&slice[..pos], &slice[pos + 4..]);
    }
    if let Some(pos) = find_subslice(slice, b"\n\n") {
        return (&slice[..pos], &slice[pos + 2..]);
    }
    (&[], slice)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn extract_xml_summary(trimmed: &str) -> (Option<String>, Option<String>) {
    let mut rest = trimmed;
    let mut declaration = None;
    if rest.starts_with("<?xml")
        && let Some(end) = rest.find("?>")
    {
        declaration = Some(rest[..end + 2].to_string());
        rest = rest[end + 2..].trim_start();
    }
    // Skip comments and DOCTYPE declarations before the root element.
    loop {
        if rest.starts_with("<!--")
            && let Some(end) = rest.find("-->")
        {
            rest = rest[end + 3..].trim_start();
            continue;
        } else if rest.starts_with("<!")
            && let Some(end) = rest.find('>')
        {
            rest = rest[end + 1..].trim_start();
            continue;
        }
        break;
    }

    let root_tag = rest.strip_prefix('<').and_then(|after_lt| {
        let name: String = after_lt
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != '>' && *c != '/')
            .collect();
        if name.is_empty() { None } else { Some(name) }
    });

    (declaration, root_tag)
}

fn fallback_preview(bytes: &[u8], budget: &InspectBudget) -> InspectedContent {
    if !is_likely_binary(bytes)
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        let line_count = text.lines().count().max(1);
        let (preview, truncated) = truncate_chars(text, budget.max_text_chars);
        return InspectedContent::Text {
            text: preview,
            line_count,
            truncated,
        };
    }
    let preview_bytes = bytes.len().min(budget.max_hex_bytes);
    let slice = &bytes[..preview_bytes];
    InspectedContent::Binary {
        hex_preview: encode_hex(slice),
        preview_bytes,
        total_bytes: bytes.len(),
        base64_preview: Some(base64::engine::general_purpose::STANDARD.encode(slice)),
        truncated: bytes.len() > preview_bytes,
    }
}

fn is_likely_binary(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let sample = &bytes[..bytes.len().min(4096)];
    if sample.contains(&0) {
        return true;
    }
    if std::str::from_utf8(bytes).is_err() {
        return true;
    }
    let control_count = sample
        .iter()
        .filter(|&&b| b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t'))
        .count();
    control_count * 10 > sample.len()
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn truncate_chars(s: &str, max_chars: usize) -> (String, bool) {
    let mut iter = s.chars();
    let prefix: String = iter.by_ref().take(max_chars).collect();
    let truncated = iter.next().is_some();
    (prefix, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{
        HttpLayer, HttpRequest, HttpResponse, NetworkInfo, ResponseTiming, TransportProtocol,
    };
    use chrono::Utc;
    use std::collections::HashMap;
    use url::Url;
    use uuid::Uuid;

    fn text_body(s: &str) -> BodyData {
        BodyData {
            encoding: "utf-8".to_string(),
            content: s.to_string(),
            size: s.len() as u64,
            grpc: None,
        }
    }

    fn base64_body(bytes: &[u8]) -> BodyData {
        BodyData {
            encoding: "base64".to_string(),
            content: base64::engine::general_purpose::STANDARD.encode(bytes),
            size: bytes.len() as u64,
            grpc: None,
        }
    }

    fn sample_http_flow(
        url: &str,
        req_headers: Vec<(&str, &str)>,
        req_body: Option<BodyData>,
        resp_headers: Vec<(&str, &str)>,
        resp_body: Option<BodyData>,
    ) -> Flow {
        Flow {
            id: Uuid::new_v4(),
            start_time: Utc::now(),
            end_time: Some(Utc::now()),
            network: NetworkInfo {
                client_ip: "127.0.0.1".to_string(),
                client_port: 12345,
                server_ip: "127.0.0.1".to_string(),
                server_port: 8080,
                server_host: Some("api.example.com".to_string()),
                protocol: TransportProtocol::TCP,
                tls: false,
                sni: None,
                tls_version: None,
                alpn: None,
            },
            layer: Layer::Http(HttpLayer {
                request: HttpRequest {
                    method: "POST".to_string(),
                    url: Url::parse(url).unwrap(),
                    version: "HTTP/1.1".to_string(),
                    headers: req_headers
                        .into_iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                    trailers: Vec::new(),
                    cookies: Vec::new(),
                    query: Vec::new(),
                    body: req_body,
                },
                response: Some(HttpResponse {
                    status: 200,
                    status_text: "OK".to_string(),
                    version: "HTTP/1.1".to_string(),
                    headers: resp_headers
                        .into_iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                    trailers: Vec::new(),
                    cookies: Vec::new(),
                    body: resp_body,
                    timing: ResponseTiming {
                        time_to_first_byte: None,
                        time_to_last_byte: None,
                        connect_time_ms: None,
                        ssl_time_ms: None,
                    },
                    sse_events: Vec::new(),
                    upstream_certificates: Vec::new(),
                }),
                error: None,
            }),
            tags: Vec::new(),
            meta: HashMap::new(),
            resilience_trace: None,
            rule_variables: HashMap::new(),
            matched_rules: Vec::new(),
            close_reason: None,
            connection_id: None,
            parent_flow_id: None,
            protocol_stack: Vec::new(),
        }
    }

    #[test]
    fn inspects_graphql_request_and_response() {
        let req = text_body(
            r#"{"operationName":"GetUser","query":"query GetUser($id: ID!) { user(id: $id) { name } }","variables":{"id":"42"}}"#,
        );
        let resp = text_body(r#"{"data":{"user":{"name":"Ada"}},"errors":[{"message":"warn"}]}"#);
        let flow = sample_http_flow(
            "https://api.example.com/graphql",
            vec![("Content-Type", "application/json; charset=utf-8")],
            Some(req),
            vec![("Content-Type", "application/json")],
            Some(resp),
        );

        let inspected = inspect_flow(&flow, &InspectBudget::default());
        let req_view = inspected.request.expect("request inspected");
        assert_eq!(
            req_view.metadata.mime_type.as_deref(),
            Some("application/json")
        );
        assert_eq!(req_view.metadata.charset.as_deref(), Some("utf-8"));
        match req_view.content {
            InspectedContent::GraphqlRequest {
                operation_type,
                operation_name,
                variables,
                batch_count,
                ..
            } => {
                assert_eq!(operation_type.as_deref(), Some("query"));
                assert_eq!(operation_name.as_deref(), Some("GetUser"));
                assert_eq!(variables.unwrap()["id"], "42");
                assert_eq!(batch_count, None);
            }
            other => panic!("expected GraphqlRequest, got {other:?}"),
        }

        let resp_view = inspected.response.expect("response inspected");
        match resp_view.content {
            InspectedContent::GraphqlResponse {
                has_data,
                error_count,
                data,
                ..
            } => {
                assert!(has_data);
                assert_eq!(error_count, 1);
                assert_eq!(data.unwrap()["user"]["name"], "Ada");
            }
            other => panic!("expected GraphqlResponse, got {other:?}"),
        }
    }

    #[test]
    fn inspects_batched_and_raw_graphql_requests() {
        let batched = text_body(
            r#"[{"query":"mutation CreateItem { createItem { id } }"},{"query":"{ ping }"}]"#,
        );
        let view = inspect_body(
            "request",
            &[("content-type".to_string(), "application/json".to_string())],
            &batched,
            false,
            &InspectBudget::default(),
        );
        match view.content {
            InspectedContent::GraphqlRequest {
                operation_type,
                operation_name,
                batch_count,
                ..
            } => {
                assert_eq!(operation_type.as_deref(), Some("mutation"));
                assert_eq!(operation_name.as_deref(), Some("CreateItem"));
                assert_eq!(batch_count, Some(2));
            }
            other => panic!("expected batched GraphqlRequest, got {other:?}"),
        }

        let raw = text_body("# comment\n{ viewer { login } }");
        let raw_view = inspect_body(
            "request",
            &[(
                "content-type".to_string(),
                "application/graphql".to_string(),
            )],
            &raw,
            false,
            &InspectBudget::default(),
        );
        match raw_view.content {
            InspectedContent::GraphqlRequest {
                operation_type,
                operation_name,
                ..
            } => {
                assert_eq!(operation_type.as_deref(), Some("query"));
                assert_eq!(operation_name, None);
            }
            other => panic!("expected raw GraphqlRequest, got {other:?}"),
        }
    }

    #[test]
    fn inspects_form_urlencoded_with_budget_and_percent_decoding() {
        let body = text_body("user=Ada+Lovelace&note=100%25+%E6%B5%8B%E8%AF%95&extra=3");
        let budget = InspectBudget {
            max_fields: 2,
            ..InspectBudget::default()
        };
        let view = inspect_body(
            "request",
            &[(
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            )],
            &body,
            false,
            &budget,
        );
        match view.content {
            InspectedContent::FormUrlEncoded {
                fields,
                total_fields,
                truncated,
            } => {
                assert_eq!(total_fields, 3);
                assert!(truncated);
                assert_eq!(fields.len(), 2);
                assert_eq!(fields[0].name, "user");
                assert_eq!(fields[0].value, "Ada Lovelace");
                assert_eq!(fields[1].value, "100% 测试");
            }
            other => panic!("expected FormUrlEncoded, got {other:?}"),
        }
    }

    #[test]
    fn inspects_multipart_text_and_binary_parts() {
        let mut raw = Vec::new();
        raw.extend_from_slice(
            b"----BOUND\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nhello world\r\n",
        );
        raw.extend_from_slice(
            b"----BOUND\r\nContent-Disposition: form-data; name=\"avatar\"; filename=\"pic.png\"\r\nContent-Type: image/png\r\n\r\n",
        );
        raw.extend_from_slice(&[0x89, 0x50, 0x4e, 0x47, 0x00, 0x01]);
        raw.extend_from_slice(b"\r\n----BOUND--\r\n");

        let view = inspect_body(
            "request",
            &[(
                "Content-Type".to_string(),
                "multipart/form-data; boundary=\"--BOUND\"".to_string(),
            )],
            &base64_body(&raw),
            false,
            &InspectBudget::default(),
        );
        assert_eq!(view.metadata.boundary.as_deref(), Some("--BOUND"));
        match view.content {
            InspectedContent::Multipart {
                parts,
                total_parts,
                truncated,
                ..
            } => {
                assert_eq!(total_parts, 2);
                assert!(!truncated);
                assert_eq!(parts[0].name.as_deref(), Some("title"));
                assert!(!parts[0].is_binary);
                assert_eq!(parts[0].text_preview.as_deref(), Some("hello world"));

                assert_eq!(parts[1].name.as_deref(), Some("avatar"));
                assert_eq!(parts[1].filename.as_deref(), Some("pic.png"));
                assert_eq!(parts[1].content_type.as_deref(), Some("image/png"));
                assert!(parts[1].is_binary);
                assert_eq!(parts[1].hex_preview.as_deref(), Some("89504e470001"));
            }
            other => panic!("expected Multipart, got {other:?}"),
        }
    }

    #[test]
    fn inspects_xml_and_disposition_filename() {
        let body = text_body("<?xml version=\"1.0\"?><!-- note --><rss version=\"2.0\"></rss>");
        let view = inspect_body(
            "response",
            &[
                (
                    "Content-Type".to_string(),
                    "application/rss+xml".to_string(),
                ),
                (
                    "Content-Disposition".to_string(),
                    "attachment; filename=\"feed.xml\"; filename*=UTF-8''%E6%B5%8B%E8%AF%95.xml"
                        .to_string(),
                ),
            ],
            &body,
            false,
            &InspectBudget::default(),
        );
        assert_eq!(view.metadata.filename.as_deref(), Some("测试.xml"));
        match view.content {
            InspectedContent::Xml {
                root_tag,
                declaration,
                ..
            } => {
                assert_eq!(declaration.as_deref(), Some("<?xml version=\"1.0\"?>"));
                assert_eq!(root_tag.as_deref(), Some("rss"));
            }
            other => panic!("expected Xml, got {other:?}"),
        }
    }

    #[test]
    fn malformed_json_falls_back_cleanly_with_parse_error() {
        let body = text_body("{not valid json");
        let view = inspect_body(
            "response",
            &[("Content-Type".to_string(), "application/json".to_string())],
            &body,
            false,
            &InspectBudget::default(),
        );
        assert!(
            view.parse_error
                .as_deref()
                .unwrap()
                .contains("invalid JSON")
        );
        assert!(matches!(view.content, InspectedContent::Text { .. }));
    }

    #[test]
    fn oversized_body_respects_budget_without_parsing() {
        let big_json = format!("{{\"k\":\"{}\"}}", "a".repeat(2048));
        let budget = InspectBudget {
            max_bytes: 512,
            max_text_chars: 64,
            ..InspectBudget::default()
        };
        let view = inspect_body(
            "response",
            &[("Content-Type".to_string(), "application/json".to_string())],
            &text_body(&big_json),
            false,
            &budget,
        );
        assert!(view.budget_exceeded);
        match view.content {
            InspectedContent::Text {
                text, truncated, ..
            } => {
                assert_eq!(text.chars().count(), 64);
                assert!(truncated);
            }
            other => panic!("expected bounded Text fallback, got {other:?}"),
        }
    }

    #[test]
    fn binary_body_emits_bounded_hex_and_base64_preview() {
        let bytes: Vec<u8> = (0..100).map(|i| if i == 0 { 0 } else { i }).collect();
        let budget = InspectBudget {
            max_hex_bytes: 8,
            ..InspectBudget::default()
        };
        let view = inspect_body(
            "response",
            &[(
                "Content-Type".to_string(),
                "application/octet-stream".to_string(),
            )],
            &base64_body(&bytes),
            false,
            &budget,
        );
        match view.content {
            InspectedContent::Binary {
                hex_preview,
                preview_bytes,
                total_bytes,
                base64_preview,
                truncated,
            } => {
                assert_eq!(preview_bytes, 8);
                assert_eq!(total_bytes, 100);
                assert!(truncated);
                assert_eq!(hex_preview, "0001020304050607");
                assert!(base64_preview.is_some());
            }
            other => panic!("expected Binary, got {other:?}"),
        }
    }

    #[test]
    fn inspects_msgpack_and_cbor_http_bodies_with_fallback_on_corrupt_bytes() {
        // MessagePack: { "ok": true }
        let msgpack_bytes = vec![0x81, 0xa2, b'o', b'k', 0xc3];
        let mp_view = inspect_body(
            "response",
            &[(
                "Content-Type".to_string(),
                "application/msgpack".to_string(),
            )],
            &base64_body(&msgpack_bytes),
            false,
            &InspectBudget::default(),
        );
        assert!(mp_view.parse_error.is_none());
        match mp_view.content {
            InspectedContent::MessagePack { value, root_type } => {
                assert_eq!(root_type, "object");
                assert_eq!(value["ok"], true);
            }
            other => panic!("expected MessagePack, got {other:?}"),
        }

        // CBOR: { "v": 42 }
        let cbor_bytes = vec![0xa1, 0x61, b'v', 0x18, 42];
        let cbor_view = inspect_body(
            "response",
            &[("Content-Type".to_string(), "application/cbor".to_string())],
            &base64_body(&cbor_bytes),
            false,
            &InspectBudget::default(),
        );
        assert!(cbor_view.parse_error.is_none());
        match cbor_view.content {
            InspectedContent::Cbor { value, root_type } => {
                assert_eq!(root_type, "object");
                assert_eq!(value["v"], 42);
            }
            other => panic!("expected Cbor, got {other:?}"),
        }

        // Corrupt MessagePack falls back to Binary with parse_error
        let corrupt = inspect_body(
            "response",
            &[(
                "Content-Type".to_string(),
                "application/x-msgpack".to_string(),
            )],
            &base64_body(&[0xc1, 0x00]),
            false,
            &InspectBudget::default(),
        );
        assert!(
            corrupt
                .parse_error
                .as_deref()
                .unwrap()
                .contains("invalid MessagePack")
        );
        assert!(matches!(corrupt.content, InspectedContent::Binary { .. }));
    }

    #[test]
    fn inspects_websocket_socketio_and_json_frames() {
        let ws_flow = Flow {
            id: Uuid::new_v4(),
            start_time: Utc::now(),
            end_time: Some(Utc::now()),
            network: NetworkInfo {
                client_ip: "127.0.0.1".to_string(),
                client_port: 50000,
                server_ip: "127.0.0.1".to_string(),
                server_port: 8080,
                server_host: Some("chat.example.com".to_string()),
                protocol: TransportProtocol::TCP,
                tls: false,
                sni: None,
                tls_version: None,
                alpn: None,
            },
            layer: Layer::WebSocket(WebSocketLayer {
                handshake_request: HttpRequest {
                    method: "GET".to_string(),
                    url: Url::parse("ws://chat.example.com/socket.io/?EIO=4&transport=websocket")
                        .unwrap(),
                    version: "HTTP/1.1".to_string(),
                    headers: Vec::new(),
                    trailers: Vec::new(),
                    cookies: Vec::new(),
                    query: Vec::new(),
                    body: None,
                },
                handshake_response: HttpResponse {
                    status: 101,
                    status_text: "Switching Protocols".to_string(),
                    version: "HTTP/1.1".to_string(),
                    headers: Vec::new(),
                    trailers: Vec::new(),
                    cookies: Vec::new(),
                    body: None,
                    timing: ResponseTiming {
                        time_to_first_byte: None,
                        time_to_last_byte: None,
                        connect_time_ms: None,
                        ssl_time_ms: None,
                    },
                    sse_events: Vec::new(),
                    upstream_certificates: Vec::new(),
                },
                messages: vec![
                    WebSocketMessage {
                        id: Uuid::new_v4(),
                        timestamp: Utc::now(),
                        direction: Direction::ServerToClient,
                        content: text_body(r#"0{"sid":"abc","pingInterval":25000}"#),
                        opcode: "Text".to_string(),
                    },
                    WebSocketMessage {
                        id: Uuid::new_v4(),
                        timestamp: Utc::now(),
                        direction: Direction::ClientToServer,
                        content: text_body(r#"42/chat,5["send",{"msg":"hi"}]"#),
                        opcode: "Text".to_string(),
                    },
                    WebSocketMessage {
                        id: Uuid::new_v4(),
                        timestamp: Utc::now(),
                        direction: Direction::ServerToClient,
                        content: text_body("3"),
                        opcode: "Text".to_string(),
                    },
                ],
                closed: true,
            }),
            tags: Vec::new(),
            meta: HashMap::new(),
            resilience_trace: None,
            rule_variables: HashMap::new(),
            matched_rules: Vec::new(),
            close_reason: None,
            connection_id: None,
            parent_flow_id: None,
            protocol_stack: Vec::new(),
        };

        let inspected = inspect_flow(&ws_flow, &InspectBudget::default());
        assert!(inspected.request.is_none());
        assert_eq!(inspected.websocket_messages.len(), 3);

        match &inspected.websocket_messages[0].content {
            InspectedWebSocketContent::SocketIo { packet } => {
                assert_eq!(packet.engine_type, "open");
            }
            other => panic!("expected SocketIo open, got {other:?}"),
        }
        match &inspected.websocket_messages[1].content {
            InspectedWebSocketContent::SocketIo { packet } => {
                assert_eq!(packet.packet_type.as_deref(), Some("event"));
                assert_eq!(packet.namespace.as_deref(), Some("/chat"));
                assert_eq!(packet.ack_id, Some(5));
                assert_eq!(packet.event_name.as_deref(), Some("send"));
            }
            other => panic!("expected SocketIo event, got {other:?}"),
        }
        match &inspected.websocket_messages[2].content {
            InspectedWebSocketContent::SocketIo { packet } => {
                assert_eq!(packet.engine_type, "pong");
            }
            other => panic!("expected SocketIo pong, got {other:?}"),
        }
    }
}
