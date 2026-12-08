//! `Integer` and `JsonValue::numeric_cmp`, which compare numbers by value.

use std::cmp::Ordering;

use parallax_yaml_json::{Integer, JsonValue, parse_json};

fn number(text: &str) -> JsonValue {
    parse_json(text).unwrap()
}

fn integer(text: &str) -> Integer {
    match number(text) {
        JsonValue::Integer(integer) => integer,
        other => panic!("{other:?} is not an integer"),
    }
}

#[test]
fn integers_order_by_value_across_every_size() {
    let ascending = [
        "-100000000000000000000",
        "-99999999999999999999",
        "-9223372036854775809",
        "-9223372036854775808",
        "-1",
        "0",
        "9223372036854775807",
        "9223372036854775808",
        "9223372036854775809",
        "10000000000000000000",
    ]
    .map(integer);
    ascending.windows(2).for_each(|pair| {
        assert_eq!(
            pair[0].cmp(&pair[1]),
            Ordering::Less,
            "{} < {}",
            pair[0],
            pair[1]
        );
        assert_eq!(pair[1].partial_cmp(&pair[0]), Some(Ordering::Greater));
    });
    assert_eq!(integer("9223372036854775807").as_i64(), Some(i64::MAX));
    assert_eq!(Integer::from(-5), integer("-5"));
}

#[test]
fn an_integer_compares_exactly_with_a_float() {
    let cases = [
        (
            "9223372036854775808",
            "9.223372036854775808e18",
            Ordering::Equal,
        ),
        (
            "9223372036854775809",
            "9.223372036854775808e18",
            Ordering::Greater,
        ),
        (
            "-9223372036854775809",
            "-9.223372036854775808e18",
            Ordering::Less,
        ),
        ("3", "2.5", Ordering::Greater),
        ("-3", "-2.5", Ordering::Less),
        ("99999999999999999999", "0.5", Ordering::Greater),
        ("-99999999999999999999", "0.5", Ordering::Less),
        ("1", "1.0", Ordering::Equal),
        ("0", "-0.0", Ordering::Equal),
    ];
    for (integer, float, expected) in cases {
        assert_eq!(
            number(integer).numeric_cmp(&number(float)),
            Some(expected),
            "{integer} against {float}"
        );
        assert_eq!(
            number(float).numeric_cmp(&number(integer)),
            Some(expected.reverse()),
            "{float} against {integer}"
        );
    }
}

#[test]
fn infinities_bound_every_integer_and_nan_or_a_non_number_is_unordered() {
    let wide = number(&"9".repeat(400));
    assert_eq!(
        wide.numeric_cmp(&JsonValue::Float(f64::INFINITY)),
        Some(Ordering::Less)
    );
    assert_eq!(
        wide.numeric_cmp(&JsonValue::Float(f64::NEG_INFINITY)),
        Some(Ordering::Greater)
    );
    assert_eq!(wide.numeric_cmp(&JsonValue::Float(f64::NAN)), None);
    assert_eq!(wide.numeric_cmp(&JsonValue::Null), None);
    assert_eq!(
        JsonValue::Float(0.5).numeric_cmp(&JsonValue::Float(1.5)),
        Some(Ordering::Less)
    );
}
