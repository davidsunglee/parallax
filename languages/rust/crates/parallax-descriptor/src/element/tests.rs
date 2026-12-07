use parallax_core::PersistenceMode;
use parallax_yaml_json::{Document, Mapping};

use super::{Element, Read, Refusal, both};
use crate::error::DescriptorError;

fn document(entries: Vec<(&str, Document)>) -> Document {
    Document::Mapping(
        Mapping::from_entries(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value)),
        )
        .unwrap(),
    )
}

fn schema_rule<T>(read: Read<T>) -> Option<&'static str> {
    read.err().and_then(|refusal| match refusal {
        Refusal::Schema(violation) => Some(violation.rule()),
        Refusal::Value(..) => None,
    })
}

fn value_rules<T>(read: Read<T>) -> Vec<&'static str> {
    read.err()
        .into_iter()
        .flat_map(|refusal| match refusal {
            Refusal::Schema(_) => Vec::new(),
            Refusal::Value(first, rest) => [first].into_iter().chain(rest).collect(),
        })
        .map(|violation| violation.rule())
        .collect()
}

/// The accessors meet only schema-checked documents, so each miss is the
/// schema rule the document breaks rather than a panic.
#[test]
fn an_accessor_that_meets_what_the_schema_refuses_reports_a_schema_violation() {
    let scalar = Document::Integer(0.into());
    let root = Element::root(&scalar);
    assert_eq!(schema_rule(root.optional_at("name")), Some("type"));
    let wrong = document(vec![
        ("name", Document::Integer(1.into())),
        ("flag", Document::Integer(1.into())),
        ("count", Document::String("1".to_owned())),
        ("zero", Document::Integer(0.into())),
        ("wide", Document::Integer(2_147_483_648.into())),
        (
            "vast",
            parallax_yaml_json::parse_yaml("99999999999999999999").unwrap(),
        ),
        (
            "abyss",
            parallax_yaml_json::parse_yaml("-99999999999999999999").unwrap(),
        ),
        ("items", Document::Bool(true)),
        ("persistence", Document::String("write-only".to_owned())),
    ]);
    let root = Element::root(&wrong);
    assert_eq!(schema_rule(root.at("missing")), Some("required"));
    assert_eq!(schema_rule(root.text("name")), Some("type"));
    assert_eq!(schema_rule(root.flag("flag")), Some("type"));
    assert_eq!(schema_rule(root.optional_length("count")), Some("type"));
    assert_eq!(schema_rule(root.optional_length("zero")), Some("minimum"));
    assert_eq!(schema_rule(root.optional_length("wide")), Some("maximum"));
    assert_eq!(schema_rule(root.optional_length("vast")), Some("maximum"));
    assert_eq!(schema_rule(root.optional_length("abyss")), Some("minimum"));
    assert_eq!(
        schema_rule(root.each("items", Element::as_text)),
        Some("type")
    );
    assert_eq!(
        schema_rule(root.word::<PersistenceMode>("persistence")),
        Some("enum")
    );
}

#[test]
fn value_refusals_gather_and_a_schema_refusal_wins() {
    let value = |rule| -> Read<()> {
        Err(Element::root(&Document::Null).value_refusal(rule, String::new()))
    };
    let gathered = both(value("first"), both(value("second"), value("third")));
    assert_eq!(value_rules(gathered), ["first", "second", "third"]);

    let schema = || -> Read<()> { Element::root(&Document::Null).at("name").map(|_| ()) };
    assert_eq!(schema_rule(both(value("first"), schema())), Some("type"));
    assert_eq!(value_rules(both(value("first"), schema())), [""; 0]);
    assert_eq!(schema_rule(value("first")), None);
    assert_eq!(
        schema_rule(both(schema(), Ok::<(), Refusal>(()))),
        Some("type")
    );
    let error = DescriptorError::from(schema().unwrap_err());
    assert_eq!(error.code(), "descriptor-schema-invalid");
}

#[test]
fn each_gathers_the_refusals_of_every_item() {
    let items = document(vec![(
        "items",
        Document::Sequence(vec![
            Document::String("a".to_owned()),
            Document::Integer(1.into()),
            Document::Integer(2.into()),
        ]),
    )]);
    let read = Element::root(&items).each("items", |item| match item.as_text() {
        Ok(text) => Ok(text),
        Err(_) => Err(item.value_refusal("not-text", String::new())),
    });
    assert_eq!(value_rules(read), ["not-text", "not-text"]);
}
