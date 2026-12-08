use super::read;
use crate::element::{Element, Refusal};

#[test]
fn a_shape_the_schema_refuses_is_a_schema_violation() {
    for (yaml, rule, message) in [
        (
            "{name: customer, reverseOf: Customer}",
            "pattern",
            "reverseOf names an entity and a relationship",
        ),
        (
            "{name: orders, join: {source: id, target: {entity: Order, attribute: customerId}}}",
            "required",
            "cardinality is required",
        ),
    ] {
        let document = parallax_yaml_json::parse_yaml(yaml).unwrap();
        match read(&Element::root(&document)) {
            Err(Refusal::Schema(violation)) => {
                assert_eq!(
                    (violation.rule(), violation.message()),
                    (rule, message),
                    "{yaml}"
                );
            }
            other => panic!("{yaml}: {other:?}"),
        }
    }
}
