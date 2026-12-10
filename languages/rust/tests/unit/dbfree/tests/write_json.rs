//! The JSON writer, through `to_json`.

use std::error::Error;

use parallax_yaml_json::{Float, JsonValue, Mapping, to_json};

#[test]
fn json_is_indented_two_spaces_with_raw_non_ascii_and_a_final_newline() {
    let value = JsonValue::Mapping(
        Mapping::from_entries([
            ("name".to_owned(), JsonValue::String("Café\u{1}".to_owned())),
            (
                "values".to_owned(),
                JsonValue::Sequence(vec![
                    JsonValue::Null,
                    JsonValue::Bool(true),
                    JsonValue::Integer((-1).into()),
                    JsonValue::Float(Float::from(1.0)),
                    JsonValue::Float(Float::from(1e300)),
                ]),
            ),
            ("empty".to_owned(), JsonValue::Mapping(Mapping::default())),
            ("none".to_owned(), JsonValue::Sequence(Vec::new())),
        ])
        .unwrap(),
    );
    assert_eq!(
        to_json(&value).unwrap(),
        "{\n  \"name\": \"Café\\u0001\",\n  \"values\": [\n    null,\n    true,\n    -1,\n    1.0,\n    1e+300\n  ],\n  \"empty\": {},\n  \"none\": []\n}\n"
    );
}

#[test]
fn a_non_finite_float_is_a_write_error() {
    let error = to_json(&JsonValue::Sequence(vec![JsonValue::Float(Float::from(
        f64::NAN,
    ))]))
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the value cannot be written as JSON: the float NaN has no JSON spelling"
    );
    assert!(error.source().is_some());
}

#[test]
fn an_integer_beyond_i64_is_written_with_every_digit() {
    let wide = parallax_yaml_json::parse_json("[-99999999999999999999999]").unwrap();
    assert_eq!(
        to_json(&wide).unwrap(),
        "[\n  -99999999999999999999999\n]\n"
    );
}
