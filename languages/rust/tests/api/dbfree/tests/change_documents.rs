//! A change document read into `WireInputs`: the shapes its deserializer
//! refuses, and each literal kept as written for the field it is stated for
//! to judge.

use parallax::{Literal, ScalarInput, Value, WireFieldInput, WireInputs};
use serde::Deserialize;
use serde::de::value::{Error, I128Deserializer, U128Deserializer};

fn read(text: &str) -> Result<WireInputs, String> {
    serde_json::from_str(text).map_err(|error| error.to_string())
}

/// The literal `text` writes, as a document field states it.
fn literal(text: &str) -> WireFieldInput {
    ScalarInput::Literal(serde_json::from_str::<Literal>(text).unwrap()).into()
}

/// Asserts that `document` fails to read with an error naming `message`.
fn refused(document: &str, message: &str) {
    let error = read(document).expect_err(document);
    assert!(error.contains(message), "{document}: {error}");
}

#[test]
fn a_document_states_each_field_in_order_with_its_literal_as_written() {
    let document = read(
        r#"{ "id": 7, "sku": "A", "active": true, "ratio": 0.5, "note": null,
             "tags": ["navy", "rush"],
             "billing": { "city": "Oslo", "phones": [{ "number": "555", "kind": null }] },
             "previous": [] }"#,
    )
    .unwrap();

    let phone = WireInputs::default()
        .set("number", literal(r#""555""#))
        .set("kind", Value::Null);
    assert_eq!(
        document,
        WireInputs::default()
            .set("id", literal("7"))
            .set("sku", literal(r#""A""#))
            .set("active", literal("true"))
            .set("ratio", literal("0.5"))
            .set("note", Value::Null)
            .set(
                "tags",
                WireFieldInput::List(vec![literal(r#""navy""#), literal(r#""rush""#)])
            )
            .set(
                "billing",
                WireInputs::default()
                    .set("city", literal(r#""Oslo""#))
                    .set("phones", vec![phone])
            )
            .set("previous", WireFieldInput::List(Vec::new()))
    );
}

#[test]
fn a_null_states_no_value_and_an_omitted_name_states_nothing() {
    let stated = read(r#"{ "note": null }"#).unwrap();

    assert_eq!(stated, WireInputs::default().set("note", Value::Null));
    assert_ne!(stated, read("{}").unwrap());
    assert_eq!(
        WireInputs::default().set_all(stated),
        WireInputs::default().set("note", None::<String>)
    );
}

#[test]
fn a_document_that_is_not_an_object_fails_as_the_deserializers_error() {
    for document in ["[]", "7", r#""id""#, "null", "true"] {
        refused(
            document,
            "expected an object of field names and their values",
        );
    }
}

#[test]
fn a_name_stated_twice_in_one_object_fails_at_every_depth() {
    for document in [
        r#"{ "id": 1, "id": 2 }"#,
        r#"{ "billing": { "city": "Oslo", "city": "Bergen" } }"#,
        r#"{ "previous": [{ "city": "Oslo" }, { "phones": [{ "number": "1", "number": "2" }] }] }"#,
    ] {
        refused(document, "is stated twice in one object");
    }
}

#[test]
fn an_object_whose_one_key_is_the_number_marker_with_a_string_states_that_number() {
    const MARKED: &str = r#"{ "$serde_json::private::Number": "12.50" }"#;

    assert_eq!(
        read(&format!(r#"{{ "fee": {MARKED} }}"#)).unwrap(),
        WireInputs::default().set("fee", literal(MARKED))
    );
    refused(MARKED, "a number");
    refused(
        r#"{ "fee": { "$serde_json::private::Number": "twelve" } }"#,
        "invalid type: map",
    );
    refused(
        r#"{ "fee": { "$serde_json::private::Number": "1", "$serde_json::private::Number": "2" } }"#,
        "is stated twice in one object",
    );
}

#[test]
fn the_number_marker_is_an_ordinary_name_in_any_other_object() {
    const MARKER: &str = "$serde_json::private::Number";
    let (marked, currency) = (literal(r#""12.50""#), literal(r#""NOK""#));

    assert_eq!(
        read(r#"{ "fee": { "$serde_json::private::Number": "12.50", "currency": "NOK" } }"#),
        Ok(WireInputs::default().set(
            "fee",
            WireInputs::default()
                .set(MARKER, marked.clone())
                .set("currency", currency.clone())
        ))
    );
    assert_eq!(
        read(r#"{ "fee": { "currency": "NOK", "$serde_json::private::Number": "12.50" } }"#),
        Ok(WireInputs::default().set(
            "fee",
            WireInputs::default()
                .set("currency", currency)
                .set(MARKER, marked)
        ))
    );
    assert_eq!(
        read(r#"{ "$serde_json::private::Number": 12 }"#),
        Ok(WireInputs::default().set(MARKER, literal("12")))
    );
}

#[cfg(feature = "arbitrary-precision")]
#[test]
fn a_nested_number_keeps_its_written_digits_under_arbitrary_precision() {
    let digits = "123456789012345678901234567890.000000000000000000001";
    let document = read(&format!(
        r#"{{ "billing": {{ "phones": [{{ "fee": {digits} }}] }} }}"#
    ))
    .unwrap();

    assert_eq!(
        document,
        read(&format!(
            r#"{{ "billing": {{ "phones": [{{ "fee": {{ "$serde_json::private::Number": "{digits}" }} }}] }} }}"#
        ))
        .unwrap()
    );
    assert!(format!("{document:?}").contains(digits), "{document:?}");
}

#[test]
fn a_format_handing_over_a_wide_integer_states_the_literal_it_writes() {
    assert_eq!(
        WireFieldInput::deserialize(I128Deserializer::<Error>::new(-7)).unwrap(),
        literal("-7")
    );
    let widest = Literal::deserialize(U128Deserializer::<Error>::new(u128::MAX)).unwrap();
    assert_eq!(
        WireFieldInput::deserialize(U128Deserializer::<Error>::new(u128::MAX)).unwrap(),
        ScalarInput::Literal(widest).into()
    );
}
