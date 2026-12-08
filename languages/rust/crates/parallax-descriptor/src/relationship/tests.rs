use super::read;
use crate::element::{Element, ElementError};

#[test]
fn a_shape_the_schema_refuses_is_off_schema() {
    for yaml in [
        "{name: customer, reverseOf: Customer}",
        "{name: orders, join: {source: id, target: {entity: Order, attribute: customerId}}}",
    ] {
        let value = parallax_yaml_json::parse_yaml(yaml).unwrap();
        assert!(
            matches!(read(&Element::root(&value)), Err(ElementError::OffSchema)),
            "{yaml}"
        );
    }
}
