//! A binding document read from text: it reads as the binding the builder
//! spells for the same placement, every scalar a format hands over reads
//! where the walk can judge it, and a key repeated in one object or a value
//! no document holds fails as the deserializer's error.

use parallax::{BindingDocument, BindingRefusal, EntityIdentity};
use parallax_postgres::{PostgresBinding, PostgresSequence, PostgresTable};
use serde::Deserialize;
use serde::de::value::{BytesDeserializer, Error, I128Deserializer, U128Deserializer};

fn json(text: &str) -> Result<PostgresBinding, BindingRefusal> {
    PostgresBinding::try_from(serde_json::from_str::<BindingDocument>(text).unwrap())
}

fn issues(refused: Result<PostgresBinding, BindingRefusal>) -> Vec<(&'static str, Vec<String>)> {
    refused
        .unwrap_err()
        .issues()
        .iter()
        .map(|issue| (issue.code(), issue.path().to_vec()))
        .collect()
}

fn path(segments: &[&str]) -> Vec<String> {
    segments.iter().map(|&segment| segment.to_owned()).collect()
}

#[test]
fn a_document_reads_as_the_binding_its_builder_spells() {
    let document = serde_json::from_str::<BindingDocument>(
        r#"{
            "format_version": 1,
            "backend": "postgres",
            "default": {"schema": "app"},
            "namespaces": {"audit": {"schema": "audit"}},
            "entities": {"commerce.Customer": {"schema": "crm", "table": "customer_master"}},
            "sequences": {"documentNumbers": {"sequence": "document_numbers"}}
        }"#,
    )
    .unwrap();
    let built = PostgresBinding::default()
        .sequence(
            "documentNumbers",
            PostgresSequence::default().name("document_numbers"),
        )
        .entity(
            EntityIdentity::new(Some("commerce"), "Customer"),
            PostgresTable::default()
                .schema("crm")
                .name("customer_master"),
        )
        .namespace("audit", "audit")
        .default_schema("app");
    assert_eq!(PostgresBinding::try_from(document), Ok(built));
}

#[test]
fn a_key_repeated_in_one_object_is_the_deserializers_error() {
    let error = serde_json::from_str::<BindingDocument>(
        r#"{"format_version": 1, "backend": "postgres", "default": {"schema": "a", "schema": "b"}}"#,
    )
    .unwrap_err();
    assert!(error.to_string().contains("\"schema\""), "{error}");
}

#[test]
fn a_fraction_where_a_location_belongs_is_a_value_of_the_wrong_shape() {
    assert_eq!(
        issues(json(
            r#"{"format_version": 1, "backend": "postgres", "default": 1.5}"#
        )),
        [("binding-value-invalid", path(&["default"]))]
    );
}

#[test]
fn an_empty_section_is_omitted_and_an_empty_entry_is_kept() {
    let read = json(
        r#"{
            "format_version": 1,
            "backend": "postgres",
            "namespaces": {},
            "entities": {"commerce.Order": {}},
            "sequences": {}
        }"#,
    );
    let built = PostgresBinding::default().entity(
        EntityIdentity::new(Some("commerce"), "Order"),
        PostgresTable::default(),
    );
    assert_ne!(built, PostgresBinding::default());
    assert_eq!(read, Ok(built));
}

#[test]
fn a_boolean_or_an_integer_beyond_64_bits_is_a_value_of_the_wrong_shape() {
    let read = json(
        r#"{
            "format_version": 1,
            "backend": "postgres",
            "default": {"schema": true},
            "entities": {
                "a.Above": {"table": 9223372036854775808},
                "a.Below": {"table": -99999999999999999999}
            }
        }"#,
    );
    assert_eq!(
        issues(read),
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
        ]
    );
    let widest = [
        BindingDocument::deserialize(I128Deserializer::<Error>::new(i128::MIN)),
        BindingDocument::deserialize(U128Deserializer::<Error>::new(u128::MAX)),
    ];
    for document in widest {
        assert_eq!(
            issues(PostgresBinding::try_from(document.unwrap())),
            [("binding-value-invalid", Vec::new())]
        );
    }
}

#[test]
fn a_boolean_format_version_is_unsupported() {
    assert_eq!(
        issues(json(r#"{"format_version": true, "backend": "postgres"}"#)),
        [("binding-version-unsupported", path(&["format_version"]))]
    );
}

#[test]
fn serde_jsons_number_marker_is_an_ordinary_key_unless_an_object_holds_it_alone_with_a_string() {
    const MARKER: &str = "$serde_json::private::Number";
    let allocator = json(
        r#"{
            "format_version": 1,
            "backend": "postgres",
            "sequences": {"$serde_json::private::Number": {"schema": "app", "sequence": "ids"}}
        }"#,
    );
    let built = PostgresBinding::default().sequence(
        MARKER,
        PostgresSequence::default().schema("app").name("ids"),
    );
    assert_eq!(allocator, Ok(built));
    for location in [
        r#"{"$serde_json::private::Number": "1.5", "schema": "px"}"#,
        r#"{"schema": "px", "$serde_json::private::Number": "1.5"}"#,
    ] {
        let read = json(&format!(
            r#"{{"format_version": 1, "backend": "postgres", "default": {location}}}"#
        ));
        assert_eq!(
            issues(read),
            [("binding-field-unknown", path(&["default", MARKER]))]
        );
    }
    let number = json(
        r#"{"format_version": 1, "backend": "postgres", "default": {"$serde_json::private::Number": "1.5"}}"#,
    );
    assert_eq!(
        issues(number),
        [("binding-value-invalid", path(&["default"]))]
    );
}

#[test]
fn a_value_no_document_holds_is_the_deserializers_error() {
    let error = BindingDocument::deserialize(BytesDeserializer::<Error>::new(b"px")).unwrap_err();
    assert!(
        error.to_string().contains("a binding document value"),
        "{error}"
    );
}
