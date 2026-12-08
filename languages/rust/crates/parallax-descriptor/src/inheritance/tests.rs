use parallax_core::{Inheritance, MisplacedFamilyFact};

use super::read;
use crate::element::{Element, ElementError};

#[test]
fn a_shape_the_schema_refuses_is_off_schema() {
    for yaml in [
        "{parent: Payment}",
        "{role: leaf}",
        "{role: root, strategy: table-per-hierarchy, tag: {}}",
        "{role: root, strategy: table-per-hierarchy}",
        "{role: root}",
        "{role: root, strategy: table-per-concrete-subtype, parent: Payment}",
        "{role: abstract-subtype, parent: Payment, tagValue: a}",
        "{role: abstract-subtype, parent: Payment, tag: {column: kind}}",
        "{role: concrete-subtype, parent: Payment, tag: {column: kind}}",
        "{role: concrete-subtype}",
    ] {
        let value = parallax_yaml_json::parse_yaml(yaml).unwrap();
        assert!(
            matches!(read(&Element::root(&value)), Err(ElementError::OffSchema)),
            "{yaml}"
        );
    }
}

#[test]
fn a_family_fact_the_closed_shape_has_no_place_for_is_carried_as_misplaced() {
    let read_yaml = |yaml| {
        let value = parallax_yaml_json::parse_yaml(yaml).unwrap();
        read(&Element::root(&value)).unwrap()
    };
    let (subtype, misplaced) =
        read_yaml("{role: abstract-subtype, parent: Payment, strategy: table-per-hierarchy}");
    assert!(matches!(subtype, Inheritance::AbstractSubtype { .. }));
    assert_eq!(misplaced, [MisplacedFamilyFact::SubtypeStrategy]);
    let (root, misplaced) =
        read_yaml("{role: root, strategy: table-per-concrete-subtype, tag: {column: kind}}");
    assert!(matches!(root, Inheritance::Root(_)));
    assert_eq!(misplaced, [MisplacedFamilyFact::TablePerConcreteSubtypeTag]);
}

#[test]
fn an_entity_whose_inheritance_the_schema_refuses_is_refused() {
    let descriptor = parallax_yaml_json::parse_yaml(
        "entity: {name: Card, inheritance: {role: concrete-subtype}}",
    )
    .unwrap();
    assert!(matches!(
        crate::entity::read_all(&Element::root(&descriptor)),
        Err(ElementError::OffSchema)
    ));
}
