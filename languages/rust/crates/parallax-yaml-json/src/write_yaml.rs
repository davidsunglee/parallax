use std::borrow::Cow;

use crate::core_schema::{FALSE_WORDS, NULL_WORDS, TRUE_WORDS};
use crate::{Float, JsonValue, Mapping};

/// The words a YAML 1.1 reader resolves to a boolean, `<<` (its merge key)
/// and `=` (its value key), beyond the core schema's own null and boolean
/// spellings.
const YAML_1_1_WORDS: [&str; 18] = [
    "y", "Y", "yes", "Yes", "YES", "n", "N", "no", "No", "NO", "on", "On", "ON", "off", "Off",
    "OFF", "<<", "=",
];

/// The most characters YAML admits in an implicit key, counted from the key's
/// first character to its colon.
const MAX_IMPLICIT_KEY: usize = 1024;

/// Writes a value as block YAML, two spaces to a level, in the order given.
///
/// A string is double-quoted when a YAML 1.1 or YAML 1.2 core reader could
/// read it plain as anything but that string. Every numeric, date and time
/// form either schema resolves starts with a digit, a sign or a dot, so a
/// string starting with one is always quoted. A float is written so that both
/// readers read it back as a float. A key longer than YAML admits as an
/// implicit key is written as an explicit `? key` entry.
#[must_use]
pub fn to_yaml(value: &JsonValue) -> String {
    match value {
        JsonValue::Sequence(items) if !items.is_empty() => sequence(items, 0),
        JsonValue::Mapping(nested) if !nested.is_empty() => mapping(nested, 0),
        scalar => format!("{}\n", inline(scalar)),
    }
}

fn mapping(mapping: &Mapping, indent: usize) -> String {
    mapping
        .iter()
        .map(|(key, value)| entry(key, value, indent))
        .collect()
}

fn entry(key: &str, value: &JsonValue, indent: usize) -> String {
    let key = string(key);
    let lead = if key.chars().count() > MAX_IMPLICIT_KEY {
        format!("{:indent$}? {key}\n{:indent$}:", "", "")
    } else {
        format!("{:indent$}{key}:", "")
    };
    match value {
        JsonValue::Sequence(items) if !items.is_empty() => {
            format!("{lead}\n{}", sequence(items, indent + 2))
        }
        JsonValue::Mapping(nested) if !nested.is_empty() => {
            format!("{lead}\n{}", mapping(nested, indent + 2))
        }
        scalar => format!("{lead} {}\n", inline(scalar)),
    }
}

fn sequence(items: &[JsonValue], indent: usize) -> String {
    items.iter().map(|item| item_line(item, indent)).collect()
}

/// A nested collection starts on the item's own line, after its dash.
fn item_line(item: &JsonValue, indent: usize) -> String {
    let nested = match item {
        JsonValue::Sequence(items) if !items.is_empty() => sequence(items, indent + 2),
        JsonValue::Mapping(nested) if !nested.is_empty() => mapping(nested, indent + 2),
        scalar => return format!("{:indent$}- {}\n", "", inline(scalar)),
    };
    format!("{:indent$}- {}", "", &nested[indent + 2..])
}

fn inline(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_owned(),
        JsonValue::Bool(value) => value.to_string(),
        JsonValue::Integer(value) => value.to_string(),
        JsonValue::Float(value) => float(value),
        JsonValue::String(value) => string(value),
        JsonValue::Sequence(_) => "[]".to_owned(),
        JsonValue::Mapping(_) => "{}".to_owned(),
    }
}

/// A float as its written digits or its shortest binary64 spelling, a point
/// in every mantissa so that no YAML 1.1 reader takes it for a string.
fn float(value: &Float) -> String {
    let binary = value.to_f64();
    if binary.is_nan() {
        return ".nan".to_owned();
    }
    let spelled = match value.token() {
        Some(token) => token.to_owned(),
        None if binary.is_infinite() => {
            return if binary < 0.0 { "-.inf" } else { ".inf" }.to_owned();
        }
        None => format!("{binary:?}"),
    };
    match spelled.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => {
            let mantissa = if mantissa.contains('.') {
                mantissa.to_owned()
            } else {
                format!("{mantissa}.0")
            };
            let sign = if exponent.starts_with(['-', '+']) {
                ""
            } else {
                "+"
            };
            format!("{mantissa}e{sign}{exponent}")
        }
        None => spelled,
    }
}

fn string(value: &str) -> String {
    if plain_safe(value) {
        return value.to_owned();
    }
    let escaped: String = value.chars().map(escaped).collect();
    format!("\"{escaped}\"")
}

fn escaped(character: char) -> Cow<'static, str> {
    match character {
        '"' => Cow::Borrowed("\\\""),
        '\\' => Cow::Borrowed("\\\\"),
        '\n' => Cow::Borrowed("\\n"),
        '\t' => Cow::Borrowed("\\t"),
        c if needs_escape(c) && u32::from(c) <= 0xFF => {
            Cow::Owned(format!("\\x{:02X}", u32::from(c)))
        }
        c if needs_escape(c) => Cow::Owned(format!("\\u{:04X}", u32::from(c))),
        c => Cow::Owned(c.to_string()),
    }
}

fn plain_safe(value: &str) -> bool {
    let reserved = NULL_WORDS
        .iter()
        .chain(&TRUE_WORDS)
        .chain(&FALSE_WORDS)
        .chain(&YAML_1_1_WORDS)
        .any(|word| *word == value);
    let starts_safely = value.chars().next().is_some_and(|first| {
        !first.is_ascii_digit() && !"-+.?:,[]{}#&*!|>'\"%@`~ ".contains(first)
    });
    !reserved
        && starts_safely
        && !value.ends_with([' ', ':'])
        && !value.contains(": ")
        && !value.contains(" #")
        && !value.chars().any(needs_escape)
}

fn needs_escape(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{2028}' | '\u{2029}' | '\u{FEFF}' | '\u{FFFE}' | '\u{FFFF}'
        )
}
