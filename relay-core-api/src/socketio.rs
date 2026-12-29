//! Engine.IO v3/v4 and Socket.IO v4/v5 WebSocket frame decoder (roadmap §7.1 / §14).
//!
//! Runs strictly at read-time during flow inspection; never touches the forwarding hot path.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Decoded Engine.IO / Socket.IO packet carried inside a WebSocket text frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SocketIoPacket {
    /// Engine.IO packet type (`open`, `close`, `ping`, `pong`, `message`, `upgrade`, `noop`).
    pub engine_type: String,
    /// Socket.IO packet type when `engine_type == "message"`
    /// (`connect`, `disconnect`, `event`, `ack`, `connect_error`, `binary_event`, `binary_ack`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packet_type: Option<String>,
    /// Socket.IO namespace (defaults to `"/"` when omitted on the wire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// Optional acknowledgement ID attached to `event`/`ack`/`binary_event`/`binary_ack`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ack_id: Option<u64>,
    /// Number of binary attachments declared by `binary_event` or `binary_ack`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<usize>,
    /// Event name (first string element of the JSON array payload) for `event`/`binary_event`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_name: Option<String>,
    /// Decoded JSON payload or probe string, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Heuristic: does this WebSocket handshake URL look like a Socket.IO / Engine.IO endpoint?
pub fn looks_like_socketio_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("/socket.io") || lower.contains("eio=") || lower.contains("transport=websocket")
}

/// Attempt to decode a WebSocket text frame as an Engine.IO / Socket.IO packet.
///
/// When `is_socketio_hint` is `false`, bare single-digit control frames (`"1"`, `"2"`, `"3"`,
/// `"5"`, `"6"`) are ignored to avoid false positives on plain-text WebSockets, while unambiguous
/// Engine.IO `open` (`0{"sid":...}`) and Socket.IO `4<type>...` frames are still recognized.
pub fn parse_socketio_frame(text: &str, is_socketio_hint: bool) -> Option<SocketIoPacket> {
    let first = text.as_bytes().first().copied()?;
    let rest = &text[1..];

    match first {
        b'0' => {
            // Engine.IO open packet carries a JSON object (e.g. `0{"sid":"...","upgrades":[...]}`).
            let value: Value = serde_json::from_str(rest).ok()?;
            let obj = value.as_object()?;
            if !is_socketio_hint && !obj.contains_key("sid") {
                return None;
            }
            Some(SocketIoPacket {
                engine_type: "open".to_string(),
                packet_type: None,
                namespace: None,
                ack_id: None,
                attachments: None,
                event_name: None,
                data: Some(value),
            })
        }
        b'1' if rest.is_empty() && is_socketio_hint => Some(simple_engine_packet("close", None)),
        b'2' if (rest.is_empty() || rest == "probe") && is_socketio_hint => {
            let data = (!rest.is_empty()).then(|| Value::String(rest.to_string()));
            Some(simple_engine_packet("ping", data))
        }
        b'3' if (rest.is_empty() || rest == "probe") && is_socketio_hint => {
            let data = (!rest.is_empty()).then(|| Value::String(rest.to_string()));
            Some(simple_engine_packet("pong", data))
        }
        b'5' if rest.is_empty() && is_socketio_hint => Some(simple_engine_packet("upgrade", None)),
        b'6' if rest.is_empty() && is_socketio_hint => Some(simple_engine_packet("noop", None)),
        b'4' => parse_socketio_subpacket(rest, is_socketio_hint),
        _ => None,
    }
}

fn simple_engine_packet(engine_type: &str, data: Option<Value>) -> SocketIoPacket {
    SocketIoPacket {
        engine_type: engine_type.to_string(),
        packet_type: None,
        namespace: None,
        ack_id: None,
        attachments: None,
        event_name: None,
        data,
    }
}

