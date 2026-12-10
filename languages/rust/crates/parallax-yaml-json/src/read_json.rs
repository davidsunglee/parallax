use std::cell::RefCell;
use std::fmt;
use std::ops::Range;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::error::Position;
use crate::json_value::MappingBuilder;
use crate::{Float, Format, Integer, JsonValue, SyntaxError};

/// Reads one JSON document.
///
/// A number written with a fraction or an exponent is a [`Float`], which
/// keeps its written digits where its binary64 could misread them, and any
/// other is an integer of any size.
///
/// # Errors
///
/// [`SyntaxError`] for text that is not one JSON value, a repeated key, or
/// nesting deeper than 128.
pub fn parse_json(text: &str) -> Result<JsonValue, SyntaxError> {
    let literals = number_literals(text);
    let masked = mask(text, &literals);
    let numbers = RefCell::new(
        literals
            .into_iter()
            .map(|range| &text[range])
            .collect::<Vec<_>>()
            .into_iter(),
    );
    let mut deserializer = serde_json::Deserializer::from_str(&masked);
    ValueSeed { numbers: &numbers }
        .deserialize(&mut deserializer)
        .and_then(|value| deserializer.end().map(|()| value))
        .map_err(|error| json_failure(text, error))
}

/// Where each number literal of `text` stands, in order.
///
/// `serde_json` reads an integer beyond `u64` as a float, rounds every float
/// to a binary64 and refuses one beyond `f64`, so each literal reaches it
/// masked as a zero padded to the literal's length, which leaves every
/// position it reports unchanged, and the literal's own text becomes the
/// number. A run that is no literal of JSON's grammar stays as written for
/// `serde_json` to refuse.
fn number_literals(text: &str) -> Vec<Range<usize>> {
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
                if is_number_literal(&text[index..index + length]) {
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

/// `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][-+]?[0-9]+)?`
fn is_number_literal(text: &str) -> bool {
    let all_digits = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
    let (mantissa, exponent) = text
        .split_once(['e', 'E'])
        .map_or((text, None), |(mantissa, exponent)| {
            (mantissa, Some(exponent))
        });
    let (whole, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, None), |(whole, fraction)| {
            (whole, Some(fraction))
        });
    is_integer_literal(whole)
        && fraction.is_none_or(all_digits)
        && exponent.is_none_or(|exponent| {
            all_digits(exponent.strip_prefix(['-', '+']).unwrap_or(exponent))
        })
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
    /// The number literals not yet read, in order.
    numbers: &'s RefCell<std::vec::IntoIter<&'t str>>,
}

impl ValueSeed<'_, '_> {
    /// The next number literal, which the masked zero `serde_json` just read
    /// stands for.
    fn number<E: de::Error>(self) -> Result<JsonValue, E> {
        self.numbers
            .borrow_mut()
            .next()
            .and_then(|literal| {
                if is_integer_literal(literal) {
                    let (negative, digits) = literal
                        .strip_prefix('-')
                        .map_or((false, literal), |digits| (true, digits));
                    Integer::from_digits(negative, digits, 10).map(JsonValue::Integer)
                } else {
                    Some(JsonValue::Float(Float::written(literal)))
                }
            })
            .ok_or_else(|| E::custom("a number was read where no literal stands"))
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

    /// Every number reaches `serde_json` masked as an unsigned zero.
    fn visit_u64<E: de::Error>(self, _masked: u64) -> Result<JsonValue, E> {
        self.number()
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
