use parallax_core::NeutralType;
use parallax_yaml_json::Document;

use super::{SCALARS, read, write};
use crate::element::{Element, Refusal};

fn read_document(document: &Document) -> Result<NeutralType, Vec<&'static str>> {
    read(&Element::root(document)).map_err(|refusal| match refusal {
        Refusal::Schema(violation) => vec![violation.rule()],
        Refusal::Value(first, rest) => [first]
            .iter()
            .chain(&rest)
            .map(crate::violation::Violation::rule)
            .collect(),
    })
}

fn spelled(spelling: &str) -> Result<NeutralType, Vec<&'static str>> {
    read_document(&Document::String(spelling.to_owned()))
}

#[test]
fn every_spelling_round_trips() {
    let types = SCALARS
        .iter()
        .map(|&(neutral_type, _)| neutral_type)
        .chain(NeutralType::numeric(18, 2))
        .chain(NeutralType::numeric(1, 0));
    for neutral_type in types {
        assert_eq!(read_document(&write(neutral_type)), Ok(neutral_type));
    }
}

#[test]
fn a_type_that_is_not_text_is_a_schema_violation() {
    assert_eq!(
        read_document(&Document::Integer(1.into())),
        Err(vec!["type"])
    );
}

#[test]
fn non_canonical_or_unbounded_numerics_are_value_violations() {
    for spelling in [
        "numeric(0,9)",
        "numeric(2,5)",
        "numeric(09,2)",
        "numeric(1,+0)",
        "numeric(99999999999,2)",
        "numeric(18)",
        "decimal",
    ] {
        assert_eq!(
            spelled(spelling),
            Err(vec!["type-spelling-invalid"]),
            "{spelling}"
        );
    }
}

#[test]
fn a_non_string_spelling_is_a_schema_violation() {
    let document = Document::Integer(1.into());
    assert!(matches!(
        read(&Element::root(&document)),
        Err(Refusal::Schema(violation)) if violation.rule() == "type"
    ));
}
