//! Bounded, zero-dependency read-time decoders for MessagePack and CBOR (roadmap §14).
//!
//! Both decoders convert binary payloads into `serde_json::Value` strictly within explicit nesting
//! depth and item count limits so hostile or corrupted captures fail fast without allocating
//! unbounded memory.

use base64::Engine as _;
use serde_json::{Map, Number, Value};

/// Maximum container nesting depth permitted during decoding.
pub const MAX_DECODE_DEPTH: usize = 32;
/// Maximum total values decoded from a single payload.
pub const MAX_DECODE_ITEMS: usize = 4096;

struct DecodeState<'a> {
    input: &'a [u8],
    pos: usize,
    items: usize,
}

impl<'a> DecodeState<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            pos: 0,
            items: 0,
        }
    }

    fn count_item(&mut self) -> Result<(), String> {
        self.items += 1;
        if self.items > MAX_DECODE_ITEMS {
            return Err(format!("decoded item limit exceeded ({MAX_DECODE_ITEMS})"));
        }
        Ok(())
    }

    fn check_depth(depth: usize) -> Result<(), String> {
        if depth > MAX_DECODE_DEPTH {
            return Err(format!("nesting depth limit exceeded ({MAX_DECODE_DEPTH})"));
        }
        Ok(())
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        let b = *self
            .input
            .get(self.pos)
            .ok_or_else(|| "unexpected end of input".to_string())?;
        self.pos += 1;
        Ok(b)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| "length overflow".to_string())?;
        if end > self.input.len() {
            return Err(format!(
                "unexpected end of input (needed {len} bytes, {} remaining)",
                self.input.len().saturating_sub(self.pos)
            ));
        }
        let slice = &self.input[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u16(&mut self) -> Result<u16, String> {
        let s = self.read_slice(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        let s = self.read_slice(4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, String> {
        let s = self.read_slice(8)?;
        Ok(u64::from_be_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    fn remaining(&self) -> usize {
        self.input.len().saturating_sub(self.pos)
    }
}

fn float_to_json(v: f64) -> Value {
    if let Some(num) = Number::from_f64(v) {
        Value::Number(num)
    } else if v.is_nan() {
        Value::String("NaN".to_string())
    } else if v.is_sign_positive() {
        Value::String("Infinity".to_string())
    } else {
        Value::String("-Infinity".to_string())
    }
}

fn binary_to_json(bytes: &[u8]) -> Value {
    let mut map = Map::new();
    map.insert(
        "$binary".to_string(),
        Value::String(base64::engine::general_purpose::STANDARD.encode(bytes)),
    );
    map.insert(
        "bytes".to_string(),
        Value::Number((bytes.len() as u64).into()),
    );
    Value::Object(map)
}

fn key_to_string(key: Value) -> String {
    match key {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// MessagePack decoder (https://msgpack.org/index.html)
// ---------------------------------------------------------------------------

/// Decode a single MessagePack value into JSON.
pub fn decode_msgpack(bytes: &[u8]) -> Result<Value, String> {
    if bytes.is_empty() {
        return Err("empty MessagePack payload".to_string());
    }
    let mut state = DecodeState::new(bytes);
    let value = decode_msgpack_value(&mut state, 0)?;
    if state.remaining() != 0 {
        return Err(format!(
            "unexpected trailing bytes in MessagePack payload ({} bytes)",
            state.remaining()
        ));
    }
    Ok(value)
}

fn decode_msgpack_value(state: &mut DecodeState<'_>, depth: usize) -> Result<Value, String> {
    DecodeState::check_depth(depth)?;
    state.count_item()?;
    let marker = state.read_u8()?;

    match marker {
        // positive fixint 0x00..=0x7f
        0x00..=0x7f => Ok(Value::Number((marker as u64).into())),
        // fixmap 0x80..=0x8f
        0x80..=0x8f => decode_msgpack_map(state, (marker & 0x0f) as usize, depth + 1),
        // fixarray 0x90..=0x9f
        0x90..=0x9f => decode_msgpack_array(state, (marker & 0x0f) as usize, depth + 1),
        // fixstr 0xa0..=0xbf
        0xa0..=0xbf => decode_msgpack_str(state, (marker & 0x1f) as usize),
        // nil
        0xc0 => Ok(Value::Null),
        // unused
        0xc1 => Err("invalid MessagePack marker 0xc1".to_string()),
        // bool
        0xc2 => Ok(Value::Bool(false)),
        0xc3 => Ok(Value::Bool(true)),
        // bin 8/16/32
        0xc4 => {
            let len = state.read_u8()? as usize;
            Ok(binary_to_json(state.read_slice(len)?))
        }
        0xc5 => {
            let len = state.read_u16()? as usize;
            Ok(binary_to_json(state.read_slice(len)?))
        }
        0xc6 => {
            let len = state.read_u32()? as usize;
            Ok(binary_to_json(state.read_slice(len)?))
        }
        // ext 8/16/32
        0xc7 => {
            let len = state.read_u8()? as usize;
            decode_msgpack_ext(state, len)
        }
        0xc8 => {
            let len = state.read_u16()? as usize;
            decode_msgpack_ext(state, len)
        }
        0xc9 => {
            let len = state.read_u32()? as usize;
            decode_msgpack_ext(state, len)
        }
        // float 32 / 64
        0xca => {
            let bits = state.read_u32()?;
            Ok(float_to_json(f32::from_bits(bits) as f64))
        }
        0xcb => {
            let bits = state.read_u64()?;
            Ok(float_to_json(f64::from_bits(bits)))
        }
        // uint 8/16/32/64
        0xcc => Ok(Value::Number((state.read_u8()? as u64).into())),
        0xcd => Ok(Value::Number((state.read_u16()? as u64).into())),
        0xce => Ok(Value::Number((state.read_u32()? as u64).into())),
        0xcf => Ok(Value::Number(state.read_u64()?.into())),
        // int 8/16/32/64
        0xd0 => Ok(Value::Number(((state.read_u8()? as i8) as i64).into())),
        0xd1 => Ok(Value::Number(((state.read_u16()? as i16) as i64).into())),
        0xd2 => Ok(Value::Number(((state.read_u32()? as i32) as i64).into())),
        0xd3 => Ok(Value::Number((state.read_u64()? as i64).into())),
        // fixext 1/2/4/8/16
        0xd4 => decode_msgpack_ext(state, 1),
        0xd5 => decode_msgpack_ext(state, 2),
        0xd6 => decode_msgpack_ext(state, 4),
        0xd7 => decode_msgpack_ext(state, 8),
        0xd8 => decode_msgpack_ext(state, 16),
        // str 8/16/32
        0xd9 => {
            let len = state.read_u8()? as usize;
            decode_msgpack_str(state, len)
        }
        0xda => {
            let len = state.read_u16()? as usize;
            decode_msgpack_str(state, len)
        }
        0xdb => {
            let len = state.read_u32()? as usize;
            decode_msgpack_str(state, len)
        }
        // array 16/32
        0xdc => {
            let len = state.read_u16()? as usize;
            decode_msgpack_array(state, len, depth + 1)
        }
        0xdd => {
            let len = state.read_u32()? as usize;
            decode_msgpack_array(state, len, depth + 1)
        }
        // map 16/32
        0xde => {
            let len = state.read_u16()? as usize;
            decode_msgpack_map(state, len, depth + 1)
        }
        0xdf => {
            let len = state.read_u32()? as usize;
            decode_msgpack_map(state, len, depth + 1)
        }
        // negative fixint 0xe0..=0xff
        0xe0..=0xff => Ok(Value::Number(((marker as i8) as i64).into())),
    }
}

fn decode_msgpack_str(state: &mut DecodeState<'_>, len: usize) -> Result<Value, String> {
    let bytes = state.read_slice(len)?;
    let text = std::str::from_utf8(bytes)
        .map_err(|e| format!("invalid UTF-8 in MessagePack string: {e}"))?;
    Ok(Value::String(text.to_string()))
}

fn decode_msgpack_array(
    state: &mut DecodeState<'_>,
    len: usize,
    depth: usize,
) -> Result<Value, String> {
    if len > MAX_DECODE_ITEMS {
        return Err(format!("MessagePack array length {len} exceeds item limit"));
    }
    let mut out = Vec::with_capacity(len.min(64));
    for _ in 0..len {
        out.push(decode_msgpack_value(state, depth)?);
    }
    Ok(Value::Array(out))
}

fn decode_msgpack_map(
    state: &mut DecodeState<'_>,
    len: usize,
    depth: usize,
) -> Result<Value, String> {
    if len > MAX_DECODE_ITEMS {
        return Err(format!("MessagePack map length {len} exceeds item limit"));
    }
    let mut out = Map::with_capacity(len.min(64));
    for _ in 0..len {
        let key = key_to_string(decode_msgpack_value(state, depth)?);
        let val = decode_msgpack_value(state, depth)?;
        out.insert(key, val);
    }
    Ok(Value::Object(out))
}

fn decode_msgpack_ext(state: &mut DecodeState<'_>, len: usize) -> Result<Value, String> {
    let ext_type = state.read_u8()? as i8;
    let payload = state.read_slice(len)?;
    if ext_type == -1 {
        // MessagePack timestamp extension (4, 8, or 12 bytes).
        if payload.len() == 4 {
            let secs = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as i64;
            if let Some(dt) = chrono::DateTime::from_timestamp(secs, 0) {
                return Ok(Value::String(dt.to_rfc3339()));
            }
        } else if payload.len() == 8 {
            let raw = u64::from_be_bytes([
                payload[0], payload[1], payload[2], payload[3], payload[4], payload[5], payload[6],
                payload[7],
            ]);
            let nanos = (raw >> 34) as u32;
            let secs = (raw & 0x0000_0003_ffff_ffff) as i64;
            if let Some(dt) = chrono::DateTime::from_timestamp(secs, nanos) {
                return Ok(Value::String(dt.to_rfc3339()));
            }
        } else if payload.len() == 12 {
            let nanos = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            let secs = i64::from_be_bytes([
                payload[4],
                payload[5],
                payload[6],
                payload[7],
                payload[8],
                payload[9],
                payload[10],
                payload[11],
            ]);
            if let Some(dt) = chrono::DateTime::from_timestamp(secs, nanos) {
                return Ok(Value::String(dt.to_rfc3339()));
            }
        }
    }
    let mut map = Map::new();
    map.insert("$ext".to_string(), Value::Number((ext_type as i64).into()));
    map.insert(
        "base64".to_string(),
        Value::String(base64::engine::general_purpose::STANDARD.encode(payload)),
    );
    map.insert(
        "bytes".to_string(),
        Value::Number((payload.len() as u64).into()),
    );
    Ok(Value::Object(map))
}

// ---------------------------------------------------------------------------
// CBOR decoder (RFC 8949)
// ---------------------------------------------------------------------------

/// Decode a single CBOR data item into JSON.
pub fn decode_cbor(bytes: &[u8]) -> Result<Value, String> {
    if bytes.is_empty() {
        return Err("empty CBOR payload".to_string());
    }
    let mut state = DecodeState::new(bytes);
    let value = decode_cbor_value(&mut state, 0)?;
    if state.remaining() != 0 {
        return Err(format!(
            "unexpected trailing bytes in CBOR payload ({} bytes)",
            state.remaining()
        ));
    }
    Ok(value)
}

fn read_cbor_uint_arg(state: &mut DecodeState<'_>, addl: u8) -> Result<u64, String> {
    match addl {
        0..=23 => Ok(addl as u64),
        24 => Ok(state.read_u8()? as u64),
        25 => Ok(state.read_u16()? as u64),
        26 => Ok(state.read_u32()? as u64),
        27 => state.read_u64(),
        _ => Err(format!("invalid CBOR additional info {addl}")),
    }
}

fn decode_cbor_value(state: &mut DecodeState<'_>, depth: usize) -> Result<Value, String> {
    DecodeState::check_depth(depth)?;
    state.count_item()?;
    let initial = state.read_u8()?;
    let major = initial >> 5;
    let addl = initial & 0x1f;

    match major {
        // Major 0: unsigned integer
        0 => Ok(Value::Number(read_cbor_uint_arg(state, addl)?.into())),
        // Major 1: negative integer (-1 - n)
        1 => {
            let n = read_cbor_uint_arg(state, addl)?;
            let neg = -1i128 - (n as i128);
            if let Ok(i) = i64::try_from(neg) {
                Ok(Value::Number(i.into()))
            } else {
                Ok(Value::String(neg.to_string()))
            }
        }
        // Major 2: byte string
        2 => {
            if addl == 31 {
                let mut combined = Vec::new();
                loop {
                    let b = *state
                        .input
                        .get(state.pos)
                        .ok_or_else(|| "unterminated indefinite CBOR byte string".to_string())?;
                    if b == 0xff {
                        state.pos += 1;
                        break;
                    }
                    let chunk_initial = state.read_u8()?;
                    if (chunk_initial >> 5) != 2 || (chunk_initial & 0x1f) == 31 {
                        return Err("invalid chunk inside indefinite CBOR byte string".to_string());
                    }
                    let len = read_cbor_uint_arg(state, chunk_initial & 0x1f)? as usize;
                    combined.extend_from_slice(state.read_slice(len)?);
                }
                Ok(binary_to_json(&combined))
            } else {
                let len = read_cbor_uint_arg(state, addl)? as usize;
                Ok(binary_to_json(state.read_slice(len)?))
            }
        }
        // Major 3: UTF-8 text string
        3 => {
            if addl == 31 {
                let mut combined = String::new();
                loop {
                    let b = *state
                        .input
                        .get(state.pos)
                        .ok_or_else(|| "unterminated indefinite CBOR text string".to_string())?;
                    if b == 0xff {
                        state.pos += 1;
                        break;
                    }
                    let chunk_initial = state.read_u8()?;
                    if (chunk_initial >> 5) != 3 || (chunk_initial & 0x1f) == 31 {
                        return Err("invalid chunk inside indefinite CBOR text string".to_string());
                    }
                    let len = read_cbor_uint_arg(state, chunk_initial & 0x1f)? as usize;
                    let slice = state.read_slice(len)?;
                    let part = std::str::from_utf8(slice)
                        .map_err(|e| format!("invalid UTF-8 in CBOR text string: {e}"))?;
                    combined.push_str(part);
                }
                Ok(Value::String(combined))
            } else {
                let len = read_cbor_uint_arg(state, addl)? as usize;
                let slice = state.read_slice(len)?;
                let text = std::str::from_utf8(slice)
                    .map_err(|e| format!("invalid UTF-8 in CBOR text string: {e}"))?;
                Ok(Value::String(text.to_string()))
            }
        }
        // Major 4: array
        4 => {
            if addl == 31 {
                let mut out = Vec::new();
                loop {
                    let b = *state
                        .input
                        .get(state.pos)
                        .ok_or_else(|| "unterminated indefinite CBOR array".to_string())?;
                    if b == 0xff {
                        state.pos += 1;
                        break;
                    }
                    out.push(decode_cbor_value(state, depth + 1)?);
                }
                Ok(Value::Array(out))
            } else {
                let len = read_cbor_uint_arg(state, addl)? as usize;
                if len > MAX_DECODE_ITEMS {
                    return Err(format!("CBOR array length {len} exceeds item limit"));
                }
                let mut out = Vec::with_capacity(len.min(64));
                for _ in 0..len {
                    out.push(decode_cbor_value(state, depth + 1)?);
                }
                Ok(Value::Array(out))
            }
        }
        // Major 5: map
        5 => {
            if addl == 31 {
                let mut out = Map::new();
                loop {
                    let b = *state
                        .input
                        .get(state.pos)
                        .ok_or_else(|| "unterminated indefinite CBOR map".to_string())?;
                    if b == 0xff {
                        state.pos += 1;
                        break;
                    }
                    let key = key_to_string(decode_cbor_value(state, depth + 1)?);
                    let val = decode_cbor_value(state, depth + 1)?;
                    out.insert(key, val);
                }
                Ok(Value::Object(out))
            } else {
                let len = read_cbor_uint_arg(state, addl)? as usize;
                if len > MAX_DECODE_ITEMS {
                    return Err(format!("CBOR map length {len} exceeds item limit"));
                }
                let mut out = Map::with_capacity(len.min(64));
                for _ in 0..len {
                    let key = key_to_string(decode_cbor_value(state, depth + 1)?);
                    let val = decode_cbor_value(state, depth + 1)?;
                    out.insert(key, val);
                }
                Ok(Value::Object(out))
            }
        }
        // Major 6: semantic tag
        6 => {
            let tag = read_cbor_uint_arg(state, addl)?;
            let inner = decode_cbor_value(state, depth + 1)?;
            let mut map = Map::new();
            map.insert("$tag".to_string(), Value::Number(tag.into()));
            map.insert("value".to_string(), inner);
            Ok(Value::Object(map))
        }
        // Major 7: simple values & floating point
        7 => match addl {
            20 => Ok(Value::Bool(false)),
            21 => Ok(Value::Bool(true)),
            22 | 23 => Ok(Value::Null),
            24 => {
                let simple = state.read_u8()?;
                Ok(Value::String(format!("simple({simple})")))
            }
            25 => {
                let half = state.read_u16()?;
                Ok(float_to_json(decode_f16(half)))
            }
            26 => {
                let bits = state.read_u32()?;
                Ok(float_to_json(f32::from_bits(bits) as f64))
            }
            27 => {
                let bits = state.read_u64()?;
                Ok(float_to_json(f64::from_bits(bits)))
            }
            31 => Err("unexpected CBOR break stop code".to_string()),
            other => Ok(Value::String(format!("simple({other})"))),
        },
        _ => unreachable!("3-bit major type"),
    }
}

/// IEEE 754 binary16 -> f64 (RFC 8949 Appendix D).
fn decode_f16(half: u16) -> f64 {
    let sign = if (half & 0x8000) != 0 { -1.0 } else { 1.0 };
    let exp = ((half >> 10) & 0x1f) as i32;
    let mant = (half & 0x03ff) as u32;
    if exp == 0 {
        sign * (mant as f64) * 2f64.powi(-24)
    } else if exp == 31 {
        if mant == 0 {
            sign * f64::INFINITY
        } else {
            f64::NAN
        }
    } else {
        sign * ((mant + 1024) as f64) * 2f64.powi(exp - 25)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_msgpack_map_with_scalars_arrays_and_binary() {
        // { "ok": true, "n": -5, "arr": [1, "hi"], "bin": b"\xde\xad" }
        let bytes: Vec<u8> = vec![
            0x84, // fixmap(4)
            0xa2, b'o', b'k', 0xc3, // "ok": true
            0xa1, b'n', 0xfb, // "n": -5
            0xa3, b'a', b'r', b'r', 0x92, 0x01, 0xa2, b'h', b'i', // "arr": [1, "hi"]
            0xa3, b'b', b'i', b'n', 0xc4, 0x02, 0xde, 0xad, // "bin": bin8(2)
        ];
        let val = decode_msgpack(&bytes).expect("valid msgpack");
        assert_eq!(val["ok"], json!(true));
        assert_eq!(val["n"], json!(-5));
        assert_eq!(val["arr"], json!([1, "hi"]));
        assert_eq!(val["bin"]["bytes"], json!(2));
        assert_eq!(val["bin"]["$binary"], json!("3q0="));
    }

    #[test]
    fn decodes_cbor_definite_indefinite_tags_and_f16() {
        // Map(3): { "a": 1, "neg": -10, "half": 1.5 (f16 0x3e00) }
        let bytes: Vec<u8> = vec![
            0xa3, // map(3)
            0x61, b'a', 0x01, // "a": 1
            0x63, b'n', b'e', b'g', 0x29, // "neg": -10 (-1 - 9)
            0x64, b'h', b'a', b'l', b'f', 0xf9, 0x3e, 0x00, // "half": 1.5
        ];
        let val = decode_cbor(&bytes).expect("valid cbor");
        assert_eq!(val["a"], json!(1));
        assert_eq!(val["neg"], json!(-10));
        assert_eq!(val["half"], json!(1.5));

        // Indefinite array [_ true, null, tag(0, "2026-01-01T00:00:00Z") ]
        let mut indef = vec![0x9f, 0xf5, 0xf6, 0xc0, 0x74];
        indef.extend_from_slice(b"2026-01-01T00:00:00Z");
        indef.push(0xff);
        let arr = decode_cbor(&indef).expect("valid indefinite cbor");
        assert_eq!(
            arr,
            json!([true, null, { "$tag": 0, "value": "2026-01-01T00:00:00Z" }])
        );
    }

    #[test]
    fn rejects_excessive_depth_and_trailing_bytes() {
        // 40 nested 1-element MessagePack arrays (exceeds MAX_DECODE_DEPTH = 32)
        let mut deep = vec![0x91; 40];
        deep.push(0x00);
        let err = decode_msgpack(&deep).expect_err("deep nesting must fail");
        assert!(err.contains("depth"), "got {err}");

        // Valid nil followed by trailing byte
        let err = decode_msgpack(&[0xc0, 0x01]).expect_err("trailing byte must fail");
        assert!(err.contains("trailing"), "got {err}");

        // Deep CBOR arrays
        let mut deep_cbor = vec![0x81; 40];
        deep_cbor.push(0x00);
        let err = decode_cbor(&deep_cbor).expect_err("deep CBOR must fail");
        assert!(err.contains("depth"), "got {err}");
    }
}
