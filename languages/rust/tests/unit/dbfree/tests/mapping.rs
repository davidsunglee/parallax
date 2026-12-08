//! `Mapping`, the ordered map every reader builds.

use parallax_yaml_json::{JsonValue, Mapping};

#[test]
fn a_mapping_refuses_the_first_repeated_key_and_names_its_position() {
    let repeated = Mapping::from_entries([
        ("a".to_owned(), JsonValue::Null),
        ("b".to_owned(), JsonValue::Null),
        ("a".to_owned(), JsonValue::Bool(true)),
    ])
    .unwrap_err();
    assert_eq!((repeated.key(), repeated.position()), ("a", 2));
    assert_eq!(repeated.to_string(), "key \"a\" is repeated");
}

#[test]
fn a_mapping_answers_lookups_in_the_order_given() {
    let mapping = Mapping::from_entries([
        ("b".to_owned(), JsonValue::Integer(1.into())),
        ("a".to_owned(), JsonValue::Integer(2.into())),
    ])
    .unwrap();
    assert_eq!(mapping.get("a"), Some(&JsonValue::Integer(2.into())));
    assert_eq!(mapping.get("c"), None);
    assert_eq!(mapping.len(), 2);
    assert!(!mapping.is_empty());
    assert!(Mapping::default().is_empty());
    assert_eq!(
        mapping.iter().map(|(key, _)| key).collect::<Vec<_>>(),
        ["b", "a"]
    );
}
