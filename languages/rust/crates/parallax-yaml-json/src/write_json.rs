use std::error::Error;
use std::fmt;

use serde::ser::{self, Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::value::RawValue;

use crate::Document;

/// Writes a document as JSON, two spaces to a level, in the order given, with
/// non-ASCII characters written as themselves.
///
/// # Errors
///
/// [`JsonWriteError`] when the document holds an infinite or NaN float, which
/// JSON cannot represent.
pub fn to_json(document: &Document) -> Result<String, JsonWriteError> {
    serde_json::to_string_pretty(&Written(document))
        .map(|text| text + "\n")
        .map_err(|cause| JsonWriteError { cause })
}

/// A document JSON cannot represent.
#[derive(Debug)]
pub struct JsonWriteError {
    cause: serde_json::Error,
}

impl fmt::Display for JsonWriteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the document cannot be written as JSON: {}",
            self.cause
        )
    }
}

impl Error for JsonWriteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.cause)
    }
}

struct Written<'document>(&'document Document);

impl Serialize for Written<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Document::Null => serializer.serialize_unit(),
            Document::Bool(value) => serializer.serialize_bool(*value),
            Document::Integer(value) => match value.as_i64() {
                Some(value) => serializer.serialize_i64(value),
                None => RawValue::from_string(value.to_string())
                    .map_err(ser::Error::custom)?
                    .serialize(serializer),
            },
            Document::Float(value) if value.is_finite() => serializer.serialize_f64(*value),
            Document::Float(value) => Err(ser::Error::custom(format_args!(
                "the float {value} has no JSON spelling"
            ))),
            Document::String(value) => serializer.serialize_str(value),
            Document::Sequence(items) => {
                let mut sequence = serializer.serialize_seq(Some(items.len()))?;
                items
                    .iter()
                    .try_for_each(|item| sequence.serialize_element(&Written(item)))?;
                sequence.end()
            }
            Document::Mapping(mapping) => {
                let mut map = serializer.serialize_map(Some(mapping.len()))?;
                mapping
                    .iter()
                    .try_for_each(|(key, value)| map.serialize_entry(key, &Written(value)))?;
                map.end()
            }
        }
    }
}
