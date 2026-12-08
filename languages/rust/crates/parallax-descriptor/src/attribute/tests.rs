use parallax_core::Temporality;

use super::read;
use crate::element::{Element, Refusal};

#[test]
fn a_key_generation_the_schema_refuses_is_a_schema_violation() {
    let document = parallax_yaml_json::parse_yaml(
        "{name: id, type: int64, primaryKey: true, pkGeneration: database-identity}",
    )
    .unwrap();
    assert!(matches!(
        read(&Element::root(&document), Temporality::Nontemporal),
        Err(Refusal::Schema(violation)) if violation.rule() == "oneOf"
    ));
}

#[test]
fn a_key_sequence_strategy_the_schema_refuses_is_a_schema_violation() {
    let document = parallax_yaml_json::parse_yaml(
        "{name: id, type: int64, primaryKey: true, pkGeneration: {strategy: hilo, name: ids}}",
    )
    .unwrap();
    assert!(matches!(
        read(&Element::root(&document), Temporality::Nontemporal),
        Err(Refusal::Schema(violation)) if violation.rule() == "const"
    ));
}
