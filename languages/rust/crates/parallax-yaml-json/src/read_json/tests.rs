use serde::de::Error as _;

use super::*;

#[test]
fn the_visitor_names_what_it_expects() {
    let integers = RefCell::new(Vec::new().into_iter());
    let error = serde_json::Error::invalid_type(
        de::Unexpected::Bool(true),
        &DocumentSeed {
            integers: &integers,
        },
    );
    assert_eq!(
        error.to_string(),
        "invalid type: boolean `true`, expected a JSON value"
    );
}

#[test]
fn an_integer_with_no_literal_left_is_refused() {
    let integers = RefCell::new(Vec::new().into_iter());
    let seed = DocumentSeed {
        integers: &integers,
    };
    let error = seed.integer::<serde_json::Error>().unwrap_err();
    assert_eq!(
        error.to_string(),
        "an integer was read where no literal stands"
    );
}

#[test]
fn only_grammatical_integers_outside_strings_are_masked() {
    let text = r#"{"a1": [-0, 12, 1.5, 01, -, 2e3, "x\"7"], "b": -40}"#;
    let masked: Vec<&str> = integer_literals(text)
        .into_iter()
        .map(|range| &text[range])
        .collect();
    assert_eq!(masked, ["-0", "12", "-40"]);
    assert_eq!(
        mask(text, &integer_literals(text)),
        r#"{"a1": [0 , 0 , 1.5, 01, -, 2e3, "x\"7"], "b": 0  }"#
    );
    assert_eq!(string_length(br#""open"#), 5);
}
