use serde::de::Error as _;

use super::*;

#[test]
fn the_visitor_names_what_it_expects() {
    let integers = RefCell::new(Vec::new().into_iter());
    let error = serde_json::Error::invalid_type(
        de::Unexpected::Bool(true),
        &ValueSeed {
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
    let seed = ValueSeed {
        integers: &integers,
    };
    let error = seed.integer::<serde_json::Error>().unwrap_err();
    assert_eq!(
        error.to_string(),
        "an integer was read where no literal stands"
    );
}
