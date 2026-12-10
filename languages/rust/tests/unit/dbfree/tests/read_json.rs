//! The JSON reader, through `parse_json`.

use std::error::Error;

use parallax_yaml_json::{Float, Format, JsonValue, Mapping, SyntaxError, parse_json};

fn refused(text: &str) -> SyntaxError {
    parse_json(text).unwrap_err()
}

#[test]
fn values_decode_to_the_shared_tree_in_the_order_written() {
    let value =
        parse_json(r#"{"b": [null, true, -3, 7, -0, 1.0, 2e3, "ü", "x\"7"], "a1": {}, "c": []}"#)
            .unwrap();
    let expected = JsonValue::Mapping(
        Mapping::from_entries([
            (
                "b".to_owned(),
                JsonValue::Sequence(vec![
                    JsonValue::Null,
                    JsonValue::Bool(true),
                    JsonValue::Integer((-3).into()),
                    JsonValue::Integer(7.into()),
                    JsonValue::Integer(0.into()),
                    JsonValue::Float(Float::from(1.0)),
                    JsonValue::Float(Float::from(2000.0)),
                    JsonValue::String("ü".to_owned()),
                    JsonValue::String("x\"7".to_owned()),
                ]),
            ),
            ("a1".to_owned(), JsonValue::Mapping(Mapping::default())),
            ("c".to_owned(), JsonValue::Sequence(Vec::new())),
        ])
        .unwrap(),
    );
    assert_eq!(value, expected);
}

#[test]
fn an_integer_of_any_size_keeps_every_digit() {
    let vast = format!("-{}", "9".repeat(200_000));
    let text = format!("[9223372036854775808, 18446744073709551616, {vast}, -0]");
    let JsonValue::Sequence(items) = parse_json(&text).unwrap() else {
        panic!("an array");
    };
    let written: Vec<String> = items
        .iter()
        .map(|item| match item {
            JsonValue::Integer(integer) => integer.to_string(),
            other => panic!("{other:?} is not an integer"),
        })
        .collect();
    assert_eq!(
        written,
        [
            "9223372036854775808",
            "18446744073709551616",
            vast.as_str(),
            "0"
        ]
    );
    assert_eq!(
        parse_json("9223372036854775807").unwrap(),
        JsonValue::Integer(i64::MAX.into())
    );
}

#[test]
fn a_failure_after_a_wide_integer_keeps_its_position() {
    let error = refused("[123456789012345678901234567890 x]");
    assert_eq!((error.line(), error.column()), (Some(1), Some(33)));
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
    assert!(refused(r#"["open"#).message().contains("EOF"));
    for text in ["[01]", "[-]"] {
        assert!(refused(text).message().contains("invalid number"), "{text}");
    }
}

#[test]
fn the_column_counts_characters_rather_than_bytes() {
    let error = refused("[1,\n\"é💡\", x]");
    assert_eq!((error.line(), error.column()), (Some(2), Some(7)));
    assert_eq!(
        error.source().unwrap().to_string(),
        "expected value at line 2 column 11"
    );
}

#[test]
fn a_failure_before_any_character_of_its_line_is_at_column_one() {
    let empty = refused("");
    assert_eq!((empty.line(), empty.column()), (Some(1), Some(1)));
    assert_eq!(
        empty.source().unwrap().to_string(),
        "EOF while parsing a value at line 1 column 0"
    );
    assert_eq!(empty.message(), "EOF while parsing a value");
    let after_newline = refused("[\n");
    assert_eq!(
        (after_newline.line(), after_newline.column()),
        (Some(2), Some(1))
    );
}

#[test]
fn nesting_is_bounded() {
    let error = refused(&"[".repeat(200));
    assert!(error.message().contains("recursion limit"), "{error}");
}
