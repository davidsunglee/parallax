use parallax_core::NeutralType;
use parallax_yaml_json::JsonValue;

use super::{SCALARS, read, write};
use crate::element::{Element, ElementError};

fn read_value(value: &JsonValue) -> Result<NeutralType, Vec<&'static str>> {
    read(&Element::root(value)).map_err(|error| match error {
        ElementError::OffSchema => panic!("{value:?} is off-schema"),
        ElementError::Violations(first, rest) => [first]
            .iter()
            .chain(&rest)
            .map(crate::violation::Violation::rule)
            .collect(),
    })
}

#[test]
fn every_spelling_round_trips() {
    let types = SCALARS
        .iter()
        .map(|&(neutral_type, _)| neutral_type)
        .chain(NeutralType::numeric(18, 2))
        .chain(NeutralType::numeric(1, 0));
    for neutral_type in types {
        assert_eq!(read_value(&write(neutral_type)), Ok(neutral_type));
    }
}

#[test]
fn a_type_that_is_not_text_is_off_schema() {
    assert!(matches!(
        read(&Element::root(&JsonValue::Integer(1.into()))),
        Err(ElementError::OffSchema)
    ));
}
