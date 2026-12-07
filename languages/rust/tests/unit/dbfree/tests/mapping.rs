//! `Mapping`, the ordered map every reader builds.

use parallax_yaml_json::{Document, Mapping};

#[test]
fn a_mapping_refuses_the_first_repeated_key_and_names_its_position() {
    let repeated = Mapping::from_entries([
        ("a".to_owned(), Document::Null),
        ("b".to_owned(), Document::Null),
        ("a".to_owned(), Document::Bool(true)),
    ])
    .unwrap_err();
    assert_eq!((repeated.key(), repeated.position()), ("a", 2));
    assert_eq!(repeated.to_string(), "key \"a\" is repeated");
}

#[test]
fn a_mapping_answers_lookups_in_the_order_given() {
    let mapping = Mapping::from_entries([
        ("b".to_owned(), Document::Integer(1.into())),
        ("a".to_owned(), Document::Integer(2.into())),
    ])
    .unwrap();
    assert_eq!(mapping.get("a"), Some(&Document::Integer(2.into())));
    assert_eq!(mapping.get("c"), None);
    assert_eq!(mapping.len(), 2);
    assert!(!mapping.is_empty());
    assert!(Mapping::default().is_empty());
    assert_eq!(
        mapping.iter().map(|(key, _)| key).collect::<Vec<_>>(),
        ["b", "a"]
    );
}
