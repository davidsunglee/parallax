use std::cell::RefCell;
use std::fmt;
use std::ops::Range;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::error::Position;
use crate::json_value::MappingBuilder;
use crate::{Format, Integer, JsonValue, SyntaxError};

/// Reads one JSON document.
///
/// A number written with a fraction or an exponent is a float, and any other
/// is an integer of any size.
///
/// # Errors
///
/// [`SyntaxError`] for text that is not one JSON value, a repeated key, a
/// float beyond `f64`, or nesting deeper than 128.
pub fn parse_json(text: &str) -> Result<JsonValue, SyntaxError> {
    let literals = integer_literals(text);
    let masked = mask(text, &literals);
    let integers = RefCell::new(
        literals
            .into_iter()
            .map(|range| &text[range])
            .collect::<Vec<_>>()
            .into_iter(),
    );
    let mut deserializer = serde_json::Deserializer::from_str(&masked);
    ValueSeed {
        integers: &integers,
    }
    .deserialize(&mut deserializer)
    .and_then(|value| deserializer.end().map(|()| value))
    .map_err(|error| json_failure(text, error))
}

/// Where each integer literal of `text` stands, in order.
///
/// `serde_json` reads an integer beyond `u64` as a float and refuses one
/// beyond `f64`, so each literal reaches it masked as a zero padded to the
/// literal's length, which leaves every position it reports unchanged, and
/// the literal's own text becomes the integer. A run that is no literal of
/// JSON's grammar stays as written for `serde_json` to refuse.
fn integer_literals(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut literals = Vec::new();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        index += match byte {
            b'"' => string_length(&bytes[index..]),
            b'-' | b'0'..=b'9' => {
                let length = bytes[index..]
                    .iter()
                    .take_while(|byte| {
                        matches!(byte, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
                    })
                    .count();
                if is_integer_literal(&text[index..index + length]) {
                    literals.push(index..index + length);
                }
                length
            }
            _ => 1,
        };
    }
    literals
}

/// The length of the string starting at `bytes`, quotes included, or of the
/// rest of the text when it is unterminated.
fn string_length(bytes: &[u8]) -> usize {
    let mut index = 1;
    while let Some(&byte) = bytes.get(index) {
        index += match byte {
            b'"' => return index + 1,
            b'\\' => 2,
            _ => 1,
        };
    }
    bytes.len()
}

/// `-?(0|[1-9][0-9]*)`
fn is_integer_literal(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    digits == "0"
        || digits.starts_with(|first: char| matches!(first, '1'..='9'))
            && digits.chars().all(|digit| digit.is_ascii_digit())
}

fn mask(text: &str, literals: &[Range<usize>]) -> String {
    let (masked, rest) = literals.iter().fold(
        (String::with_capacity(text.len()), 0),
        |(mut masked, from), literal| {
            masked.push_str(&text[from..literal.start]);
            masked.push('0');
            masked.extend(std::iter::repeat_n(' ', literal.len() - 1));
            (masked, literal.end)
        },
    );
    masked + &text[rest..]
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
struct ValueSeed<'s, 't> {
    /// The integer literals not yet read, in order.
    integers: &'s RefCell<std::vec::IntoIter<&'t str>>,
}

impl ValueSeed<'_, '_> {
    /// The next integer literal, which the masked zero `serde_json` just read
    /// stands for.
    fn integer<E: de::Error>(self) -> Result<JsonValue, E> {
        self.integers
            .borrow_mut()
            .next()
            .and_then(|literal| {
                let (negative, digits) = literal
                    .strip_prefix('-')
                    .map_or((false, literal), |digits| (true, digits));
                Integer::from_digits(negative, digits, 10)
            })
            .map(JsonValue::Integer)
            .ok_or_else(|| E::custom("an integer was read where no literal stands"))
    }
}

impl<'de> DeserializeSeed<'de> for ValueSeed<'_, '_> {
    type Value = JsonValue;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<JsonValue, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ValueSeed<'_, '_> {
    type Value = JsonValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<JsonValue, E> {
        Ok(JsonValue::Null)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<JsonValue, E> {
        Ok(JsonValue::Bool(value))
    }

    /// Every integer reaches `serde_json` masked as an unsigned zero.
    fn visit_u64<E: de::Error>(self, _masked: u64) -> Result<JsonValue, E> {
        self.integer()
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<JsonValue, E> {
        Ok(JsonValue::Float(value))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<JsonValue, E> {
        Ok(JsonValue::String(value.to_owned()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<JsonValue, A::Error> {
        std::iter::from_fn(|| items.next_element_seed(self).transpose())
            .collect::<Result<Vec<_>, _>>()
            .map(JsonValue::Sequence)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<JsonValue, A::Error> {
        let mut builder = MappingBuilder::default();
        while let Some(key) = entries.next_key::<String>()? {
            builder.insert_with(
                key,
                || entries.next_value_seed(self),
                <A::Error as de::Error>::custom,
            )?;
        }
        Ok(JsonValue::Mapping(builder.build()))
    }
}

#[cfg(test)]
mod tests;
