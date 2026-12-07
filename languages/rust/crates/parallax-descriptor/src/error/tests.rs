use super::*;
use crate::violation::{PathSegment, Violation};

#[test]
fn a_value_refusal_lists_one_violation_per_line() {
    let violation = |index| {
        Violation::new(
            vec![
                PathSegment::Name("entity".to_owned()),
                PathSegment::Name("attributes".to_owned()),
                PathSegment::Index(index),
                PathSegment::Name("type".to_owned()),
            ],
            "type-spelling-invalid",
            "numeric(0,0) has no precision".to_owned(),
        )
    };
    let error = DescriptorError::Value(Violations::from_nonempty(violation(2), [violation(1)]));
    assert_eq!(error.code(), "descriptor-value-invalid");
    assert!(error.source().is_none());
    assert_eq!(
        error.to_string(),
        "descriptor-value-invalid:\n  $.entity.attributes[1].type type-spelling-invalid: numeric(0,0) has no precision\n  $.entity.attributes[2].type type-spelling-invalid: numeric(0,0) has no precision"
    );
}
