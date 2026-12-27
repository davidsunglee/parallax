use parallax::{NeutralType, TemporalBound, Timestamp, Value};
use parallax_yaml_json::{Float, Integer, JsonValue};

use super::{Cell, carried, cell, stored};

#[test]
fn an_integer_is_carried_only_by_a_field_of_its_width() {
    let hundred = JsonValue::Integer(Integer::from(100_i64));
    let (narrow, wide) = (Value::Int32(100), Value::Int64(100));
    for (declared, held, other) in [
        (NeutralType::Int32, &narrow, &wide),
        (NeutralType::Int64, &wide, &narrow),
    ] {
        assert_eq!(carried(declared, held).as_ref(), Ok(&hundred));
        assert!(carried(declared, other).is_err(), "{other:?}");
    }
}

#[test]
fn a_stored_cell_reads_back_as_its_canonical_literal() {
    let string = |text: &str| JsonValue::String(text.to_owned());
    for (declared, text, literal) in [
        (
            NeutralType::Float32,
            "1.5",
            JsonValue::Float(Float::from(1.5)),
        ),
        (
            NeutralType::Float32,
            "1.1",
            JsonValue::Float(Float::from(1.1)),
        ),
        (
            NeutralType::Float64,
            "0.1",
            JsonValue::Float(Float::from(0.1)),
        ),
        (
            NeutralType::Timestamp,
            "2024-01-05T12:34:56.100000Z",
            string("2024-01-05T12:34:56.100000Z"),
        ),
        (
            NeutralType::Time,
            "12:34:56.100000",
            string("12:34:56.100000"),
        ),
        (NeutralType::Time, "12:34:56.000000", string("12:34:56")),
        (NeutralType::Timestamp, "infinity", string("infinity")),
    ] {
        assert_eq!(stored(declared, Some(text)), Some(literal), "{text}");
    }
    assert_eq!(stored(NeutralType::Int64, Some("infinity")), None);
}

#[test]
fn an_axis_end_reads_as_a_bound_and_every_other_instant_as_a_value() {
    let model = parallax_descriptor::from_yaml(
        "entity:\n  name: Balance\n  namespace: parallax.compatibility\n  table: balance\n  temporality: transaction-time\n  attributes:\n    - { name: id, type: int64, primaryKey: true }\n    - { name: openedAt, type: timestamp }\n",
    )
    .unwrap();
    let entity = model.entities().next().unwrap();
    let read = |name: &str, literal: &str| {
        cell(
            entity,
            entity.attribute(name).unwrap(),
            &JsonValue::String(literal.to_owned()),
        )
    };
    let instant: Timestamp = "2024-01-01T00:00:00Z".parse().unwrap();

    assert_eq!(
        read("txEnd", "infinity"),
        Some(Cell::End(TemporalBound::Infinity))
    );
    assert_eq!(
        read("txEnd", "2024-01-01T00:00:00.000000Z"),
        Some(Cell::End(TemporalBound::At(instant)))
    );
    assert_eq!(
        read("txStart", "2024-01-01T00:00:00.000000Z"),
        Some(Cell::Value(Value::Timestamp(instant)))
    );
    assert_eq!(read("txStart", "infinity"), None);
    assert_eq!(read("openedAt", "infinity"), None);
    assert_eq!(
        cell(entity, entity.attribute("txEnd").unwrap(), &JsonValue::Null),
        Some(Cell::Value(Value::Null))
    );
    assert_eq!(
        Cell::End(TemporalBound::Infinity).literal(),
        JsonValue::String("infinity".to_owned())
    );
}
