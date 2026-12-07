use std::borrow::Cow;

use crate::core_schema::{FALSE_WORDS, NULL_WORDS, TRUE_WORDS};
use crate::{Document, Mapping};

/// The words a YAML 1.1 reader resolves to a boolean, `<<` (its merge key)
/// and `=` (its value key), beyond the core schema's own null and boolean
/// spellings.
const YAML_1_1_WORDS: [&str; 18] = [
    "y", "Y", "yes", "Yes", "YES", "n", "N", "no", "No", "NO", "on", "On", "ON", "off", "Off",
    "OFF", "<<", "=",
];

/// Writes a document as block YAML, two spaces to a level, in the order given.
///
/// A string is double-quoted when a YAML 1.1 or YAML 1.2 core reader could
/// read it plain as anything but that string. Every numeric, date and time
/// form either schema resolves starts with a digit, a sign or a dot, so a
/// string starting with one is always quoted. A float is written so that both
/// readers read it back as a float.
#[must_use]
pub fn to_yaml(document: &Document) -> String {
    match document {
        Document::Sequence(items) if !items.is_empty() => sequence(items, 0),
        Document::Mapping(nested) if !nested.is_empty() => mapping(nested, 0),
        scalar => format!("{}\n", inline(scalar)),
    }
}

fn mapping(mapping: &Mapping, indent: usize) -> String {
    mapping
        .iter()
        .map(|(key, value)| entry(key, value, indent))
        .collect()
}

fn entry(key: &str, value: &Document, indent: usize) -> String {
    let key = string(key);
    match value {
        Document::Sequence(items) if !items.is_empty() => {
            format!("{:indent$}{key}:\n{}", "", sequence(items, indent + 2))
        }
        Document::Mapping(nested) if !nested.is_empty() => {
            format!("{:indent$}{key}:\n{}", "", mapping(nested, indent + 2))
        }
        scalar => format!("{:indent$}{key}: {}\n", "", inline(scalar)),
    }
}

fn sequence(items: &[Document], indent: usize) -> String {
    items.iter().map(|item| item_line(item, indent)).collect()
}

/// A nested collection starts on the item's own line, after its dash.
fn item_line(item: &Document, indent: usize) -> String {
    let nested = match item {
        Document::Sequence(items) if !items.is_empty() => sequence(items, indent + 2),
        Document::Mapping(nested) if !nested.is_empty() => mapping(nested, indent + 2),
        scalar => return format!("{:indent$}- {}\n", "", inline(scalar)),
    };
    format!("{:indent$}- {}", "", &nested[indent + 2..])
}

fn inline(document: &Document) -> String {
    match document {
        Document::Null => "null".to_owned(),
        Document::Bool(value) => value.to_string(),
        Document::Integer(value) => value.to_string(),
        Document::Float(value) => float(*value),
        Document::String(value) => string(value),
        Document::Sequence(_) => "[]".to_owned(),
        Document::Mapping(_) => "{}".to_owned(),
    }
}

