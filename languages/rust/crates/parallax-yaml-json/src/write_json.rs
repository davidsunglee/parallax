use std::error::Error;
use std::fmt;

use serde::ser::{self, Serialize, SerializeMap, SerializeSeq, Serializer};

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
            Document::Integer(value) => serializer.serialize_i64(*value),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mapping;

    #[test]
    fn json_is_indented_two_spaces_with_raw_non_ascii_and_a_final_newline() {
        let document = Document::Mapping(
            Mapping::from_entries([
                ("name".to_owned(), Document::String("Café\u{1}".to_owned())),
                (
                    "values".to_owned(),
                    Document::Sequence(vec![
                        Document::Null,
                        Document::Bool(true),
                        Document::Integer(-1),
                        Document::Float(1.0),
                        Document::Float(1e300),
                    ]),
                ),
                ("empty".to_owned(), Document::Mapping(Mapping::default())),
                ("none".to_owned(), Document::Sequence(Vec::new())),
            ])
            .unwrap(),
        );
        assert_eq!(
            to_json(&document).unwrap(),
            "{\n  \"name\": \"Café\\u0001\",\n  \"values\": [\n    null,\n    true,\n    -1,\n    1.0,\n    1e+300\n  ],\n  \"empty\": {},\n  \"none\": []\n}\n"
        );
    }

    #[test]
    fn a_non_finite_float_is_a_write_error() {
        let error = to_json(&Document::Sequence(vec![Document::Float(f64::NAN)])).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the document cannot be written as JSON: the float NaN has no JSON spelling"
        );
        assert!(error.source().is_some());
    }
}
