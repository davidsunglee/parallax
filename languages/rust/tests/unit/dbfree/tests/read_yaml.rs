//! The YAML reader, through `parse_yaml`.

use std::error::Error;

use parallax_yaml_json::{Float, Format, JsonValue, Mapping, SyntaxError, parse_yaml};

const MAX_DEPTH: usize = 128;

fn mapping(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Mapping(
        Mapping::from_entries(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value)),
        )
        .unwrap(),
    )
}

fn string(text: &str) -> JsonValue {
    JsonValue::String(text.to_owned())
}

fn refused(text: &str) -> SyntaxError {
    parse_yaml(text).unwrap_err()
}

fn coordinates(error: &SyntaxError) -> (Option<u32>, Option<u32>) {
    (error.line(), error.column())
}

fn nested_sequences(depth: usize, inner: &str) -> String {
    format!("{}{inner}{}", "[".repeat(depth), "]".repeat(depth))
}

#[test]
fn untagged_plain_scalars_take_core_types_and_every_other_untagged_style_is_a_string() {
    let text = "\
plain: [null, ~, true, 0o17, 0x1f, 017, 1.5, .inf, yes, 2024-01-01, '']
quoted: ['1', \"true\", 'null']
literal: |
  010
folded: >
  true
empty:
";
    let expected = mapping(vec![
        (
            "plain",
            JsonValue::Sequence(vec![
                JsonValue::Null,
                JsonValue::Null,
                JsonValue::Bool(true),
                JsonValue::Integer(15.into()),
                JsonValue::Integer(31.into()),
                JsonValue::Integer(17.into()),
                JsonValue::Float(Float::from(1.5)),
                JsonValue::Float(Float::from(f64::INFINITY)),
                string("yes"),
                string("2024-01-01"),
                string(""),
            ]),
        ),
        (
            "quoted",
            JsonValue::Sequence(vec![string("1"), string("true"), string("null")]),
        ),
        ("literal", string("010\n")),
        ("folded", string("true\n")),
        ("empty", JsonValue::Null),
    ]);
    assert_eq!(parse_yaml(text).unwrap(), expected);
}

fn plain(text: &str) -> JsonValue {
    parse_yaml(text).unwrap()
}

#[test]
fn null_and_boolean_take_only_the_core_spellings() {
    for text in ["~", "null", "Null", "NULL"] {
        assert_eq!(plain(text), JsonValue::Null, "{text}");
    }
    for (text, value) in [
        ("true", true),
        ("True", true),
        ("TRUE", true),
        ("false", false),
        ("False", false),
        ("FALSE", false),
    ] {
        assert_eq!(plain(text), JsonValue::Bool(value), "{text}");
    }
    for text in ["yes", "No", "on", "OFF", "y", "nULL", "tRUE"] {
        assert_eq!(plain(text), string(text), "{text}");
    }
}

#[test]
fn plain_integers_are_decimal_octal_or_hexadecimal() {
    for (text, value) in [
        ("010", 10),
        ("-17", -17),
        ("+3", 3),
        ("0o17", 15),
        ("0x1F", 31),
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
    ] {
        assert_eq!(plain(text), JsonValue::Integer(value.into()), "{text}");
    }
    for text in ["0o18", "0x", "-0o7", "1_000", "1:30", "0b101", "+", "0xG"] {
        assert_eq!(plain(text), string(text), "{text}");
    }
}

#[test]
fn plain_floats_take_the_core_spellings() {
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
        assert_eq!(plain(text), JsonValue::Float(Float::from(value)), "{text}");
    }
    for text in [".nan", ".NaN", ".NAN"] {
        assert!(
            matches!(plain(text), JsonValue::Float(value) if value.to_f64().is_nan()),
            "{text}"
        );
    }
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
        assert_eq!(plain(text), string(text), "{text}");
    }
}

#[test]
fn mappings_keep_the_order_written() {
    let nested = mapping(vec![
        ("z", JsonValue::Integer(1.into())),
        ("y", JsonValue::Integer(2.into())),
    ]);
    let written = parse_yaml("b: 1\na: 2\nc: {z: 1, y: 2}\n").unwrap();
    assert_eq!(
        written,
        mapping(vec![
            ("b", JsonValue::Integer(1.into())),
            ("a", JsonValue::Integer(2.into())),
            ("c", nested.clone()),
        ])
    );
    assert_ne!(
        written,
        mapping(vec![
            ("a", JsonValue::Integer(2.into())),
            ("b", JsonValue::Integer(1.into())),
            ("c", nested),
        ])
    );
}

