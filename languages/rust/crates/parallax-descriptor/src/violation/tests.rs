use std::collections::HashSet;

use super::*;

fn name(text: &str) -> PathSegment {
    PathSegment::Name(text.to_owned())
}

fn violation(path: Vec<PathSegment>, rule: &'static str) -> Violation {
    Violation::new(path, rule, format!("{rule} broken"))
}

#[test]
fn identity_is_path_and_rule_and_never_the_message() {
    let first = Violation::new(vec![name("entity")], "required", "one".to_owned());
    let second = Violation::new(vec![name("entity")], "required", "two".to_owned());
    assert_eq!(first, second);
    assert_eq!(HashSet::from([first.clone(), second]).len(), 1);
    assert_ne!(first, violation(vec![name("entity")], "type"));
    assert_ne!(first, violation(vec![name("entities")], "required"));
    assert_eq!(first.message(), "one");
}

#[test]
fn canonical_order_puts_a_prefix_first_then_orders_segments_then_rules() {
    let shuffled = vec![
        violation(vec![name("entities"), PathSegment::Index(1)], "required"),
        violation(
            vec![name("entities"), PathSegment::Index(0), name("persistence")],
            "enum",
        ),
        violation(vec![name("entities"), PathSegment::Index(10)], "required"),
        violation(vec![name("entities"), PathSegment::Index(0)], "type"),
        violation(vec![name("entities"), PathSegment::Index(0)], "oneOf"),
        violation(
            vec![name("entities"), PathSegment::Index(0), name("attributes")],
            "type",
        ),
        violation(Vec::new(), "oneOf"),
        violation(vec![name("entities"), PathSegment::Index(2)], "required"),
        violation(vec![name("Z")], "type"),
    ];
    let ordered = Violations::from_unordered(shuffled).unwrap();
    let identities: Vec<(String, &str)> = ordered
        .iter()
        .map(|violation| {
            let rendered = violation.to_string();
            let path = rendered.split_once(' ').unwrap().0.to_owned();
            (path, violation.rule())
        })
        .collect();
    assert_eq!(
        identities,
        [
            ("$".to_owned(), "oneOf"),
            ("$.Z".to_owned(), "type"),
            ("$.entities[0]".to_owned(), "oneOf"),
            ("$.entities[0]".to_owned(), "type"),
            ("$.entities[0].attributes".to_owned(), "type"),
            ("$.entities[0].persistence".to_owned(), "enum"),
            ("$.entities[1]".to_owned(), "required"),
            ("$.entities[2]".to_owned(), "required"),
            ("$.entities[10]".to_owned(), "required"),
        ]
    );
}

#[test]
fn names_order_by_codepoint() {
    let ordered = Violations::from_unordered([
        violation(vec![name("é")], "type"),
        violation(vec![name("z")], "type"),
    ])
    .unwrap();
    assert_eq!(
        ordered.iter().map(Violation::path).collect::<Vec<_>>(),
        [[name("z")], [name("é")]]
    );
}

#[test]
fn duplicates_collapse_to_the_first_given() {
    let violations = Violations::from_unordered([
        Violation::new(vec![name("entity")], "required", "name".to_owned()),
        Violation::new(vec![name("entity")], "required", "table".to_owned()),
    ])
    .unwrap();
    let kept: Vec<Violation> = violations.into_iter().collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].message(), "name");
}

#[test]
fn no_violations_make_no_set_and_a_given_first_always_makes_one() {
    assert!(Violations::from_unordered(Vec::new()).is_none());
    let first = violation(vec![name("b")], "type");
    let violations = Violations::from_nonempty(
        first,
        [
            violation(vec![name("a")], "type"),
            violation(vec![name("b")], "type"),
        ],
    );
    assert_eq!(
        (&violations)
            .into_iter()
            .map(Violation::path)
            .collect::<Vec<_>>(),
        [[name("a")], [name("b")]]
    );
}

#[test]
fn display_writes_the_path_rule_and_message() {
    let violation = Violation::new(
        vec![
            name("entity"),
            name("attributes"),
            PathSegment::Index(1),
            name("type"),
        ],
        "not",
        "json is not declarable".to_owned(),
    );
    assert_eq!(
        violation.to_string(),
        "$.entity.attributes[1].type not: json is not declarable"
    );
}
