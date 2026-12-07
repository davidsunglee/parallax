use std::error::Error;

use parallax_yaml_json::Document;

use super::{Entries, ExportError, ExportTarget};

/// Export meets a defect only through a fault of its own, so each target
/// is reached here by provoking that fault directly.
#[test]
fn a_defect_reports_its_target_and_preserves_its_cause() {
    let document = Entries::default()
        .with("name", Document::Null)
        .with("name", Document::Null)
        .build()
        .unwrap_err();
    assert_eq!(document.target(), ExportTarget::Document);
    assert_eq!(document.code(), "descriptor-export-failed");
    assert!(
        document
            .to_string()
            .starts_with("descriptor-export-failed at the Document target: ")
    );
    assert!(document.source().is_some());

    let json =
        ExportError::json(parallax_yaml_json::to_json(&Document::Float(f64::NAN)).unwrap_err());
    assert_eq!(json.target(), ExportTarget::Json);
    assert!(json.source().is_some());
}
