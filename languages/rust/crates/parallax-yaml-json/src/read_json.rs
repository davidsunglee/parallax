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
        .map_err(json_failure)
}

fn json_failure(error: serde_json::Error) -> SyntaxError {
    let (line, column) = (error.line(), error.column());
    let full = error.to_string();
    let message = full
        .strip_suffix(&format!(" at line {line} column {column}"))
        .unwrap_or(&full)
        .to_owned();
    SyntaxError::new(
        Format::Json,
        Some(Position { line, column }),
        message,
        Some(Box::new(error)),
    )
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
    use std::error::Error;

    use serde::de::Error as _;

    use super::*;
    use crate::Mapping;

    fn refused(text: &str) -> SyntaxError {
        parse_json(text).unwrap_err()
    }

    #[test]
    fn values_decode_to_the_shared_tree_in_the_order_written() {
        let document =
            parse_json(r#"{"b": [null, true, -3, 7, 1.0, 2e3, "ü"], "a": {}, "c": []}"#).unwrap();
        let expected = Document::Mapping(
            Mapping::from_entries([
                (
                    "b".to_owned(),
                    Document::Sequence(vec![
                        Document::Null,
                        Document::Bool(true),
                        Document::Integer(-3),
                        Document::Integer(7),
                        Document::Float(1.0),
                        Document::Float(2000.0),
                        Document::String("ü".to_owned()),
                    ]),
                ),
                ("a".to_owned(), Document::Mapping(Mapping::default())),
                ("c".to_owned(), Document::Sequence(Vec::new())),
            ])
            .unwrap(),
        );
        assert_eq!(document, expected);
    }

    #[test]
    fn an_integer_between_i64_and_u64_is_refused_and_one_beyond_u64_is_a_float() {
        let error = refused("[9223372036854775808]");
        assert!(
            error.message().contains("does not fit in 64 bits"),
            "{error}"
        );
        assert_eq!(
            parse_json("18446744073709551616").unwrap(),
            Document::Float(18_446_744_073_709_551_616.0)
        );
        assert_eq!(
            parse_json("9223372036854775807").unwrap(),
            Document::Integer(i64::MAX)
        );
    }

    #[test]
    fn a_repeated_key_is_refused_just_after_the_repeated_key() {
        let error = refused("{\n  \"table\": \"orders\",\n  \"table\": \"order\"\n}");
        assert_eq!(error.format(), Format::Json);
        assert_eq!((error.line(), error.column()), (Some(3), Some(9)));
        assert_eq!(error.message(), "key \"table\" is repeated");
        assert!(error.source().is_some());
    }

    #[test]
    fn malformed_text_keeps_the_parser_cause_and_its_position() {
        let error = refused(r#"{"entity": {"name": "Order", "table": "orders""#);
        assert_eq!((error.line(), error.column()), (Some(1), Some(46)));
        assert_eq!(error.message(), "EOF while parsing an object");
        let cause = error.source().unwrap();
        assert_eq!(
            cause.to_string(),
            "EOF while parsing an object at line 1 column 46"
        );
        assert!(refused("{} {}").message().contains("trailing characters"));
        assert!(refused("").message().contains("EOF"));
    }

    #[test]
    fn nesting_is_bounded() {
        let error = refused(&"[".repeat(200));
        assert!(error.message().contains("recursion limit"), "{error}");
    }

    #[test]
    fn the_visitor_names_what_it_expects() {
        let error = serde_json::Error::invalid_type(de::Unexpected::Bool(true), &DocumentSeed);
        assert_eq!(
            error.to_string(),
            "invalid type: boolean `true`, expected a JSON value"
        );
    }
}
