//! A binding document read from text: it reads as the binding the builder
//! spells for the same placement, and a key repeated in one object fails as
//! the deserializer's error.

use parallax::{BindingDocument, EntityIdentity};
use parallax_postgres::{PostgresBinding, PostgresSequence, PostgresTable};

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
    let document = serde_json::from_str::<BindingDocument>(
        r#"{"format_version": 1, "backend": "postgres", "default": 1.5}"#,
    )
    .unwrap();
    let refusal = PostgresBinding::try_from(document).unwrap_err();
    let issues: Vec<(&str, &[String])> = refusal
        .issues()
        .iter()
        .map(|issue| (issue.code(), issue.path()))
        .collect();
    assert_eq!(
        issues,
        [("binding-value-invalid", ["default".to_owned()].as_slice())]
    );
}
