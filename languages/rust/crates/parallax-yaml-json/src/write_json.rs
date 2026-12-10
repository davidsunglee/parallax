use std::error::Error;
use std::fmt;

use serde::ser::{self, Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::value::RawValue;

use crate::{Float, Integer, JsonValue};

/// Writes a value as JSON, two spaces to a level, in the order given, with
/// non-ASCII characters written as themselves.
///
/// # Errors
///
/// [`JsonWriteError`] when the value holds an infinite or NaN float, or one
/// written beyond `f64`, which JSON cannot represent.
pub fn to_json(value: &JsonValue) -> Result<String, JsonWriteError> {
    serde_json::to_string_pretty(value)
        .map(|text| text + "\n")
        .map_err(|cause| JsonWriteError { cause })
}

/// A value JSON cannot represent.
#[derive(Debug)]
pub struct JsonWriteError {
    cause: serde_json::Error,
}

impl fmt::Display for JsonWriteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the value cannot be written as JSON: {}",
            self.cause
        )
    }
}

impl Error for JsonWriteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.cause)
    }
}

/// Writes the tree in any serde format, refusing a float that is not finite,
/// which JSON cannot represent and `serde_json` would write as `null`, and
/// one whose written digits name a number beyond `f64`.
impl Serialize for JsonValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Integer(value) => integer(value, serializer),
            Self::Float(value) => float(value, serializer),
            Self::String(value) => serializer.serialize_str(value),
            Self::Sequence(items) => {
                let mut sequence = serializer.serialize_seq(Some(items.len()))?;
                items
                    .iter()
                    .try_for_each(|item| sequence.serialize_element(item))?;
                sequence.end()
            }
            Self::Mapping(mapping) => {
                let mut map = serializer.serialize_map(Some(mapping.len()))?;
                mapping
                    .iter()
                    .try_for_each(|(key, value)| map.serialize_entry(key, value))?;
                map.end()
            }
        }
    }
}

/// A float as its binary64, or as the JSON digits it keeps; one that is not
/// finite, or whose digits name a number beyond `f64`, has no JSON spelling.
fn float<S: Serializer>(value: &Float, serializer: S) -> Result<S::Ok, S::Error> {
    let unspelled = || ser::Error::custom(format_args!("the float {value} has no JSON spelling"));
    match value.token() {
        _ if !value.to_f64().is_finite() => Err(unspelled()),
        None => serializer.serialize_f64(value.to_f64()),
        Some(token) => RawValue::from_string(token.to_owned())
            .map_err(ser::Error::custom)?
            .serialize(serializer),
    }
}

/// An integer as the narrowest of serde's integers that holds it, and one
/// beyond 128 bits as JSON's raw digits.
fn integer<S: Serializer>(value: &Integer, serializer: S) -> Result<S::Ok, S::Error> {
    if let Some(value) = value.as_i64() {
        return serializer.serialize_i64(value);
    }
    let digits = value.to_string();
    if let Ok(value) = digits.parse::<i128>() {
        serializer.serialize_i128(value)
    } else if let Ok(value) = digits.parse::<u128>() {
        serializer.serialize_u128(value)
    } else {
        RawValue::from_string(digits)
            .map_err(ser::Error::custom)?
            .serialize(serializer)
    }
}
