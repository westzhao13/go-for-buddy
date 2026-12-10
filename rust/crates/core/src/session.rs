//! x-opencode-session derivation. The behavioral contract lives in
//! docs/contracts/session.md; acceptance is the golden fixture suite.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Derive the stable session id for a chat request body.
pub fn session_id_for_body(body: &[u8]) -> String {
    let seed = seed_for_body(body);
    let digest = Sha256::digest(seed.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("ses_{}", &hex[..24])
}

fn seed_for_body(body: &[u8]) -> String {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(map)) => {
            let messages = match map.get("messages") {
                Some(Value::Array(items)) => items.iter().take(2).collect::<Vec<_>>(),
                // Swift product parity: anything that is not an array is empty.
                _ => Vec::new(),
            };
            let dumped = dump_array(&messages);
            let model = map
                .get("model")
                .map(python_str)
                .unwrap_or_else(|| "None".to_string());
            format!("{dumped}{model}")
        }
        // bridge.py parity: non-JSON bodies fall back to raw bytes, ignoring
        // invalid UTF-8 sequences.
        _ => decode_utf8_ignore(&body[..body.len().min(2000)]),
    }
}

fn dump_array(items: &[&Value]) -> String {
    let parts: Vec<String> = items.iter().map(|value| dump_value(value)).collect();
    format!("[{}]", parts.join(", "))
}

fn dump_value(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number_repr(number),
        Value::String(text) => escape_string(text),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(dump_value).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => dump_object(map),
    }
}

fn dump_object(map: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = map.keys().collect();
    // String ordering in Rust is byte-lexicographic, which matches Python's
    // code-point ordering for valid UTF-8.
    keys.sort();
    let parts: Vec<String> = keys
        .iter()
        .map(|key| format!("{}: {}", escape_string(key), dump_value(&map[*key])))
        .collect();
    format!("{{{}}}", parts.join(", "))
}

fn escape_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{09}' => out.push_str("\\t"),
            '\u{0A}' => out.push_str("\\n"),
            '\u{0C}' => out.push_str("\\f"),
            '\u{0D}' => out.push_str("\\r"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32))
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn python_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(flag) => if *flag { "True" } else { "False" }.to_string(),
        Value::Number(number) => number_repr(number),
        Value::String(text) => text.clone(),
        _ => "None".to_string(),
    }
}

fn number_repr(number: &serde_json::Number) -> String {
    if let Some(value) = number.as_i64() {
        return value.to_string();
    }
    if let Some(value) = number.as_u64() {
        return value.to_string();
    }
    number
        .as_f64()
        .map(python_float_repr)
        .unwrap_or_else(|| "None".to_string())
}

fn python_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    // Rust's Debug formatting keeps a ".0" fraction on integral floats and
    // otherwise uses the shortest round-trip representation.
    let mut text = format!("{value:?}");
    if let Some(position) = text.find('e') {
        let after = text[position + 1..].to_string();
        if !after.starts_with('+') && !after.starts_with('-') {
            text.insert(position + 1, '+');
        }
    }
    text
}

fn decode_utf8_ignore(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let length = match bytes[index] {
            0x00..=0x7F => Some(1),
            0xC2..=0xDF => Some(2),
            0xE0..=0xEF => Some(3),
            0xF0..=0xF4 => Some(4),
            _ => None,
        };
        if let Some(length) = length {
            if index + length <= bytes.len() {
                if let Ok(text) = std::str::from_utf8(&bytes[index..index + length]) {
                    out.push_str(text);
                    index += length;
                    continue;
                }
            }
        }
        // Python's "ignore" handler drops the invalid sequence and resyncs
        // at the next byte.
        index += 1;
    }
    out
}
