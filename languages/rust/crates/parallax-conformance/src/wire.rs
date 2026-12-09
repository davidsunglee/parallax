//! Canonical Wire literals: a case's authored scalar read as the managed
//! value its declaration names, and an observed value written back in the
//! spelling `m-wire` gives it.

use std::fmt::Write;

use parallax::{NeutralType, Value};
use parallax_yaml_json::{Integer, JsonValue};

/// The managed value the canonical literal `literal` spells for a member
/// declared `declared`, or `None` where it spells none.
pub(crate) fn value(declared: NeutralType, literal: &JsonValue) -> Option<Value> {
    match (declared, literal) {
        (_, JsonValue::Null) => Some(Value::Null),
        (NeutralType::Boolean, JsonValue::Bool(boolean)) => Some(Value::Boolean(*boolean)),
        (NeutralType::Int32, JsonValue::Integer(integer)) => integer
            .as_i64()
            .and_then(|integer| i32::try_from(integer).ok())
            .map(Value::Int32),
        (NeutralType::Int64, JsonValue::Integer(integer)) => integer.as_i64().map(Value::Int64),
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a float32 literal is the float32 it spells, which the narrowing recovers"
        )]
        (NeutralType::Float32, JsonValue::Float(float)) => Some(Value::Float32(*float as f32)),
        (NeutralType::Float64, JsonValue::Float(float)) => Some(Value::Float64(*float)),
        (NeutralType::String, JsonValue::String(text)) => Some(Value::String(text.clone())),
        (NeutralType::Numeric(_), JsonValue::String(text)) => text.parse().ok().map(Value::Numeric),
        (NeutralType::Bytes, JsonValue::String(text)) => bytes(text).map(Value::Bytes),
        (NeutralType::Date, JsonValue::String(text)) => text.parse().ok().map(Value::Date),
        (NeutralType::Time, JsonValue::String(text)) => text.parse().ok().map(Value::Time),
        (NeutralType::Timestamp, JsonValue::String(text)) => {
            text.parse().ok().map(Value::Timestamp)
        }
        (NeutralType::Uuid, JsonValue::String(text)) => text.parse().ok().map(Value::Uuid),
        _ => None,
    }
}

/// The canonical literal of `value`.
pub(crate) fn literal(value: &Value) -> JsonValue {
    match value {
        Value::Null => JsonValue::Null,
        Value::Boolean(boolean) => JsonValue::Bool(*boolean),
        Value::Int32(integer) => JsonValue::Integer(Integer::from(i64::from(*integer))),
        Value::Int64(integer) => JsonValue::Integer(Integer::from(*integer)),
        // The shortest binary32 round trip, not the binary32's exact widening.
        Value::Float32(float) => {
            JsonValue::Float(float.to_string().parse().unwrap_or(f64::from(*float)))
        }
        Value::Float64(float) => JsonValue::Float(*float),
        Value::String(text) => JsonValue::String(text.clone()),
        Value::Numeric(numeric) => JsonValue::String(numeric.to_string()),
        Value::Bytes(bytes) => JsonValue::String(hex(bytes)),
        Value::Date(date) => JsonValue::String(date.to_string()),
        Value::Time(time) => JsonValue::String(time.to_string()),
        Value::Timestamp(timestamp) => JsonValue::String(timestamp.to_string()),
        Value::Uuid(uuid) => JsonValue::String(uuid.to_string()),
    }
}

/// The literal of a value the server spelled as `text` in a cell declared
/// `declared`, read back over the control connection through
/// [`stored_text`].
pub(crate) fn stored(declared: NeutralType, text: Option<&str>) -> Option<JsonValue> {
    let Some(text) = text else {
        return Some(JsonValue::Null);
    };
    match declared {
        NeutralType::Boolean => match text {
            "t" => Some(JsonValue::Bool(true)),
            "f" => Some(JsonValue::Bool(false)),
            _ => None,
        },
        NeutralType::Int32 | NeutralType::Int64 => text
            .parse::<i64>()
            .ok()
            .map(|integer| JsonValue::Integer(Integer::from(integer))),
        NeutralType::Float32 => text
            .parse()
            .ok()
            .map(|float| literal(&Value::Float32(float))),
        NeutralType::Float64 => text
            .parse()
            .ok()
            .map(|float| literal(&Value::Float64(float))),
        NeutralType::Bytes => text
            .strip_prefix("\\x")
            .map(|hex| JsonValue::String(hex.to_owned())),
        _ => value(declared, &JsonValue::String(text.to_owned())).map(|value| literal(&value)),
    }
}

/// The SQL selecting `column`, declared `declared`, as text [`stored`]
/// reads: an instant in UTC and a time of day with six fractional digits,
/// since the server's own spelling of either follows its session.
pub(crate) fn stored_text(declared: NeutralType, column: &str) -> String {
    match declared {
        NeutralType::Timestamp => {
            format!("to_char({column} at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')")
        }
        NeutralType::Time => format!("to_char({column}::interval, 'HH24:MI:SS.US')"),
        _ => column.to_owned(),
    }
}

/// Bytes as `m-wire` spells them: two lowercase hexadecimal digits each.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

fn bytes(text: &str) -> Option<Vec<u8>> {
    text.len()
        .is_multiple_of(2)
        .then(|| {
            (0..text.len())
                .step_by(2)
                .map(|start| u8::from_str_radix(text.get(start..start + 2)?, 16).ok())
                .collect()
        })
        .flatten()
}
