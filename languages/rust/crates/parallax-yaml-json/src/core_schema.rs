//! The YAML 1.2 core schema's four implicit types, written as character tests
//! so the crate needs no pattern engine.

use crate::Document;

pub(crate) const NULL_WORDS: [&str; 5] = ["", "~", "null", "Null", "NULL"];
pub(crate) const TRUE_WORDS: [&str; 3] = ["true", "True", "TRUE"];
pub(crate) const FALSE_WORDS: [&str; 3] = ["false", "False", "FALSE"];

/// A plain scalar that matches the core schema's integer pattern but does not
/// fit in an `i64`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct IntegerOutOfRange;

/// The value of a plain scalar: null, a boolean, an integer, a float, or
/// otherwise the string written.
pub(crate) fn resolve_plain(text: &str) -> Result<Document, IntegerOutOfRange> {
    if let Some(null) = null(text) {
        return Ok(null);
    }
    if let Some(boolean) = boolean(text) {
        return Ok(boolean);
    }
    match integer(text) {
        Some(integer) => integer,
        None => Ok(float(text).unwrap_or_else(|| Document::String(text.to_owned()))),
    }
}

pub(crate) fn null(text: &str) -> Option<Document> {
    NULL_WORDS.contains(&text).then_some(Document::Null)
}

pub(crate) fn boolean(text: &str) -> Option<Document> {
    if TRUE_WORDS.contains(&text) {
        Some(Document::Bool(true))
    } else {
        FALSE_WORDS.contains(&text).then_some(Document::Bool(false))
    }
}

/// `[-+]?[0-9]+ | 0o[0-7]+ | 0x[0-9a-fA-F]+`
pub(crate) fn integer(text: &str) -> Option<Result<Document, IntegerOutOfRange>> {
    let based = |prefix: &str, radix: u32| {
        text.strip_prefix(prefix)
            .filter(|digits| all_digits(digits, radix))
            .map(|digits| i64::from_str_radix(digits, radix))
    };
    let parsed = based("0o", 8)
        .or_else(|| based("0x", 16))
        .or_else(|| all_digits(unsigned(text), 10).then(|| text.parse::<i64>()))?;
    Some(parsed.map(Document::Integer).map_err(|_| IntegerOutOfRange))
}

/// `[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)? | [-+]?\.(inf|Inf|INF) | \.(nan|NaN|NAN)`
pub(crate) fn float(text: &str) -> Option<Document> {
    let magnitude = unsigned(text);
    let negative = text.starts_with('-');
    if [".inf", ".Inf", ".INF"].contains(&magnitude) {
        return Some(Document::Float(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }));
    }
    if [".nan", ".NaN", ".NAN"].contains(&text) {
        return Some(Document::Float(f64::NAN));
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
    (mantissa_valid && exponent_valid)
        .then(|| text.parse::<f64>().ok())
        .flatten()
        .map(Document::Float)
}

fn unsigned(text: &str) -> &str {
    text.strip_prefix(['-', '+']).unwrap_or(text)
}

fn all_digits(text: &str, radix: u32) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_digit(radix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(text: &str) -> Document {
        resolve_plain(text).unwrap()
    }

    #[test]
    fn null_and_boolean_take_only_the_core_spellings() {
        for text in NULL_WORDS {
            assert_eq!(resolved(text), Document::Null);
        }
        assert_eq!(resolved("True"), Document::Bool(true));
        assert_eq!(resolved("FALSE"), Document::Bool(false));
        for text in ["yes", "No", "on", "OFF", "y", "nULL", "tRUE"] {
            assert_eq!(resolved(text), Document::String(text.to_owned()));
        }
    }

    #[test]
    fn integers_are_decimal_octal_or_hexadecimal() {
        assert_eq!(resolved("010"), Document::Integer(10));
        assert_eq!(resolved("-17"), Document::Integer(-17));
        assert_eq!(resolved("+3"), Document::Integer(3));
        assert_eq!(resolved("0o17"), Document::Integer(15));
        assert_eq!(resolved("0x1F"), Document::Integer(31));
        assert_eq!(resolved("9223372036854775807"), Document::Integer(i64::MAX));
        assert_eq!(
            resolved("-9223372036854775808"),
            Document::Integer(i64::MIN)
        );
        for text in ["0o18", "0x", "-0o7", "1_000", "1:30", "0b101", "+", "0xG"] {
            assert_eq!(resolved(text), Document::String(text.to_owned()), "{text}");
        }
    }

    #[test]
    fn an_integer_beyond_i64_is_out_of_range_rather_than_a_float_or_a_string() {
        assert_eq!(resolve_plain("9223372036854775808"), Err(IntegerOutOfRange));
        assert_eq!(resolve_plain("0x8000000000000000"), Err(IntegerOutOfRange));
    }

    #[test]
    fn floats_take_the_core_spellings() {
        for (text, value) in [
            ("1.5", 1.5),
            ("1.", 1.0),
            (".5", 0.5),
            ("-.5e3", -500.0),
            ("1e3", 1000.0),
            ("2E-2", 0.02),
            ("+1.0e+2", 100.0),
            (".inf", f64::INFINITY),
            ("-.Inf", f64::NEG_INFINITY),
            ("+.INF", f64::INFINITY),
        ] {
            assert_eq!(resolved(text), Document::Float(value), "{text}");
        }
        assert!(matches!(resolved(".NaN"), Document::Float(value) if value.is_nan()));
    }

    #[test]
    fn near_floats_are_strings() {
        for text in [
            ".",
            "1.2.3",
            "e3",
            "1e",
            "1e+",
            "-.nan",
            "inf",
            "nan",
            ".infinity",
            "1,5",
            "1.5x",
            "..5",
            "1.e",
        ] {
            assert_eq!(resolved(text), Document::String(text.to_owned()), "{text}");
        }
    }
}
