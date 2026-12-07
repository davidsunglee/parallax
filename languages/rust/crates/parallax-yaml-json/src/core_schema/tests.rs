use super::*;

fn resolved(text: &str) -> Document {
    resolve_plain(text)
}

#[test]
fn null_and_boolean_take_only_the_core_spellings() {
    for text in NULL_WORDS {
        assert_eq!(resolved(text), Document::Null);
    }
    assert_eq!(resolved("True"), Document::Bool(true));
    assert_eq!(resolved("FALSE"), Document::Bool(false));
    for text in ["yes", "No", "on", "OFF", "y", "nULL", "tRUE"] {
        assert_eq!(resolved(text), Document::String(text.to_owned()));
    }
}

#[test]
fn integers_are_decimal_octal_or_hexadecimal() {
    assert_eq!(resolved("010"), Document::Integer(10.into()));
    assert_eq!(resolved("-17"), Document::Integer((-17).into()));
    assert_eq!(resolved("+3"), Document::Integer(3.into()));
    assert_eq!(resolved("0o17"), Document::Integer(15.into()));
    assert_eq!(resolved("0x1F"), Document::Integer(31.into()));
    assert_eq!(
        resolved("9223372036854775807"),
        Document::Integer(i64::MAX.into())
    );
    assert_eq!(
        resolved("-9223372036854775808"),
        Document::Integer(i64::MIN.into())
    );
    for text in ["0o18", "0x", "-0o7", "1_000", "1:30", "0b101", "+", "0xG"] {
        assert_eq!(resolved(text), Document::String(text.to_owned()), "{text}");
    }
}

#[test]
fn an_integer_beyond_i64_keeps_every_digit() {
    for (text, value) in [
        ("9223372036854775808", "9223372036854775808"),
        ("-9223372036854775809", "-9223372036854775809"),
        (
            "+000123456789012345678901234567890",
            "123456789012345678901234567890",
        ),
        ("0x8000000000000000", "9223372036854775808"),
        ("0o1777777777777777777777", "18446744073709551615"),
    ] {
        let Document::Integer(integer) = resolved(text) else {
            panic!("{text} is an integer");
        };
        assert_eq!(integer.to_string(), value, "{text}");
        assert_eq!(integer.as_i64(), None, "{text}");
    }
}

#[test]
fn floats_take_the_core_spellings() {
    for (text, value) in [
        ("1.5", 1.5),
        ("1.", 1.0),
        (".5", 0.5),
        ("-.5e3", -500.0),
        ("1e3", 1000.0),
        ("2E-2", 0.02),
        ("+1.0e+2", 100.0),
        (".inf", f64::INFINITY),
        ("-.Inf", f64::NEG_INFINITY),
        ("+.INF", f64::INFINITY),
    ] {
        assert_eq!(resolved(text), Document::Float(value), "{text}");
    }
    assert!(matches!(resolved(".NaN"), Document::Float(value) if value.is_nan()));
}

#[test]
fn near_floats_are_strings() {
    for text in [
        ".",
        "1.2.3",
        "e3",
        "1e",
        "1e+",
        "-.nan",
        "inf",
        "nan",
        ".infinity",
        "1,5",
        "1.5x",
        "..5",
        "1.e",
    ] {
        assert_eq!(resolved(text), Document::String(text.to_owned()), "{text}");
    }
}