fn float(value: f64) -> String {
    if value.is_nan() {
        return ".nan".to_owned();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-.inf" } else { ".inf" }.to_owned();
    }
    let shortest = format!("{value:?}");
    match shortest.split_once('e') {
        Some((mantissa, exponent)) => {
            let mantissa = if mantissa.contains('.') {
                mantissa.to_owned()
            } else {
                format!("{mantissa}.0")
            };
            let sign = if exponent.starts_with('-') { "" } else { "+" };
            format!("{mantissa}e{sign}{exponent}")
        }
        None => shortest,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Mapping, parse_yaml};

    fn mapping(entries: Vec<(&str, Document)>) -> Document {
        Document::Mapping(
            Mapping::from_entries(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value)),
            )
            .unwrap(),
        )
    }

    fn text(text: &str) -> Document {
        Document::String(text.to_owned())
    }

    #[test]
    fn blocks_indent_two_spaces_in_the_order_given() {
        let document = mapping(vec![
            ("name", text("Order")),
            (
                "attributes",
                Document::Sequence(vec![
                    mapping(vec![
                        ("name", text("id")),
                        ("primaryKey", Document::Bool(true)),
                    ]),
                    mapping(vec![(
                        "tags",
                        Document::Sequence(vec![
                            text("a"),
                            Document::Sequence(vec![Document::Integer(1), Document::Integer(2)]),
                        ]),
                    )]),
                ]),
            ),
            (
                "layout",
                mapping(vec![(
                    "document",
                    mapping(vec![("column", Document::Null)]),
                )]),
            ),
            ("empty", Document::Sequence(Vec::new())),
            ("none", mapping(vec![])),
            (
                "items",
                Document::Sequence(vec![Document::Sequence(Vec::new()), mapping(vec![])]),
            ),
        ]);
        assert_eq!(
            to_yaml(&document),
            "\
name: Order
attributes:
  - name: id
    primaryKey: true
  - tags:
      - a
      - - 1
        - 2
layout:
  document:
    column: null
empty: []
none: {}
items:
  - []
  - {}
"
        );
    }

    #[test]
    fn a_top_level_scalar_or_empty_collection_is_one_line() {
        assert_eq!(to_yaml(&Document::Null), "null\n");
        assert_eq!(to_yaml(&Document::Integer(-4)), "-4\n");
        assert_eq!(to_yaml(&Document::Sequence(Vec::new())), "[]\n");
        assert_eq!(to_yaml(&mapping(vec![])), "{}\n");
        assert_eq!(
            to_yaml(&Document::Sequence(vec![Document::Bool(false)])),
            "- false\n"
        );
    }

    #[test]
    fn a_string_either_reader_would_type_is_quoted() {
        for text in [
            "",
            "~",
            "null",
            "Null",
            "NULL",
            "true",
            "False",
            "yes",
            "No",
            "on",
            "OFF",
            "y",
            "N",
            "<<",
            "=",
            "123",
            "0o17",
            "0x1F",
            "1_000",
            "1:30",
            "2024-01-01",
            "1.5",
            ".5",
            ".inf",
            "-.inf",
            ".nan",
            "+1",
            "-1",
            "1e3",
        ] {
            assert_eq!(string_written(text), format!("\"{text}\""), "{text:?}");
        }
    }

    #[test]
    fn a_string_with_characters_a_plain_scalar_cannot_hold_is_quoted_and_escaped() {
        for (text, written) in [
            (" lead", "\" lead\""),
            ("trail ", "\"trail \""),
            ("a: b", "\"a: b\""),
            ("ends:", "\"ends:\""),
            ("a #b", "\"a #b\""),
            ("- item", "\"- item\""),
            ("?x", "\"?x\""),
            ("[x", "\"[x\""),
            ("#x", "\"#x\""),
            ("&x", "\"&x\""),
            ("*x", "\"*x\""),
            ("!x", "\"!x\""),
            ("|x", "\"|x\""),
            (">x", "\">x\""),
            ("'x", "\"'x\""),
            ("%x", "\"%x\""),
            ("@x", "\"@x\""),
            ("`x", "\"`x\""),
            ("{x", "\"{x\""),
            ("say \"hi\"\\", "say \"hi\"\\"),
            ("\"q\\", "\"\\\"q\\\\\""),
            ("two\nlines", "\"two\\nlines\""),
            ("tab\there", "\"tab\\there\""),
            ("bell\u{7}", "\"bell\\x07\""),
            ("nel\u{85}", "\"nel\\x85\""),
            ("ls\u{2028}", "\"ls\\u2028\""),
            ("bom\u{FEFF}", "\"bom\\uFEFF\""),
        ] {
            assert_eq!(string_written(text), written, "{text:?}");
        }
    }

    #[test]
    fn a_string_no_reader_would_type_stays_plain() {
        for text in [
            "Order",
            "int64",
            "numeric(12,2)",
            "read-write",
            "sales.Order",
            "a:b",
            "a#b",
            "Customer.orders",
            "über",
            "x-1",
            "yes please",
            "nullable",
        ] {
            assert_eq!(string_written(text), text);
        }
    }

    #[test]
    fn floats_are_written_so_both_readers_read_a_float() {
        for (value, written) in [
            (1.0, "1.0"),
            (-0.0, "-0.0"),
            (0.1, "0.1"),
            (1e300, "1.0e+300"),
            (1.5e300, "1.5e+300"),
            (1e-7, "1.0e-7"),
            (f64::INFINITY, ".inf"),
            (f64::NEG_INFINITY, "-.inf"),
            (f64::NAN, ".nan"),
        ] {
            assert_eq!(inline(&Document::Float(value)), written);
            let read = parse_yaml(written).unwrap();
            assert!(
                matches!(read, Document::Float(back) if back.to_bits() == value.to_bits() || back.is_nan() && value.is_nan())
            );
        }
    }

    fn string_written(text: &str) -> String {
        let written = string(text);
        assert_eq!(
            parse_yaml(&written).unwrap(),
            Document::String(text.to_owned())
        );
        written
    }
}
