//! The YAML writer, through `to_yaml`, read back by `parse_yaml`.

use parallax_yaml_json::{Float, JsonValue, Mapping, parse_yaml, to_yaml};

fn mapping(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Mapping(
        Mapping::from_entries(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value)),
        )
        .unwrap(),
    )
}

fn text(text: &str) -> JsonValue {
    JsonValue::String(text.to_owned())
}

/// The one-line spelling of a top-level scalar, without its final newline.
fn written(value: &JsonValue) -> String {
    to_yaml(value).strip_suffix('\n').unwrap().to_owned()
}

fn string_written(text: &str) -> String {
    let written = written(&JsonValue::String(text.to_owned()));
    assert_eq!(
        parse_yaml(&written).unwrap(),
        JsonValue::String(text.to_owned())
    );
    written
}

#[test]
fn blocks_indent_two_spaces_in_the_order_given() {
    let value = mapping(vec![
        ("name", text("Order")),
        (
            "attributes",
            JsonValue::Sequence(vec![
                mapping(vec![
                    ("name", text("id")),
                    ("primaryKey", JsonValue::Bool(true)),
                ]),
                mapping(vec![(
                    "tags",
                    JsonValue::Sequence(vec![
                        text("a"),
                        JsonValue::Sequence(vec![
                            JsonValue::Integer(1.into()),
                            JsonValue::Integer(2.into()),
                        ]),
                    ]),
                )]),
            ]),
        ),
        (
            "layout",
            mapping(vec![(
                "document",
                mapping(vec![("column", JsonValue::Null)]),
            )]),
        ),
        ("empty", JsonValue::Sequence(Vec::new())),
        ("none", mapping(vec![])),
        (
            "items",
            JsonValue::Sequence(vec![JsonValue::Sequence(Vec::new()), mapping(vec![])]),
        ),
    ]);
    assert_eq!(
        to_yaml(&value),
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
    assert_eq!(to_yaml(&JsonValue::Null), "null\n");
    assert_eq!(to_yaml(&JsonValue::Integer((-4).into())), "-4\n");
    let wide = parallax_yaml_json::parse_yaml("-99999999999999999999999").unwrap();
    assert_eq!(to_yaml(&wide), "-99999999999999999999999\n");
    assert_eq!(to_yaml(&JsonValue::Sequence(Vec::new())), "[]\n");
    assert_eq!(to_yaml(&mapping(vec![])), "{}\n");
    assert_eq!(
        to_yaml(&JsonValue::Sequence(vec![JsonValue::Bool(false)])),
        "- false\n"
    );
}

#[test]
fn a_key_too_long_to_be_implicit_is_written_explicitly() {
    let long = "k".repeat(2000);
    let quoted_long = format!("-{}", "q".repeat(1023));
    let value = mapping(vec![
        (&long, JsonValue::Integer(1.into())),
        (&quoted_long, mapping(vec![("short", JsonValue::Null)])),
        ("short", JsonValue::Integer(2.into())),
        (
            "items",
            JsonValue::Sequence(vec![mapping(vec![
                (&long, JsonValue::Sequence(vec![JsonValue::Bool(true)])),
                ("after", JsonValue::Sequence(Vec::new())),
            ])]),
        ),
    ]);
    let yaml = to_yaml(&value);
    assert_eq!(
        yaml,
        format!(
            "\
? {long}
: 1
? \"{quoted_long}\"
:
  short: null
short: 2
items:
  - ? {long}
    :
      - true
    after: []
"
        )
    );
    assert_eq!(parse_yaml(&yaml).unwrap(), value);
}

#[test]
fn a_key_of_at_most_1024_characters_stays_implicit() {
    for key in ["k".repeat(1024), "é".repeat(1024), "short".to_owned()] {
        let value = mapping(vec![(&key, JsonValue::Integer(1.into()))]);
        let yaml = to_yaml(&value);
        assert_eq!(yaml, format!("{key}: 1\n"));
        assert_eq!(parse_yaml(&yaml).unwrap(), value);
    }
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
    for (value, spelling) in [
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
        assert_eq!(written(&JsonValue::Float(Float::from(value))), spelling);
        let read = parse_yaml(spelling).unwrap();
        assert!(
            matches!(read, JsonValue::Float(back) if back.to_f64().to_bits() == value.to_bits() || back.to_f64().is_nan() && value.is_nan())
        );
    }
}
