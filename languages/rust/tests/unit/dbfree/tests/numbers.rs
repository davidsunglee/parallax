//! `Integer` and `Document::numeric_cmp`, which compare numbers by value.

use std::cmp::Ordering;

use parallax_yaml_json::{Document, Integer, parse_json, parse_yaml};

fn number(text: &str) -> Document {
    parse_json(text).unwrap()
}

fn integer(text: &str) -> Integer {
    match number(text) {
        Document::Integer(integer) => integer,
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
        wide.numeric_cmp(&Document::Float(f64::INFINITY)),
        Some(Ordering::Less)
    );
    assert_eq!(
        wide.numeric_cmp(&Document::Float(f64::NEG_INFINITY)),
        Some(Ordering::Greater)
    );
    assert_eq!(wide.numeric_cmp(&Document::Float(f64::NAN)), None);
    assert_eq!(wide.numeric_cmp(&Document::Null), None);
    assert_eq!(
        Document::Float(0.5).numeric_cmp(&Document::Float(1.5)),
        Some(Ordering::Less)
    );
}

#[test]
fn a_long_integer_keeps_every_digit_in_each_radix() {
    let decimal = format!("7{}", "0".repeat(199_999));
    assert_eq!(integer(&decimal).to_string(), decimal);
    let hexadecimal = match parse_yaml(&format!("0x1{}", "0".repeat(24))).unwrap() {
        Document::Integer(integer) => integer,
        other => panic!("{other:?} is not an integer"),
    };
    assert_eq!(hexadecimal.to_string(), "79228162514264337593543950336");
}
