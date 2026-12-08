use std::error::Error;

use parallax_descriptor::{DescriptorError, Undiagnosed, diagnose_json, diagnose_yaml};

const TPCS_ROOT_WITH_TABLE: &str = "\
entities:
  - name: CardPayment
    table: cards
    inheritance: { role: concrete-subtype, parent: Payment }
  - name: Payment
    table: payments
    attributes:
      - { name: id, type: int64, primaryKey: true }
    inheritance: { strategy: table-per-concrete-subtype, role: root }
";

const TPCS_ROOT_WITH_TABLE_JSON: &str = r#"{"entity": {"name": "Payment", "table": "payments",
  "attributes": [{"name": "id", "type": "int64", "primaryKey": true}],
  "inheritance": {"strategy": "table-per-concrete-subtype", "role": "root"}}}"#;

fn code(text: &str) -> &'static str {
    diagnose_yaml(text).unwrap().code()
}

fn undiagnosed(text: &str) -> Undiagnosed {
    diagnose_yaml(text).unwrap_err()
}

#[test]
fn a_schema_valid_descriptor_is_diagnosed_by_formation() {
    assert_eq!(
        code(
            "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: string }] }\n"
        ),
        "metamodel-primary-key-missing"
    );
    let accepted = undiagnosed(
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: string, primaryKey: true }] }\n",
    );
    assert!(matches!(accepted, Undiagnosed::Accepted));
    assert_eq!(accepted.to_string(), "formation accepted the model");
    assert!(accepted.source().is_none());
}

#[test]
fn a_model_with_more_than_one_issue_has_no_single_diagnosis() {
    let several = undiagnosed(
        "entities:\n  - { name: A, table: a, attributes: [{ name: code, type: string }] }\n  - { name: B, table: b, attributes: [{ name: code, type: string }] }\n",
    );
    let Undiagnosed::Several(issues) = &several else {
        panic!("{several:?}");
    };
    assert_eq!(issues.iter().count(), 2);
    assert_eq!(several.to_string(), issues.to_string());
    assert!(several.source().is_some());
}

#[test]
fn an_admitted_family_shape_is_diagnosed_by_its_family_rule_in_either_format() {
    assert_eq!(
        code(TPCS_ROOT_WITH_TABLE),
        "inheritance-tpcs-abstract-table-forbidden"
    );
    // Alone, the root also has no concrete subtype, so formation answers
    // with two issues and the violation stays the schema's.
    assert!(matches!(
        diagnose_json(TPCS_ROOT_WITH_TABLE_JSON),
        Err(Undiagnosed::Descriptor(DescriptorError::Schema(_)))
    ));
    let json = TPCS_ROOT_WITH_TABLE_JSON.replace(
        r#"{"entity": {"#,
        r#"{"entities": [{"name": "CardPayment", "table": "cards", "inheritance": {"role": "concrete-subtype", "parent": "Payment"}}, {"#,
    ).replace("}}}", "}}]}");
    assert_eq!(
        diagnose_json(&json).unwrap().code(),
        "inheritance-tpcs-abstract-table-forbidden"
    );
}

#[test]
fn a_violation_outside_the_admitted_shapes_stays_a_schema_error() {
    for text in [
        // A violation of no entity.
        "entities: []\n",
        // A violation inside an entity's members.
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: text }] }\n",
        // An entity-level rule no family shape produces.
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: string, primaryKey: true }], persistence: sometimes }\n",
        // An entity key the schema does not know.
        "entities:\n  - { name: Tag, table: tags, colour: red, attributes: [{ name: code, type: string, primaryKey: true }] }\n",
        // An inheritance block missing its role.
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: string, primaryKey: true }], inheritance: { strategy: table-per-concrete-subtype } }\n",
        // An entity missing its attributes, which is no family rule.
        "entities:\n  - { name: Tag, table: tags }\n",
        // Two violations.
        "entities:\n  - { name: Tag, attributes: [{ name: code, type: string }] }\n  - { name: Tab, attributes: [{ name: code, type: string }] }\n",
        // A persistence a subtype repeats is root-owned, not an admitted shape.
        "\
entities:
  - name: Payment
    table: payments
    attributes: [{ name: id, type: int64, primaryKey: true }]
    inheritance: { strategy: table-per-hierarchy, role: root, tag: { column: kind } }
  - name: CardPayment
    persistence: read-only
    inheritance: { role: concrete-subtype, parent: Payment, tagValue: card }
",
    ] {
        let refusal = undiagnosed(text);
        let Undiagnosed::Descriptor(error @ DescriptorError::Schema(_)) = &refusal else {
            panic!("{text}: {refusal:?}");
        };
        assert_eq!(refusal.to_string(), error.to_string());
        assert!(refusal.source().is_some());
    }
}

#[test]
fn a_descriptor_an_earlier_phase_refuses_is_not_diagnosed() {
    assert!(matches!(
        undiagnosed("entities: [\n"),
        Undiagnosed::Descriptor(DescriptorError::Syntax(_))
    ));
    let value = undiagnosed(
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: 'numeric(2,5)' }] }\n",
    );
    assert!(
        matches!(value, Undiagnosed::Descriptor(DescriptorError::Value(_))),
        "{value:?}"
    );
}
