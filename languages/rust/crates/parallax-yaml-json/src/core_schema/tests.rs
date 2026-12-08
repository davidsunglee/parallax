use super::*;

fn resolved(text: &str) -> JsonValue {
    resolve_plain(text)
}

#[test]
fn null_and_boolean_take_only_the_core_spellings() {
    for text in NULL_WORDS {
        assert_eq!(resolved(text), JsonValue::Null);
    }
    assert_eq!(resolved("True"), JsonValue::Bool(true));
    assert_eq!(resolved("FALSE"), JsonValue::Bool(false));
    for text in ["yes", "No", "on", "OFF", "y", "nULL", "tRUE"] {
        assert_eq!(resolved(text), JsonValue::String(text.to_owned()));
    }
}

#[test]
fn integers_are_decimal_octal_or_hexadecimal() {
    assert_eq!(resolved("010"), JsonValue::Integer(10.into()));
    assert_eq!(resolved("-17"), JsonValue::Integer((-17).into()));
    assert_eq!(resolved("+3"), JsonValue::Integer(3.into()));
    assert_eq!(resolved("0o17"), JsonValue::Integer(15.into()));
    assert_eq!(resolved("0x1F"), JsonValue::Integer(31.into()));
    assert_eq!(
        resolved("9223372036854775807"),
        JsonValue::Integer(i64::MAX.into())
    );
    assert_eq!(
        resolved("-9223372036854775808"),
        JsonValue::Integer(i64::MIN.into())
    );
    for text in ["0o18", "0x", "-0o7", "1_000", "1:30", "0b101", "+", "0xG"] {
        assert_eq!(resolved(text), JsonValue::String(text.to_owned()), "{text}");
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
        assert_eq!(resolved(text), JsonValue::Float(value), "{text}");
    }
    assert!(matches!(resolved(".NaN"), JsonValue::Float(value) if value.is_nan()));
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
        assert_eq!(resolved(text), JsonValue::String(text.to_owned()), "{text}");
    }
}
