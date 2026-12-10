//! The YAML 1.2 core schema's four implicit types, written as character tests
//! so the crate needs no pattern engine.

use crate::{Float, Integer, JsonValue};

pub(crate) const NULL_WORDS: [&str; 5] = ["", "~", "null", "Null", "NULL"];
pub(crate) const TRUE_WORDS: [&str; 3] = ["true", "True", "TRUE"];
pub(crate) const FALSE_WORDS: [&str; 3] = ["false", "False", "FALSE"];

/// The value of a plain scalar: null, a boolean, an integer, a float, or
/// otherwise the string written.
pub(crate) fn resolve_plain(text: &str) -> JsonValue {
    null(text)
        .or_else(|| boolean(text))
        .or_else(|| integer(text))
        .or_else(|| float(text))
        .unwrap_or_else(|| JsonValue::String(text.to_owned()))
}

pub(crate) fn null(text: &str) -> Option<JsonValue> {
    NULL_WORDS.contains(&text).then_some(JsonValue::Null)
}

pub(crate) fn boolean(text: &str) -> Option<JsonValue> {
    if TRUE_WORDS.contains(&text) {
        Some(JsonValue::Bool(true))
    } else {
        FALSE_WORDS
            .contains(&text)
            .then_some(JsonValue::Bool(false))
    }
}

/// `[-+]?[0-9]+ | 0o[0-7]+ | 0x[0-9a-fA-F]+`, of any size.
pub(crate) fn integer(text: &str) -> Option<JsonValue> {
    let based = |prefix: &str, radix: u32| {
        text.strip_prefix(prefix)
            .and_then(|digits| Integer::from_digits(false, digits, radix))
    };
    based("0o", 8)
        .or_else(|| based("0x", 16))
        .or_else(|| Integer::from_digits(text.starts_with('-'), unsigned(text), 10))
        .map(JsonValue::Integer)
}

/// `[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)? | [-+]?\.(inf|Inf|INF) | \.(nan|NaN|NAN)`,
/// a written number keeping its digits as [`Float`] says.
pub(crate) fn float(text: &str) -> Option<JsonValue> {
    let magnitude = unsigned(text);
    let negative = text.starts_with('-');
    if [".inf", ".Inf", ".INF"].contains(&magnitude) {
        return Some(JsonValue::Float(Float::from(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        })));
    }
    if [".nan", ".NaN", ".NAN"].contains(&text) {
        return Some(JsonValue::Float(Float::from(f64::NAN)));
    }
    let (mantissa, exponent) = magnitude
        .split_once(['e', 'E'])
        .map_or((magnitude, None), |(mantissa, exponent)| {
            (mantissa, Some(exponent))
        });
    let mantissa_valid = match mantissa.split_once('.') {
        Some(("", fraction)) => all_digits(fraction, 10),
        Some((whole, fraction)) => {
            all_digits(whole, 10) && fraction.chars().all(|c| c.is_ascii_digit())
        }
        None => all_digits(mantissa, 10),
    };
    let exponent_valid = exponent.is_none_or(|exponent| all_digits(unsigned(exponent), 10));
    (mantissa_valid && exponent_valid).then(|| JsonValue::Float(Float::written(text)))
}

fn unsigned(text: &str) -> &str {
    text.strip_prefix(['-', '+']).unwrap_or(text)
}

fn all_digits(text: &str, radix: u32) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_digit(radix))
}