fn parse_socketio_subpacket(sio: &str, is_socketio_hint: bool) -> Option<SocketIoPacket> {
    let sio_type_byte = sio.as_bytes().first().copied()?;
    let packet_type = match sio_type_byte {
        b'0' => "connect",
        b'1' => "disconnect",
        b'2' => "event",
        b'3' => "ack",
        b'4' => "connect_error",
        b'5' => "binary_event",
        b'6' => "binary_ack",
        _ => return None,
    };

    let mut rest = &sio[1..];

    // 1. Optional binary attachment count (`<n>-`) for binary_event / binary_ack.
    let attachments = if matches!(sio_type_byte, b'5' | b'6') {
        let dash = rest.find('-')?;
        let count_str = &rest[..dash];
        if count_str.is_empty() || !count_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let count = count_str.parse::<usize>().ok()?;
        rest = &rest[dash + 1..];
        Some(count)
    } else {
        None
    };

    // 2. Optional namespace (`/ns,` or trailing `/ns`).
    let mut explicit_namespace = false;
    let namespace = if rest.starts_with('/') {
        explicit_namespace = true;
        if let Some(comma) = rest.find(',') {
            let ns = &rest[..comma];
            rest = &rest[comma + 1..];
            ns.to_string()
        } else {
            let ns = rest.to_string();
            rest = "";
            ns
        }
    } else {
        "/".to_string()
    };

    // 3. Optional ack id (leading ASCII digits before payload or end).
    let digit_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    let ack_id = if digit_len > 0 {
        let id = rest[..digit_len].parse::<u64>().ok()?;
        rest = &rest[digit_len..];
        Some(id)
    } else {
        None
    };

    // 4. Optional JSON payload.
    let data = if rest.is_empty() {
        // Without a Socket.IO URL hint, reject bare `"40"`, `"41"`, `"42"` unless namespace or
        // binary attachment prefix was explicitly present.
        if !is_socketio_hint && !explicit_namespace && attachments.is_none() {
            return None;
        }
        None
    } else {
        let parsed: Value = serde_json::from_str(rest).ok()?;
        // Validate structural expectations so arbitrary `"42..."` numbers/strings don't match.
        match sio_type_byte {
            b'2' | b'3' | b'5' | b'6' if !parsed.is_array() => return None,
            b'0' | b'4' if !parsed.is_object() => return None,
            _ => Some(parsed),
        }
    };

    let event_name = if matches!(sio_type_byte, b'2' | b'5') {
        data.as_ref()
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        None
    };

    Some(SocketIoPacket {
        engine_type: "message".to_string(),
        packet_type: Some(packet_type.to_string()),
        namespace: Some(namespace),
        ack_id,
        attachments,
        event_name,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_engine_io_open_ping_pong() {
        let open = parse_socketio_frame(
            r#"0{"sid":"abc123","upgrades":[],"pingInterval":25000}"#,
            false,
        )
        .expect("open packet");
        assert_eq!(open.engine_type, "open");
        assert_eq!(open.data.unwrap()["sid"], "abc123");

        let ping = parse_socketio_frame("2probe", true).expect("ping probe");
        assert_eq!(ping.engine_type, "ping");
        assert_eq!(ping.data, Some(Value::String("probe".to_string())));

        let pong = parse_socketio_frame("3", true).expect("pong");
        assert_eq!(pong.engine_type, "pong");
        assert_eq!(pong.data, None);

        // Without Socket.IO hint, bare `"2"` is NOT misclassified.
        assert!(parse_socketio_frame("2", false).is_none());
    }

    #[test]
    fn parses_socketio_event_with_namespace_and_ack() {
        let pkt = parse_socketio_frame(r#"42/chat,17["message",{"text":"hello"}]"#, false)
            .expect("event packet");
        assert_eq!(pkt.engine_type, "message");
        assert_eq!(pkt.packet_type.as_deref(), Some("event"));
        assert_eq!(pkt.namespace.as_deref(), Some("/chat"));
        assert_eq!(pkt.ack_id, Some(17));
        assert_eq!(pkt.event_name.as_deref(), Some("message"));
        assert_eq!(pkt.data.unwrap()[1]["text"], "hello");
    }

    #[test]
    fn parses_socketio_binary_event_and_connect() {
        let bin = parse_socketio_frame(
            r#"452-/files,9["upload",{"_placeholder":true,"num":0}]"#,
            false,
        )
        .expect("binary event");
        assert_eq!(bin.packet_type.as_deref(), Some("binary_event"));
        assert_eq!(bin.attachments, Some(2));
        assert_eq!(bin.namespace.as_deref(), Some("/files"));
        assert_eq!(bin.ack_id, Some(9));
        assert_eq!(bin.event_name.as_deref(), Some("upload"));

        let conn = parse_socketio_frame(r#"40{"sid":"sio-1"}"#, false).expect("connect");
        assert_eq!(conn.packet_type.as_deref(), Some("connect"));
        assert_eq!(conn.namespace.as_deref(), Some("/"));
        assert_eq!(conn.data.unwrap()["sid"], "sio-1");
    }

    #[test]
    fn rejects_non_socketio_text() {
        assert!(parse_socketio_frame("42", false).is_none());
        assert!(parse_socketio_frame("42 not json", true).is_none());
        assert!(parse_socketio_frame(r#"{"hello":"world"}"#, true).is_none());
        assert!(parse_socketio_frame("42{\"not\":\"array\"}", true).is_none());
    }
}
