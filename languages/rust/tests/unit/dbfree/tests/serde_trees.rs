//! A tree built from and read into serde types: `to_value`, `from_value`
//! and the tree's own `Serialize`, and core's literal and value codec over
//! them.

use std::collections::BTreeMap;

use parallax_core::{Literal, LiteralRefusal, NeutralType, Numeric, Value};
use parallax_yaml_json::{
    Integer, JsonValue, from_value, parse_json, parse_yaml, to_json, to_value,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Shape {
    Empty,
    Wrapped(i32),
    Pair(u8, bool),
    Named { side: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Wrapper(u128);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Every {
    text: String,
    small: i8,
    wide: u64,
    widest: i128,
    narrow: f32,
    maybe: Option<String>,
    present: Option<Wrapper>,
    unit: (),
    shapes: Vec<Shape>,
    keyed: BTreeMap<String, char>,
}

fn every() -> Every {
    Every {
        text: "Ada".to_owned(),
        small: -3,
        wide: u64::MAX,
        widest: i128::MIN,
        narrow: 0.1,
        maybe: None,
        present: Some(Wrapper(u128::MAX)),
        unit: (),
        shapes: vec![
            Shape::Empty,
            Shape::Wrapped(7),
            Shape::Pair(1, true),
            Shape::Named { side: 2.5 },
        ],
        keyed: BTreeMap::from([("a".to_owned(), 'z')]),
    }
}

#[test]
fn a_value_survives_a_tree_and_its_json() {
    let tree = to_value(&every()).unwrap();
    assert_eq!(from_value::<Every>(&tree).unwrap(), every());
    let reread = parse_json(&to_json(&tree).unwrap()).unwrap();
    assert_eq!(from_value::<Every>(&reread).unwrap(), every());
}

#[test]
fn a_tree_spells_values_as_json_does() {
    let tree = to_value(&every()).unwrap();
    let JsonValue::Mapping(fields) = &tree else {
        panic!("a struct is a mapping, not {tree:?}");
    };
    let json = |text: &str| parse_json(text).unwrap();
    assert_eq!(fields.get("narrow"), Some(&JsonValue::Float(0.1)));
    assert_eq!(fields.get("maybe"), Some(&JsonValue::Null));
    assert_eq!(fields.get("unit"), Some(&JsonValue::Null));
    assert_eq!(
        fields.get("present"),
        Some(&json("340282366920938463463374607431768211455"))
    );
    assert_eq!(fields.get("wide"), Some(&json("18446744073709551615")));
    assert_eq!(
        fields.get("widest"),
        Some(&json("-170141183460469231731687303715884105728"))
    );
    assert_eq!(
        fields.get("shapes"),
        Some(&json(
            r#"["Empty", {"Wrapped": 7}, {"Pair": [1, true]}, {"Named": {"side": 2.5}}]"#
        ))
    );
}

#[test]
fn a_tree_of_any_integer_serializes_and_reads_back() {
    let wide =
        parse_json("[-99999999999999999999999999999999999999999, 18446744073709551616]").unwrap();
    assert_eq!(to_value(&wide).unwrap(), wide);
    let JsonValue::Sequence(items) = &wide else {
        panic!("a sequence");
    };
    assert_eq!(from_value::<u128>(&items[1]).unwrap(), 1 << 64);
    assert!(
        from_value::<i128>(&items[0])
            .unwrap_err()
            .to_string()
            .contains("beyond 128 bits")
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Code(u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Side {
    Left,
    Right,
}

#[test]
fn a_map_keyed_by_any_type_a_key_spells_reads_back_from_its_tree() {
    fn survives<K: Serialize + for<'de> Deserialize<'de> + Ord + std::fmt::Debug>(
        keys: impl IntoIterator<Item = K>,
    ) {
        let map: BTreeMap<K, String> = keys
            .into_iter()
            .map(|key| (key, "named".to_owned()))
            .collect();
        let tree = to_value(&map).unwrap();
        assert_eq!(from_value::<BTreeMap<K, String>>(&tree).unwrap(), map);
    }
    survives([-1_i32, 7]);
    survives([u128::MAX]);
    survives([true, false]);
    survives(['k']);
    survives([Code(404)]);
    survives([Side::Left, Side::Right]);
    let worded = parse_json(r#"{"one": "named"}"#).unwrap();
    assert!(from_value::<BTreeMap<i32, String>>(&worded).is_err());
}

/// A map that writes `key` twice.
struct Repeated(&'static str);

impl Serialize for Repeated {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map([(self.0, 1), (self.0, 2)])
    }
}

#[test]
fn a_tree_refuses_what_it_cannot_hold_and_a_type_refuses_what_it_does_not_read() {
    assert!(to_value(&BTreeMap::from([((1, 2), "pair")])).is_err());
    assert!(
        to_value(&Repeated("a"))
            .unwrap_err()
            .to_string()
            .contains("repeated")
    );
    let extra = parse_yaml("{text: Ada, extra: 1}").unwrap();
    assert!(
        from_value::<Every>(&extra)
            .unwrap_err()
            .to_string()
            .contains("unknown field `extra`")
    );
    for (text, refused) in [
        ("{Empty: null, Wrapped: 1}", "holds one entry"),
        ("[Empty]", "a string or a mapping of one entry"),
        ("{Pair: [1]}", "invalid length"),
    ] {
        let error = from_value::<Shape>(&parse_yaml(text).unwrap()).unwrap_err();
        assert!(error.to_string().contains(refused), "{text}: {error}");
    }
    assert_eq!(
        from_value::<Shape>(&parse_yaml("{Empty: null}").unwrap()).unwrap(),
        Shape::Empty
    );
    let long = parse_yaml("[1, 2, 3]").unwrap();
    assert!(from_value::<(i32, i32)>(&long).is_err());
    assert!(from_value::<BTreeMap<String, i32>>(&JsonValue::Null).is_err());
}

#[test]
fn a_managed_value_serializes_as_its_canonical_wire_literal() {
    let numeric: Numeric = "10.50".parse().unwrap();
    for (value, literal) in [
        (Value::Null, JsonValue::Null),
        (Value::Boolean(true), JsonValue::Bool(true)),
        (Value::Int32(-4), JsonValue::Integer(Integer::from(-4))),
        (Value::Float32(1.1), JsonValue::Float(1.1)),
        (Value::Float64(0.1), JsonValue::Float(0.1)),
        (
            Value::Numeric(numeric),
            JsonValue::String("10.50".to_owned()),
        ),
        (
            Value::Bytes(vec![0x0a, 0xff]),
            JsonValue::String("0aff".to_owned()),
        ),
    ] {
        assert_eq!(to_value(&value).unwrap(), literal, "{value:?}");
    }
    for unspelled in [Value::Float32(f32::INFINITY), Value::Float64(f64::NAN)] {
        assert!(
            to_value(&unspelled)
                .unwrap_err()
                .to_string()
                .contains("has no Wire spelling"),
            "{unspelled:?}"
        );
    }
}

#[test]
fn a_literal_reads_from_a_tree_and_decodes_by_its_declared_type() {
    let literal = |text: &str| from_value::<Literal>(&parse_json(text).unwrap());
    assert!(literal("null").is_err());
    assert!(literal("{}").is_err());
    let decoded = |text: &str, declared| literal(text).unwrap().decode(declared);
    assert_eq!(decoded("2", NeutralType::Int32), Ok(Value::Int32(2)));
    assert_eq!(decoded("2.0", NeutralType::Int64), Ok(Value::Int64(2)));
    assert_eq!(decoded("2", NeutralType::Float64), Ok(Value::Float64(2.0)));
    assert_eq!(decoded("2", NeutralType::Float32), Ok(Value::Float32(2.0)));
    assert_eq!(
        decoded("-9223372036854775809", NeutralType::Float64),
        Ok(Value::Float64(-9_223_372_036_854_775_809_f64))
    );
    assert_eq!(
        decoded(
            "170141183460469231731687303715884105728",
            NeutralType::Int64
        ),
        Err(LiteralRefusal::OutOfSpace)
    );
    assert_eq!(
        decoded("\"0aff\"", NeutralType::Bytes),
        Ok(Value::Bytes(vec![0x0a, 0xff]))
    );
    for (text, declared, refusal) in [
        ("1.5", NeutralType::Int32, LiteralRefusal::TypeMismatch),
        ("\"1\"", NeutralType::Int64, LiteralRefusal::TypeMismatch),
        ("2147483648", NeutralType::Int32, LiteralRefusal::OutOfSpace),
        (
            "9223372036854775808",
            NeutralType::Int64,
            LiteralRefusal::OutOfSpace,
        ),
        ("1e39", NeutralType::Float32, LiteralRefusal::OutOfSpace),
        ("true", NeutralType::String, LiteralRefusal::TypeMismatch),
        ("1", NeutralType::Boolean, LiteralRefusal::TypeMismatch),
        ("true", NeutralType::Float32, LiteralRefusal::TypeMismatch),
        ("\"1\"", NeutralType::Float64, LiteralRefusal::TypeMismatch),
        (
            "1",
            NeutralType::numeric(4, 2).unwrap(),
            LiteralRefusal::TypeMismatch,
        ),
        ("\"0a1\"", NeutralType::Bytes, LiteralRefusal::TypeMismatch),
        ("20260101", NeutralType::Date, LiteralRefusal::TypeMismatch),
        (
            "\"tomorrow\"",
            NeutralType::Date,
            LiteralRefusal::TypeMismatch,
        ),
        (
            "\"2026-02-30\"",
            NeutralType::Date,
            LiteralRefusal::OutOfSpace,
        ),
        ("\"noon\"", NeutralType::Time, LiteralRefusal::TypeMismatch),
        (
            "\"24:00:00\"",
            NeutralType::Time,
            LiteralRefusal::OutOfSpace,
        ),
        (
            "\"2026-01-15\"",
            NeutralType::Timestamp,
            LiteralRefusal::TypeMismatch,
        ),
        (
            "\"2026-02-30T09:30:00Z\"",
            NeutralType::Timestamp,
            LiteralRefusal::OutOfSpace,
        ),
        (
            "\"0000-01-01T00:00:00Z\"",
            NeutralType::Timestamp,
            LiteralRefusal::OutOfSpace,
        ),
    ] {
        assert_eq!(decoded(text, declared), Err(refusal), "{text}");
    }
    assert_eq!(
        LiteralRefusal::OutOfSpace.code(),
        "neutral-literal-out-of-space"
    );
}
