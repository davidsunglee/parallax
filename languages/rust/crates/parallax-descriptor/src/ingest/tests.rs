use std::error::Error;

use parallax_yaml_json::{Format, parse_json, parse_yaml};

use super::*;

#[test]
fn text_is_judged_by_its_own_format() {
    let error = DescriptorError::Syntax(parse_json("entity: {name: Order").unwrap_err());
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
    let Err(LoadError::Descriptor(error)) = formed(&parse_yaml("{}").unwrap()) else {
        panic!("the schema refuses an empty descriptor");
    };
    assert_eq!(error.code(), "descriptor-schema-invalid");
    assert!(error.source().is_none());
    assert_eq!(
        error.to_string(),
        "descriptor-schema-invalid:\n  $ oneOf: the value does not match exactly one alternative"
    );
}
