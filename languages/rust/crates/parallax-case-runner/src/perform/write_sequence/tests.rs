use parallax::{DomainModel, Value, Version};
use parallax_yaml_json::{Integer, JsonValue, parse_yaml};

use super::{Condition, Mutation, On, Write};
use crate::api_calls::Row;

fn model() -> DomainModel {
    parallax_descriptor::from_yaml(
        "entity:\n  name: Account\n  namespace: parallax.compatibility\n  table: account\n  attributes:\n    - { name: id, type: int64, primaryKey: true }\n    - { name: balance, type: 'numeric(18,2)' }\n    - { name: version, type: int32, optimisticLocking: true }\n",
    )
    .unwrap()
}

/// The row stating the fields `fields` spells.
fn stated(fields: &str) -> Row {
    let JsonValue::Mapping(fields) = parse_yaml(fields).unwrap() else {
        panic!("a row is a mapping");
    };
    Row::new(fields)
}

fn parse(fields: &str) -> Result<Vec<Write>, String> {
    let JsonValue::Mapping(fields) = parse_yaml(fields).unwrap() else {
        panic!("a submission is a mapping");
    };
    Write::parse(&model(), &fields)
}

#[test]
fn a_row_stating_a_revision_is_a_target_write_owing_no_read() {
    let stating = |revision: &str| {
        parse(&format!(
            "{{ mutation: replace, entity: parallax.compatibility.Account, \
             row: {{ id: 3, balance: '12.00' }}, ifVersion: {revision} }}"
        ))
    };
    for revision in ["1", "1.0"] {
        let [write] = <[Write; 1]>::try_from(stating(revision).unwrap()).unwrap();

        assert_eq!(write.mutation, Mutation::Replace);
        assert_eq!(
            write.condition,
            Some(Condition::Version("1".parse::<Version>().unwrap()))
        );
        assert_eq!(write.key_value(), Some(&Value::Int64(3)));
        assert!(!write.owes_a_read());
    }
    assert!(stating("1.5").is_err());
}

#[test]
fn a_write_settles_against_the_step_or_insertion_its_on_names() {
    let settling = |on: &str| {
        parse(&format!(
            "{{ mutation: delete, entity: parallax.compatibility.Account, row: {{ id: 3 }}, 'on': {on} }}"
        ))
    };
    for step in ["2", "2.0"] {
        let writes = settling(step).unwrap();
        assert!(matches!(writes[0].on, Some(On::Find(2))), "{step}");
    }
    let writes = settling("/scenario/0/write/1").unwrap();
    assert!(matches!(&writes[0].on, Some(On::Insert(pointer)) if pointer == "/scenario/0/write/1"));
    for neither in ["-1", "0.5", "true"] {
        assert!(settling(neither).is_err(), "{neither}");
    }
}

#[test]
fn an_observed_version_is_context_beside_the_row_and_no_field() {
    let writes = parse(
        "{ mutation: delete, entity: parallax.compatibility.Account, rows: [{ id: 1, observedVersion: 1 }, { id: 2, observedVersion: 4.0 }] }",
    )
    .unwrap();

    let observed: Vec<_> = writes.iter().map(|write| write.observed.clone()).collect();
    let version = |version: i64| Some(JsonValue::Integer(Integer::from(version)));
    assert_eq!(observed, [version(1), version(4)]);
    assert!(writes.iter().all(Write::owes_a_read));
    assert_eq!(writes[0].row, stated("{ id: 1 }"));
    assert_eq!(writes[0].assigned(), Row::default());
}

#[test]
fn a_literal_reaches_the_verb_as_written() {
    let [write] = <[Write; 1]>::try_from(
        parse("{ mutation: amend, entity: parallax.compatibility.Account, row: { id: bad-key, owner: Ada }, ifVersion: 1 }")
            .unwrap(),
    )
    .unwrap();

    assert_eq!(
        write.key_value(),
        Some(&Value::String("bad-key".to_owned()))
    );
    assert_eq!(write.row, stated("{ id: bad-key, owner: Ada }"));
    assert_eq!(write.assigned(), stated("{ owner: Ada }"));
}

#[test]
fn a_row_naming_neither_mutation_nor_entity_opens_the_default_write_root() {
    let [write] =
        <[Write; 1]>::try_from(parse("{ id: 7, balance: '5.00', version: 1 }").unwrap()).unwrap();

    assert_eq!(write.mutation, Mutation::Insert);
    assert_eq!(write.entity, "parallax.compatibility.Account");
    assert_eq!(write.row, stated("{ id: 7, balance: '5.00', version: 1 }"));
    assert_eq!(write.key_value(), Some(&Value::Int64(7)));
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

#[test]
fn a_bounded_form_is_its_verb_stating_its_until() {
    let [write] = <[Write; 1]>::try_from(
        parse("{ mutation: terminateUntil, entity: parallax.compatibility.Account, row: { id: 1 }, ifTxStart: '2024-01-01T00:00:00.000000Z', validFrom: '2024-02-01T00:00:00.000000Z', until: '2024-03-01T00:00:00.000000Z' }")
            .unwrap(),
    )
    .unwrap();

    assert_eq!(write.mutation, Mutation::Terminate);
    assert_eq!(
        write.condition,
        Some(Condition::TxStart("2024-01-01T00:00:00Z".parse().unwrap()))
    );
    assert_eq!(
        write.valid_from,
        Some("2024-02-01T00:00:00Z".parse().unwrap())
    );
    assert_eq!(write.until, Some("2024-03-01T00:00:00Z".parse().unwrap()));
    assert!(!write.owes_a_read());
    assert!(matches!(
        parse("{ mutation: amendUntil, entity: parallax.compatibility.Account, row: { id: 1 } }"),
        Err(message) if message.contains("until")
    ));
    assert!(matches!(
        parse("{ mutation: deleteUntil, entity: parallax.compatibility.Account, row: { id: 1 }, until: '2024-03-01T00:00:00.000000Z' }"),
        Err(message) if message.contains("deleteUntil")
    ));
    assert!(matches!(
        parse("{ mutation: amend, entity: parallax.compatibility.Account, row: { id: 1 }, ifVersion: 1, ifTxStart: '2024-01-01T00:00:00.000000Z' }"),
        Err(message) if message.contains("both")
    ));
}
