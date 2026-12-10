use serde::de::Error as _;

use super::*;

#[test]
fn the_visitor_names_what_it_expects() {
    let numbers = RefCell::new(Vec::new().into_iter());
    let error = serde_json::Error::invalid_type(
        de::Unexpected::Bool(true),
        &ValueSeed { numbers: &numbers },
    );
    assert_eq!(
        error.to_string(),
        "invalid type: boolean `true`, expected a JSON value"
    );
}

#[test]
fn a_number_with_no_literal_left_is_refused() {
    let numbers = RefCell::new(Vec::new().into_iter());
    let seed = ValueSeed { numbers: &numbers };
    let error = seed.number::<serde_json::Error>().unwrap_err();
    assert_eq!(
        error.to_string(),
        "a number was read where no literal stands"
    );
}
