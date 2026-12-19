//! A binding document read through `parallax_yaml_json::from_value`, which
//! hands a number its binary64 could misread over by its digits to a reader
//! that asks by them: an integer of any size reads where the walk can judge
//! it.

use parallax_core::{BindingDocument, Dialect};
use parallax_yaml_json::{from_value, parse_yaml};

const BEYOND_128_BITS: &str = "340282366920938463463374607431768211456";

fn issues(yaml: &str) -> Vec<(&'static str, Vec<String>)> {
    let document = parse_yaml(yaml).unwrap();
    from_value::<BindingDocument>(&document)
        .unwrap()
        .into_binding(&Dialect::POSTGRES, "schema")
        .unwrap_err()
        .issues()
        .iter()
        .map(|issue| (issue.code(), issue.path().to_vec()))
        .collect()
}

fn path(segments: &[&str]) -> Vec<String> {
    segments.iter().map(|&segment| segment.to_owned()).collect()
}

#[test]
fn an_integer_beyond_128_bits_is_judged_at_its_path() {
    assert_eq!(
        issues(&format!(
            "format_version: {BEYOND_128_BITS}\nbackend: postgres\nextra: 1\n"
        )),
        [
            ("binding-field-unknown", path(&["extra"])),
            ("binding-version-unsupported", path(&["format_version"])),
        ]
    );
    assert_eq!(
        issues(&format!(
            "format_version: 1\n\
             backend: postgres\n\
             default: {{ schema: {BEYOND_128_BITS} }}\n\
             entities:\n  \
               a.Widest: {{ table: -{BEYOND_128_BITS} }}\n"
        )),
        [
            ("binding-value-invalid", path(&["default", "schema"])),
            (
                "binding-value-invalid",
                path(&["entities", "a.Widest", "table"])
            ),
        ]
    );
}
