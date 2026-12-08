use std::error::Error;

use parallax_core::EntityIdentity;

use super::*;

#[test]
fn a_document_every_phase_accepts_forms_its_model() {
    let text = "entity:\n  name: Order\n  table: orders\n  attributes:\n    - name: id\n      type: int64\n      primaryKey: true\n";
    let model = formed(&parsed(text, Format::Yaml).unwrap()).unwrap();
    let order = EntityIdentity::from_strings(None, "Order".to_owned());
    assert!(model.entity(&order).is_some());
}

#[test]
fn text_is_judged_by_its_own_format() {
    let error = DescriptorError::Syntax(parsed("entity: {name: Order", Format::Json).unwrap_err());
    assert!(matches!(&error, DescriptorError::Syntax(syntax) if syntax.format() == Format::Json));
    assert_eq!(error.code(), "descriptor-invalid-syntax");
    assert!(error.source().is_some());
    assert!(
        error
            .to_string()
            .starts_with("descriptor-invalid-syntax: json syntax error")
    );
}

#[test]
fn schema_violations_are_reported_together_in_canonical_order() {
    let Err(LoadError::Descriptor(error)) = formed(&parsed("{}", Format::Yaml).unwrap()) else {
        panic!("the schema refuses an empty document");
    };
    assert_eq!(error.code(), "descriptor-schema-invalid");
    assert!(error.source().is_none());
    assert_eq!(
        error.to_string(),
        "descriptor-schema-invalid:\n  $ oneOf: the value does not match exactly one alternative"
    );
}
