use parallax::{DomainModel, Value, Version};
use parallax_yaml_json::{JsonValue, parse_yaml};

use super::{Mutation, Write};

fn model() -> DomainModel {
    parallax_descriptor::from_yaml(
        "entity:\n  name: Account\n  namespace: parallax.compatibility\n  table: account\n  attributes:\n    - { name: id, type: int64, primaryKey: true }\n    - { name: balance, type: 'numeric(18,2)' }\n    - { name: version, type: int32, optimisticLocking: true }\n",
    )
    .unwrap()
}

fn parse(fields: &str) -> Result<Vec<Write>, String> {
    let JsonValue::Mapping(fields) = parse_yaml(fields).unwrap() else {
        panic!("a submission is a mapping");
    };
    Write::parse(&model(), &fields)
}

#[test]
fn a_row_stating_a_revision_is_a_target_write_owing_no_read() {
    let [write] = <[Write; 1]>::try_from(
        parse("{ mutation: replace, entity: parallax.compatibility.Account, row: { id: 3, balance: '12.00' }, ifVersion: 1 }")
            .unwrap(),
    )
    .unwrap();

    assert_eq!(write.mutation, Mutation::Replace);
    assert_eq!(write.revision, Some("1".parse::<Version>().unwrap()));
    assert_eq!(write.key_value(), Some(&Value::Int64(3)));
    assert!(!write.owes_a_read());
}

#[test]
fn an_observed_version_is_context_beside_the_row_and_no_member() {
    let writes = parse(
        "{ mutation: delete, entity: parallax.compatibility.Account, rows: [{ id: 1, observedVersion: 1 }, { id: 2, observedVersion: 4 }] }",
    )
    .unwrap();

    let observed: Vec<_> = writes.iter().map(|write| write.observed.clone()).collect();
    assert_eq!(observed, [Some(Value::Int64(1)), Some(Value::Int64(4))]);
    assert!(
        writes
            .iter()
            .all(|write| write.row.len() == 1 && write.owes_a_read())
    );
}

#[test]
fn a_literal_no_member_holds_reaches_the_verb_as_written() {
    let [write] = <[Write; 1]>::try_from(
        parse("{ mutation: amend, entity: parallax.compatibility.Account, row: { id: bad-key, owner: Ada }, ifVersion: 1 }")
            .unwrap(),
    )
    .unwrap();

    assert_eq!(
        write.key_value(),
        Some(&Value::String("bad-key".to_owned()))
    );
    assert_eq!(
        write.row.last(),
        Some(&("owner".to_owned(), Value::String("Ada".to_owned())))
    );
}

#[test]
fn a_row_naming_neither_mutation_nor_entity_opens_the_default_write_root() {
    let [write] =
        <[Write; 1]>::try_from(parse("{ id: 7, balance: '5.00', version: 1 }").unwrap()).unwrap();

    assert_eq!(write.mutation, Mutation::Insert);
    assert_eq!(write.entity, "parallax.compatibility.Account");
    assert_eq!(write.row.len(), 3);
}

#[test]
fn a_submission_declares_the_refusal_its_verb_raises() {
    let [write] = <[Write; 1]>::try_from(
        parse("{ mutation: amend, entity: parallax.compatibility.Account, row: { id: 1 }, ifVersion: 2, expectError: write-precondition-failed }")
            .unwrap(),
    )
    .unwrap();

    assert_eq!(write.refusal.as_deref(), Some("write-precondition-failed"));
    assert!(matches!(
        parse("{ mutation: upsert, entity: parallax.compatibility.Account, row: { id: 1 } }"),
        Err(message) if message.contains("upsert")
    ));
}
