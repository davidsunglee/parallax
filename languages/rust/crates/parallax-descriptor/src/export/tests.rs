use std::error::Error;

use parallax_yaml_json::{Float, JsonValue};

use super::{Entries, ExportError, ExportTarget};

/// Export meets a defect only through a fault of its own, so each target
/// is reached here by provoking that fault directly.
#[test]
fn a_defect_reports_its_target_and_preserves_its_cause() {
    let json_value = Entries::default()
        .with("name", JsonValue::Null)
        .with("name", JsonValue::Null)
        .build()
        .unwrap_err();
    assert_eq!(json_value.target(), ExportTarget::JsonValue);
    assert_eq!(json_value.code(), "descriptor-export-failed");
    assert!(
        json_value
            .to_string()
            .starts_with("descriptor-export-failed at the JsonValue target: ")
    );
    assert!(json_value.source().is_some());

    let json = ExportError::json(
        parallax_yaml_json::to_json(&JsonValue::Float(Float::from(f64::NAN))).unwrap_err(),
    );
    assert_eq!(json.target(), ExportTarget::Json);
    assert!(json.source().is_some());
}
