//! A case's authored literals and the values read back over the control
//! connection, each through core's one Wire codec.

use parallax::{AttributeMetadata, EntityMetadata, NeutralType, ScalarInput, Value};
use parallax_core::{Literal, TemporalBound};
use parallax_yaml_json::{Integer, JsonValue, to_value};

use crate::corpus::Unassembled;

/// The canonical literal of `value`, through its one `Serialize`.
#[expect(
    clippy::expect_used,
    reason = "a managed value serializes to a scalar, which every tree holds"
)]
pub(crate) fn literal(value: &Value) -> JsonValue {
    to_value(value).expect("a managed value serializes to a scalar")
}

/// The literal of `value` as a field declared `declared` admits it. One of
/// another carrier is refused, since the two can share a literal.
pub(crate) fn carried(declared: NeutralType, value: &Value) -> Result<JsonValue, Unassembled> {
    ScalarInput::Value(value.clone())
        .admitted_as(declared)
        .map(|admitted| literal(&admitted))
        .map_err(|refusal| format!("{value:?} is no value of {declared:?}: {refusal}"))
}

/// An axis endpoint as a case spells it: an instant's literal, or `infinity`.
#[expect(
    clippy::expect_used,
    reason = "an axis endpoint serializes to a string, which every tree holds"
)]
pub(crate) fn bound(bound: TemporalBound) -> JsonValue {
    to_value(&bound).expect("an axis endpoint serializes to a scalar")
}

/// How a case spells an open axis end.
const INFINITY: &str = "infinity";

/// One cell of a row a case states or a store holds: an ordinary value, an
/// axis end, which may be open and so is no ordinary value, or the raw
/// stored data of a value object, a collection or a shared document.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Cell {
    Value(Value),
    End(TemporalBound),
    Document(JsonValue),
}

impl From<Value> for Cell {
    fn from(value: Value) -> Self {
        Self::Value(value)
    }
}

impl Cell {
    /// The cell as a case spells it.
    pub(crate) fn literal(&self) -> JsonValue {
        match self {
            Self::Value(value) => literal(value),
            Self::End(end) => bound(*end),
            Self::Document(document) => document.clone(),
        }
    }
}

/// The cell the authored literal `literal` spells for `attribute` of
/// `entity`: an axis end for an end of one of its As-Of Axes, a null for
/// every field, or `None` where it spells none.
pub(crate) fn cell(
    entity: EntityMetadata<'_>,
    attribute: AttributeMetadata<'_>,
    literal: &JsonValue,
) -> Option<Cell> {
    match literal {
        JsonValue::Null => Some(Cell::Value(Value::Null)),
        literal if entity.ends_as_of_axis(attribute) => end(literal).map(Cell::End),
        literal => value(attribute.neutral_type(), literal).map(Cell::Value),
    }
}

/// The axis end the authored literal `literal` spells: an instant, or
/// `infinity`.
pub(crate) fn end(literal: &JsonValue) -> Option<TemporalBound> {
    match literal {
        JsonValue::String(text) if text == INFINITY => Some(TemporalBound::Infinity),
        literal => match value(NeutralType::Timestamp, literal)? {
            Value::Timestamp(instant) => Some(TemporalBound::At(instant)),
            _ => None,
        },
    }
}

/// The managed value the authored literal `literal` spells for a field
/// declared `declared`, a null for every field, or `None` where it spells
/// none.
pub(crate) fn value(declared: NeutralType, literal: &JsonValue) -> Option<Value> {
    match literal {
        JsonValue::Null => Some(Value::Null),
        literal => parallax_yaml_json::from_value::<Literal>(literal)
            .ok()?
            .decode(declared)
            .ok(),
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
        NeutralType::Timestamp if text == INFINITY => Some(JsonValue::String(text.to_owned())),
        _ => Literal::String(text.to_owned())
            .decode(declared)
            .ok()
            .map(|value| literal(&value)),
    }
}

/// The SQL selecting `column`, declared `declared`, as text [`stored`]
/// reads: an instant in UTC, or `infinity` for an open one, and a time of
/// day with six fractional digits, since the server's own spelling of
/// either follows its session.
pub(crate) fn stored_text(declared: NeutralType, column: &str) -> String {
    match declared {
        NeutralType::Timestamp => format!(
            "case when {column} = 'infinity' then '{INFINITY}' \
             else to_char({column} at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') end"
        ),
        NeutralType::Time => format!("to_char({column}::interval, 'HH24:MI:SS.US')"),
        _ => column.to_owned(),
    }
}

#[cfg(test)]
mod tests;
