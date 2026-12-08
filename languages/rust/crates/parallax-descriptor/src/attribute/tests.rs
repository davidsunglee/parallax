use parallax_core::Temporality;

use super::read;
use crate::element::{Element, ElementError};

#[test]
fn a_key_generation_the_schema_refuses_is_off_schema() {
    for yaml in [
        "{name: id, type: int64, primaryKey: true, pkGeneration: database-identity}",
        "{name: id, type: int64, primaryKey: true, pkGeneration: {strategy: hilo, name: ids}}",
    ] {
        let value = parallax_yaml_json::parse_yaml(yaml).unwrap();
        assert!(
            matches!(
                read(&Element::root(&value), Temporality::Nontemporal),
                Err(ElementError::OffSchema)
            ),
            "{yaml}"
        );
    }
}
