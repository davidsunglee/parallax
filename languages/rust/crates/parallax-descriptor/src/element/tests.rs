use parallax_core::PersistenceMode;
use parallax_yaml_json::{JsonValue, Mapping};

use super::{Element, ElementError, ElementResult, both};
use crate::violation::Violation;

fn mapping(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Mapping(
        Mapping::from_entries(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value)),
        )
        .unwrap(),
    )
}

fn off_schema<T>(result: ElementResult<T>) -> bool {
    result.is_err_and(|error| error.violations().is_none())
}

fn violation_rules<T>(result: ElementResult<T>) -> Vec<&'static str> {
    result
        .err()
        .and_then(ElementError::violations)
        .map_or_else(Vec::new, |violations| {
            violations.iter().map(Violation::rule).collect()
        })
}

/// The family diagnosis reads descriptors the schema refuses, so each miss
/// is an error rather than a panic.
#[test]
fn an_accessor_that_meets_what_the_schema_refuses_reports_off_schema() {
    let scalar = JsonValue::Integer(0.into());
    assert!(off_schema(Element::root(&scalar).optional_at("name")));
    let wrong = mapping(vec![
        ("name", JsonValue::Integer(1.into())),
        ("flag", JsonValue::Integer(1.into())),
        ("count", JsonValue::String("1".to_owned())),
        ("zero", JsonValue::Integer(0.into())),
        ("wide", JsonValue::Integer(2_147_483_648.into())),
        (
            "vast",
            parallax_yaml_json::parse_yaml("99999999999999999999").unwrap(),
        ),
        ("items", JsonValue::Bool(true)),
        ("persistence", JsonValue::String("write-only".to_owned())),
    ]);
    let root = Element::root(&wrong);
    assert!(off_schema(root.at("missing")));
    assert!(off_schema(root.text("name")));
    assert!(off_schema(root.flag("flag")));
    assert!(off_schema(root.optional_length("count")));
    assert!(off_schema(root.optional_length("zero")));
    assert!(off_schema(root.optional_length("wide")));
    assert!(off_schema(root.optional_length("vast")));
    assert!(off_schema(root.optional_integer("zero", 1, i64::MAX)));
    assert!(off_schema(root.each("items", Element::as_text)));
    assert!(off_schema(root.word::<PersistenceMode>("persistence")));
}

#[test]
fn violations_gather_and_an_off_schema_shape_wins() {
    let violation = |rule| -> ElementResult<()> {
        Err(Element::root(&JsonValue::Null).value_violation(rule, String::new()))
    };
    let gathered = both(
        violation("first"),
        both(violation("second"), violation("third")),
    );
    assert_eq!(violation_rules(gathered), ["first", "second", "third"]);

    let off = || -> ElementResult<()> { Err(ElementError::OffSchema) };
    assert!(off_schema(both(violation("first"), off())));
    assert!(off_schema(both(off(), violation("first"))));
    assert!(off_schema(both(off(), Ok::<(), ElementError>(()))));
}

#[test]
fn each_gathers_the_violations_of_every_item() {
    let items = mapping(vec![(
        "items",
        JsonValue::Sequence(vec![
            JsonValue::String("a".to_owned()),
            JsonValue::Integer(1.into()),
            JsonValue::Integer(2.into()),
        ]),
    )]);
    let read = Element::root(&items).each("items", |item| match item.as_text() {
        Ok(text) => Ok(text),
        Err(_) => Err(item.value_violation("not-text", String::new())),
    });
    assert_eq!(violation_rules(read), ["not-text", "not-text"]);
}
