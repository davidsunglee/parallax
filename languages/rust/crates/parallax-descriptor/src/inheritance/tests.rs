use parallax_core::{Inheritance, MisplacedFamilyFact};

use super::read;
use crate::element::{Element, Refusal};

fn refused(yaml: &str) -> (String, &'static str) {
    let document = parallax_yaml_json::parse_yaml(yaml).unwrap();
    match read(&Element::root(&document)) {
        Err(Refusal::Schema(violation)) => (violation.message().to_owned(), violation.rule()),
        other => panic!("{yaml}: {other:?}"),
    }
}

#[test]
fn a_shape_the_schema_refuses_is_a_schema_violation() {
    for (yaml, rule, message) in [
        ("{parent: Payment}", "required", "role is required"),
        ("{role: leaf}", "enum", "leaf is not a word of role"),
        (
            "{role: root, strategy: table-per-hierarchy, tag: {}}",
            "required",
            "column",
        ),
        (
            "{role: root, strategy: table-per-hierarchy}",
            "required",
            "tag is required",
        ),
        ("{role: root}", "required", "strategy is required"),
        (
            "{role: root, strategy: table-per-concrete-subtype, parent: Payment}",
            "not",
            "the role root does not",
        ),
        (
            "{role: abstract-subtype, parent: Payment, tagValue: a}",
            "not",
            "the role abstract-subtype does not",
        ),
        (
            "{role: abstract-subtype, parent: Payment, tag: {column: kind}}",
            "not",
            "role abstract-subtype does not",
        ),
        (
            "{role: concrete-subtype, parent: Payment, tag: {column: kind}}",
            "not",
            "role concrete-subtype does not",
        ),
        ("{role: concrete-subtype}", "required", "parent is required"),
    ] {
        let (found_message, found_rule) = refused(yaml);
        assert_eq!(found_rule, rule, "{yaml}");
        assert!(found_message.contains(message), "{yaml}: {found_message}");
    }
}

#[test]
fn a_family_fact_the_closed_shape_has_no_place_for_is_carried_as_misplaced() {
    let read_yaml = |yaml| {
        let document = parallax_yaml_json::parse_yaml(yaml).unwrap();
        read(&Element::root(&document)).unwrap()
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
    let document = parallax_yaml_json::parse_yaml(
        "entity: {name: Card, inheritance: {role: concrete-subtype}}",
    )
    .unwrap();
    assert!(matches!(
        crate::entity::read_all(&Element::root(&document)),
        Err(Refusal::Schema(violation)) if violation.rule() == "required"
    ));
}
