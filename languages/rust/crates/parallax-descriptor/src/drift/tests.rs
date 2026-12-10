use std::error::Error;

use parallax_yaml_json::{Float, JsonValue};

use super::{DriftError, summary};
use crate::export::Entries;

#[test]
fn an_export_defect_is_its_own_arm() {
    let defect = Entries::default()
        .with("name", JsonValue::Null)
        .with("name", JsonValue::Null)
        .build()
        .unwrap_err();
    let message = defect.to_string();
    let error = DriftError::Export(defect);
    assert_eq!(error.to_string(), message);
    assert!(error.source().is_some());
}

#[test]
fn a_value_summary_is_one_line() {
    let mapping = Entries::default()
        .with("flag", JsonValue::Bool(true))
        .with("none", JsonValue::Null)
        .with("ratio", JsonValue::Float(Float::from(0.5)))
        .with(
            "items",
            JsonValue::Sequence(vec![
                JsonValue::Integer(1.into()),
                JsonValue::String("a".to_owned()),
            ]),
        )
        .build()
        .unwrap();
    assert_eq!(
        summary(&mapping),
        "{flag: true, none: null, ratio: 0.5, items: [1, \"a\"]}"
    );
}
