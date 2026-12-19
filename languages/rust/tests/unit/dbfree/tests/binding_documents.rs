//! A binding document read from what serde formats hand over beyond the
//! shared fixtures: every scalar a document can hold reads where the walk
//! can judge it, and `serde_json`'s number marker reads as the number it
//! stands for.

use parallax_core::{BindingDocument, BindingRefusal, Dialect};
use parallax_yaml_json::{from_value, parse_yaml};
use serde::Deserialize;
use serde::de::value::{BytesDeserializer, Error};

fn refusal(document: BindingDocument) -> Vec<(&'static str, Vec<String>)> {
    let refusal: BindingRefusal = document
        .into_binding(&Dialect::POSTGRES, "schema")
        .unwrap_err();
    refusal
        .issues()
        .iter()
        .map(|issue| (issue.code(), issue.path().to_vec()))
        .collect()
}

fn path(segments: &[&str]) -> Vec<String> {
    segments.iter().map(|&segment| segment.to_owned()).collect()
}

#[test]
fn a_boolean_or_an_integer_beyond_64_bits_is_a_value_of_the_wrong_shape() {
    let document = parse_yaml(
        "format_version: 1\n\
         backend: postgres\n\
         default: { schema: true }\n\
         entities:\n  \
           a.Above: { table: 9223372036854775808 }\n  \
           a.Below: { table: -99999999999999999999 }\n  \
           a.Widest: { table: 340282366920938463463374607431768211455 }\n",
    )
    .unwrap();
    assert_eq!(
        refusal(from_value::<BindingDocument>(&document).unwrap()),
        [
            ("binding-value-invalid", path(&["default", "schema"])),
            (
                "binding-value-invalid",
                path(&["entities", "a.Above", "table"])
            ),
            (
                "binding-value-invalid",
                path(&["entities", "a.Below", "table"])
            ),
            (
                "binding-value-invalid",
                path(&["entities", "a.Widest", "table"])
            ),
        ]
    );
}

#[test]
fn a_boolean_format_version_is_unsupported() {
    let document = parse_yaml("format_version: true\nbackend: postgres\n").unwrap();
    assert_eq!(
        refusal(from_value::<BindingDocument>(&document).unwrap()),
        [("binding-version-unsupported", path(&["format_version"]))]
    );
}

#[test]
fn serde_jsons_number_marker_alone_reads_as_a_number() {
    let document = serde_json::from_str::<BindingDocument>(
        r#"{"format_version": 1, "backend": "postgres", "default": {"$serde_json::private::Number": "1.5"}}"#,
    )
    .unwrap();
    assert_eq!(
        refusal(document),
        [("binding-value-invalid", path(&["default"]))]
    );
    let beside = serde_json::from_str::<BindingDocument>(
        r#"{"default": {"$serde_json::private::Number": "1.5", "schema": "px"}}"#,
    );
    assert!(beside.is_err());
}

#[test]
fn a_value_no_document_holds_is_the_deserializers_error() {
    let error = BindingDocument::deserialize(BytesDeserializer::<Error>::new(b"px")).unwrap_err();
    assert!(
        error.to_string().contains("a binding document value"),
        "{error}"
    );
}
