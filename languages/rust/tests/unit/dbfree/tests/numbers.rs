//! `Integer`, `Float` and `JsonValue::numeric_cmp`, which compare numbers by
//! value, and the written digits a float keeps.

use std::cmp::Ordering;

use parallax_yaml_json::{
    Float, Integer, JsonValue, from_value, parse_json, parse_yaml, to_json, to_yaml,
};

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
        wide.numeric_cmp(&JsonValue::Float(Float::from(f64::INFINITY))),
        Some(Ordering::Less)
    );
    assert_eq!(
        wide.numeric_cmp(&JsonValue::Float(Float::from(f64::NEG_INFINITY))),
        Some(Ordering::Greater)
    );
    assert_eq!(
        wide.numeric_cmp(&JsonValue::Float(Float::from(f64::NAN))),
        None
    );
    assert_eq!(wide.numeric_cmp(&JsonValue::Null), None);
    assert_eq!(
        JsonValue::Float(Float::from(0.5)).numeric_cmp(&JsonValue::Float(Float::from(1.5))),
        Some(Ordering::Less)
    );
}

#[test]
fn a_float_keeps_the_digits_its_binary64_could_misread_and_writes_them_back() {
    for (written, json, yaml) in [
        ("0.5", "0.5", "0.5"),
        ("2e3", "2000.0", "2000.0"),
        ("0.1", "0.1", "0.1"),
        (
            "0.10000000000000001",
            "0.10000000000000001",
            "0.10000000000000001",
        ),
        (
            "9007199254740993.0",
            "9007199254740993.0",
            "9007199254740993.0",
        ),
        (
            "1.0000000596046448E0",
            "1.0000000596046448E0",
            "1.0000000596046448e+0",
        ),
        ("-1.5e-7", "-1.5e-7", "-1.5e-7"),
    ] {
        let tree = number(written);
        assert_eq!(to_json(&tree).unwrap(), format!("{json}\n"), "{written}");
        assert_eq!(to_yaml(&tree), format!("{yaml}\n"), "{written}");
        assert_eq!(parse_yaml(&to_yaml(&tree)).unwrap(), tree, "{written}");
    }
    for (written, json) in [
        (".1", "0.1"),
        ("+007.10", "7.10"),
        ("1.e-1", "1.0e-1"),
        ("1e400", "1e400"),
    ] {
        let JsonValue::Float(float) = parse_yaml(written).unwrap() else {
            panic!("{written} is a float");
        };
        assert_eq!(float.to_string(), json, "{written}");
    }
}

#[test]
fn a_float_compares_by_its_binary64() {
    assert_eq!(number("0.1"), JsonValue::Float(Float::from(0.1)));
    assert_eq!(number("0.10000000000000001"), number("0.1"));
    assert_eq!(Float::from(0.25).to_string(), "0.25");
    assert_eq!(
        number("1e17").numeric_cmp(&number("100000000000000000")),
        Some(Ordering::Equal)
    );
}

#[test]
fn a_float_beyond_f64_reads_and_has_no_json_spelling() {
    let beyond = number("-1e400");
    let JsonValue::Float(float) = &beyond else {
        panic!("a float");
    };
    assert_eq!(float.to_f64(), f64::NEG_INFINITY);
    assert!(
        to_json(&beyond)
            .unwrap_err()
            .to_string()
            .contains("the float -1e400 has no JSON spelling")
    );
    assert_eq!(to_yaml(&beyond), "-1.0e+400\n");
}

#[test]
fn a_float_reads_into_a_float_type_from_its_digits() {
    assert_eq!(
        from_value::<f32>(&number("1.0000000596046448")).unwrap(),
        1.000_000_1
    );
    assert_eq!(from_value::<f32>(&number("0.5")).unwrap(), 0.5);
    assert_eq!(
        from_value::<f64>(&number("0.10000000000000001")).unwrap(),
        0.1
    );
    assert_eq!(from_value::<f64>(&number("7")).unwrap(), 7.0);
    assert_eq!(from_value::<f32>(&number("7")).unwrap(), 7.0);
}
