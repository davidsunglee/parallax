use parallax::{NeutralType, Value};
use parallax_core::{Bind, DatabaseError, NativeFailure, TemporalBound};
use parallax_fixture_db::Parameter;
use parallax_postgres::DIALECT;
use parallax_yaml_json::parse_yaml;

use super::{Kind, Outcome, Step, bind, crowded, emissions};
use crate::case::Authored;

fn step(blocks: bool) -> Step {
    Step {
        kind: Kind::Unobserved,
        statements: Vec::new(),
        blocks,
    }
}

#[test]
fn a_blocking_step_waits_alone() {
    let alone = vec![
        vec![(0, step(false))],
        vec![(1, step(true))],
        vec![(0, step(false))],
        vec![(1, step(false))],
    ];
    let beside_a_peer = vec![
        vec![(0, step(false))],
        vec![(0, step(false)), (1, step(true))],
    ];
    let beside_a_wait = vec![vec![(1, step(true))], vec![(0, step(true))]];

    assert_eq!(crowded(&alone), None);
    assert_eq!(crowded(&beside_a_peer), Some(1));
    assert_eq!(crowded(&beside_a_wait), Some(1));
}

#[test]
fn a_replay_presents_no_statement_after_the_one_that_raised() {
    let select = parse_yaml("{sql: {postgres: select 1}}").unwrap();
    let raised = DatabaseError::classify(
        &DIALECT,
        NativeFailure {
            code: Some("40P01"),
            ..NativeFailure::default()
        },
    );
    let asked = |statements| Step {
        kind: Kind::Unobserved,
        statements: vec![Authored::read(&select).unwrap(); statements],
        blocks: false,
    };
    let answered = |completed, raised| Outcome {
        completed,
        raised,
        ..Outcome::default()
    };
    let rounds = [vec![(0, asked(3)), (1, asked(2))], vec![(0, asked(1))]];
    let outcomes = [
        vec![(0, answered(1, Some(raised))), (1, answered(2, None))],
        vec![],
    ];

    let presented = emissions(&rounds, &outcomes);
    let pointers: Vec<_> = presented.iter().map(|it| it.pointer.as_str()).collect();
    assert_eq!(
        pointers,
        [
            "/when/concurrency/rounds/0/A/statements/0",
            "/when/concurrency/rounds/0/A/statements/1",
            "/when/concurrency/rounds/0/B/statements/0",
            "/when/concurrency/rounds/0/B/statements/1",
        ]
    );
}

#[test]
fn an_instant_parameter_binds_an_authored_infinity_as_an_open_end() {
    let literal = |text: &str| parse_yaml(text).unwrap();
    let instant = "2024-01-01T00:00:00Z".parse().unwrap();
    let timestamp = Some(Parameter::Scalar(NeutralType::Timestamp));
    let timestamps = Some(Parameter::Array(NeutralType::Timestamp));

    assert_eq!(
        bind(timestamp, &literal("infinity")),
        Some(Bind::TemporalBound(TemporalBound::Infinity))
    );
    assert_eq!(
        bind(timestamp, &literal("'2024-01-01T00:00:00.000000Z'")),
        Some(Bind::TemporalBound(TemporalBound::At(instant)))
    );
    assert_eq!(
        bind(timestamp, &literal("null")),
        Some(Bind::Scalar(Value::Null))
    );
    assert_eq!(
        bind(
            timestamps,
            &literal("['2024-01-01T00:00:00.000000Z', infinity]")
        ),
        Some(Bind::TemporalBounds(vec![
            TemporalBound::At(instant),
            TemporalBound::Infinity
        ]))
    );
    assert_eq!(
        bind(
            timestamps,
            &literal("['2024-01-01T00:00:00.000000Z', null]")
        ),
        Some(Bind::Array(
            NeutralType::Timestamp,
            vec![Value::Timestamp(instant), Value::Null]
        ))
    );
    assert_eq!(bind(timestamps, &literal("[infinity, null]")), None);
    assert_eq!(
        bind(
            Some(Parameter::Scalar(NeutralType::String)),
            &literal("infinity")
        ),
        Some(Bind::Scalar(Value::String("infinity".to_owned())))
    );
}
