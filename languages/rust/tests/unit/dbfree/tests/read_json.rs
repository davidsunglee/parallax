//! The JSON reader, through `parse_json`.

use std::error::Error;

use parallax_yaml_json::{Document, Format, Mapping, SyntaxError, parse_json};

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