#[test]
fn a_stream_without_a_document_is_null() {
    for text in ["", "# only a comment\n", "---\n", "--- ~\n..."] {
        assert_eq!(parse_yaml(text).unwrap(), JsonValue::Null, "{text:?}");
    }
}

#[test]
fn a_second_document_is_refused_at_its_start() {
    let error = refused("a: 1\n---\nb: 2\n");
    assert_eq!(error.format(), Format::Yaml);
    assert_eq!(coordinates(&error), (Some(2), Some(1)));
    assert!(error.message().contains("one document"));
}

#[test]
fn a_repeated_key_is_refused_at_the_repeated_key() {
    let error = refused("entity:\n  name: Order\n  table: orders\n  table: order\n");
    assert_eq!(coordinates(&error), (Some(4), Some(3)));
    assert_eq!(error.message(), "key \"table\" is repeated");
    assert!(error.source().is_none());
}

#[test]
fn a_key_that_is_not_a_string_scalar_is_refused() {
    for (text, line, column) in [
        ("1: a\n", 1, 1),
        ("a: 1\ntrue: b\n", 2, 1),
        ("~: a\n", 1, 1),
        ("? [a]\n: b\n", 1, 3),
        ("{1.5: a}", 1, 2),
    ] {
        let error = refused(text);
        assert_eq!(coordinates(&error), (Some(line), Some(column)), "{text:?}");
        assert_eq!(error.message(), "a mapping key must be a string");
    }
    assert_eq!(
        parse_yaml("'1': a\n!!str 2: b\n").unwrap(),
        mapping(vec![("1", string("a")), ("2", string("b"))])
    );
}

#[test]
fn aliases_resolve_to_a_copy_of_the_anchored_node() {
    let value =
        parse_yaml("a: &shared {x: [1, 2]}\nb: *shared\nc: &s text\nd: *s\ne: &f true\nf: *f\n")
            .unwrap();
    let shared = mapping(vec![(
        "x",
        JsonValue::Sequence(vec![
            JsonValue::Integer(1.into()),
            JsonValue::Integer(2.into()),
        ]),
    )]);
    assert_eq!(
        value,
        mapping(vec![
            ("a", shared.clone()),
            ("b", shared),
            ("c", string("text")),
            ("d", string("text")),
            ("e", JsonValue::Bool(true)),
            ("f", JsonValue::Bool(true)),
        ])
    );
}

#[test]
fn an_alias_inside_its_own_anchor_is_refused() {
    let error = refused("&a [*a]");
    assert_eq!(coordinates(&error), (Some(1), Some(5)));
    assert!(error.message().contains("contains it"));
}

#[test]
fn aliases_that_multiply_the_document_beyond_the_bound_are_refused() {
    let level = |level: usize| {
        let aliases = vec![format!("*l{}", level - 1); 10].join(", ");
        format!("l{level}: &l{level} [{aliases}]\n")
    };
    let levels = (1..=6).map(level).collect::<String>();
    let error = refused(&format!("l0: &l0 [a, b, c, d, e, f, g, h, i, j]\n{levels}"));
    assert!(error.message().contains("1000000 units"), "{error}");
    assert_eq!(error.line(), Some(6));
}

#[test]
fn aliases_of_a_long_string_are_charged_for_its_bytes() {
    let aliased = |count: usize| {
        let aliases = vec!["*s"; count].join(", ");
        format!("s: &s {}\ncopies: [{aliases}]\n", "x".repeat(9_999))
    };
    let within = parse_yaml(&aliased(100)).unwrap();
    let JsonValue::Mapping(within) = within else {
        panic!("{within:?}")
    };
    assert!(
        matches!(within.get("copies"), Some(JsonValue::Sequence(copies)) if copies.len() == 100)
    );
    let error = refused(&aliased(101));
    assert!(error.message().contains("1000000 units"), "{error}");
    let copies_before = "copies: [".len() + "*s, ".len() * 100;
    assert_eq!(
        coordinates(&error),
        (Some(2), u32::try_from(copies_before + 1).ok())
    );
}

#[test]
fn aliases_of_a_wide_integer_are_charged_for_its_digits() {
    let aliased = |count: usize| {
        let aliases = vec!["*n"; count].join(", ");
        format!("n: &n 1{}\ncopies: [{aliases}]\n", "0".repeat(9_998))
    };
    assert!(parse_yaml(&aliased(100)).is_ok());
    let error = refused(&aliased(101));
    assert!(error.message().contains("1000000 units"), "{error}");
}

