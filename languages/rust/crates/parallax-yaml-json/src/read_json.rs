use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::document::MappingBuilder;
use crate::error::Position;
use crate::{Document, Format, SyntaxError};

/// Reads one JSON document.
///
/// A number written with a fraction or an exponent is a float, and so is an
/// integer beyond `u64`, which JSON's number grammar does not distinguish.
///
/// # Errors
///
/// [`SyntaxError`] for text that is not one JSON value, a repeated key, an
/// integer between `i64::MAX` and `u64::MAX`, or nesting deeper than 128.
pub fn parse_json(text: &str) -> Result<Document, SyntaxError> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    DocumentSeed
        .deserialize(&mut deserializer)
        .and_then(|document| deserializer.end().map(|()| document))
        .map_err(|error| json_failure(text, error))
}

fn json_failure(text: &str, error: serde_json::Error) -> SyntaxError {
    let (line, column) = (error.line(), error.column());
    let full = error.to_string();
    let message = full
        .strip_suffix(&format!(" at line {line} column {column}"))
        .unwrap_or(&full)
        .to_owned();
    SyntaxError::new(
        Format::Json,
        position(text, line, column),
        message,
        Some(Box::new(error)),
    )
}

/// `serde_json` counts the bytes of a line it consumed up to the failure, and
/// reports line zero for a failure it cannot place; a [`SyntaxError`] counts
/// characters from one, so a failure before any character of its line is at
/// column one.
fn position(text: &str, line: usize, byte_column: usize) -> Option<Position> {
    let line_text = text.split('\n').nth(line.checked_sub(1)?)?;
    let column = line_text
        .char_indices()
        .take_while(|(start, _)| *start < byte_column)
        .count();
    Some(Position {
        line,
        column: column.max(1),
    })
}

#[derive(Clone, Copy)]
struct DocumentSeed;

impl<'de> DeserializeSeed<'de> for DocumentSeed {
    type Value = Document;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Document, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for DocumentSeed {
    type Value = Document;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Document, E> {
        Ok(Document::Null)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Document, E> {
        Ok(Document::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Document, E> {
        Ok(Document::Integer(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Document, E> {
        i64::try_from(value)
            .map(Document::Integer)
            .map_err(|_| E::custom(format_args!("integer {value} does not fit in 64 bits")))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Document, E> {
        Ok(Document::Float(value))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Document, E> {
        Ok(Document::String(value.to_owned()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Document, A::Error> {
        std::iter::from_fn(|| items.next_element_seed(self).transpose())
            .collect::<Result<Vec<_>, _>>()
            .map(Document::Sequence)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Document, A::Error> {
        let mut builder = MappingBuilder::default();
        while let Some(key) = entries.next_key::<String>()? {
            builder.insert_with(
                key,
                || entries.next_value_seed(self),
                <A::Error as de::Error>::custom,
            )?;
        }
        Ok(Document::Mapping(builder.build()))
    }
}

#[cfg(test)]
mod tests {
    use serde::de::Error as _;

    use super::*;

    #[test]
    fn the_visitor_names_what_it_expects() {
        let error = serde_json::Error::invalid_type(de::Unexpected::Bool(true), &DocumentSeed);
        assert_eq!(
            error.to_string(),
            "invalid type: boolean `true`, expected a JSON value"
        );
    }
}