#[test]
fn an_alias_is_refused_where_its_node_would_nest_beyond_the_bound() {
    let height = 100;
    let placed = |depth: usize| {
        format!(
            "anchored: &deep {}\nplaced: {}\n",
            nested_sequences(height, ""),
            nested_sequences(depth, "*deep"),
        )
    };
    let fitting = MAX_DEPTH - 1 - height;
    assert!(parse_yaml(&placed(fitting)).is_ok());
    let error = refused(&placed(fitting + 1));
    assert!(error.message().contains("deeper than 128"), "{error}");
    let alias_column = "placed: ".len() + fitting + 1 + 1;
    assert_eq!(
        coordinates(&error),
        (Some(2), u32::try_from(alias_column).ok())
    );
}

#[test]
fn a_scanner_failure_keeps_the_parser_cause_and_its_position() {
    let error = refused("entity:\n  attributes: [\n");
    assert_eq!(error.format(), Format::Yaml);
    assert!(error.line().is_some() && error.column().is_some());
    let cause = error.source().unwrap();
    assert!(cause.to_string().contains(error.message()));
    assert!(refused("a: *missing\n").source().is_some());
}

#[test]
fn core_tags_set_the_type_and_the_non_specific_tag_makes_a_string() {
    let text = "\
- !!str 1
- !!int '5'
- !!float 1
- !!bool \"true\"
- !!null ''
- ! 12
- !<tag:yaml.org,2002:int> 7
- !!seq [1]
- !!map {a: 1}
- ! [2]
- ! {}
";
    assert_eq!(
        parse_yaml(text).unwrap(),
        JsonValue::Sequence(vec![
            string("1"),
            JsonValue::Integer(5.into()),
            JsonValue::Float(Float::from(1.0)),
            JsonValue::Bool(true),
            JsonValue::Null,
            string("12"),
            JsonValue::Integer(7.into()),
            JsonValue::Sequence(vec![JsonValue::Integer(1.into())]),
            mapping(vec![("a", JsonValue::Integer(1.into()))]),
            JsonValue::Sequence(vec![JsonValue::Integer(2.into())]),
            mapping(vec![]),
        ])
    );
}

#[test]
fn a_tag_that_does_not_fit_its_node_is_refused() {
    for (text, message) in [
        ("!!int x", "\"x\" is not a core-schema int"),
        ("!!float x", "\"x\" is not a core-schema float"),
        ("!!bool yes", "\"yes\" is not a core-schema bool"),
        ("!!null x", "\"x\" is not a core-schema null"),
        (
            "!local x",
            "tag !local is not a core-schema tag for this node",
        ),
        (
            "!!binary aGk=",
            "tag tag:yaml.org,2002:binary is not a core-schema tag for this node",
        ),
        (
            "!!seq x",
            "tag tag:yaml.org,2002:seq is not a core-schema tag for this node",
        ),
        (
            "!!map [1]",
            "tag tag:yaml.org,2002:map is not a core-schema tag for this node",
        ),
        (
            "!!str {}",
            "tag tag:yaml.org,2002:str is not a core-schema tag for this node",
        ),
    ] {
        let error = refused(text);
        assert_eq!(error.message(), message, "{text:?}");
        assert_eq!(coordinates(&error), (Some(1), Some(1)));
    }
}

#[test]
fn an_integer_beyond_i64_keeps_every_digit_whether_plain_or_tagged() {
    for (text, digits) in [
        ("9223372036854775808", "9223372036854775808"),
        ("!!int 0x10000000000000000", "18446744073709551616"),
        (
            "-123456789012345678901234567890",
            "-123456789012345678901234567890",
        ),
        (
            "+000123456789012345678901234567890",
            "123456789012345678901234567890",
        ),
        ("0x8000000000000000", "9223372036854775808"),
        (
            "0x1000000000000000000000000",
            "79228162514264337593543950336",
        ),
        ("0o1777777777777777777777", "18446744073709551615"),
    ] {
        let JsonValue::Integer(integer) = parse_yaml(text).unwrap() else {
            panic!("{text} is an integer");
        };
        assert_eq!(integer.to_string(), digits, "{text}");
        assert_eq!(integer.as_i64(), None, "{text}");
    }
}

#[test]
fn nesting_is_bounded_at_the_json_reader_depth() {
    assert!(parse_yaml(&nested_sequences(MAX_DEPTH, "")).is_ok());
    let error = refused(&nested_sequences(MAX_DEPTH + 1, ""));
    assert!(error.message().contains("deeper than 128"));
    let maps = format!(
        "{}{}",
        "{a: ".repeat(MAX_DEPTH + 1),
        "}".repeat(MAX_DEPTH + 1)
    );
    assert!(refused(&maps).message().contains("deeper than 128"));
}
