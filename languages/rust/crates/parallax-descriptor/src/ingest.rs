use parallax_yaml_json::{Document, Format};

use crate::error::DescriptorError;
use crate::schema::SCHEMA;
use crate::violation::Violations;

/// The decoded document, once phase 1 (syntax) and phase 2 (schema) accept it.
pub(crate) fn checked_document(text: &str, format: Format) -> Result<Document, DescriptorError> {
    let document = match format {
        Format::Json => parallax_yaml_json::parse_json(text),
        Format::Yaml => parallax_yaml_json::parse_yaml(text),
    }
    .map_err(DescriptorError::Syntax)?;
    Violations::from_unordered(SCHEMA.violations(&document)).map_or(Ok(document), |violations| {
        Err(DescriptorError::Schema(violations))
    })
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;

    #[test]
    fn a_document_both_phases_accept_is_returned_decoded() {
        let text = "entity:\n  name: Order\n  table: orders\n  attributes:\n    - name: id\n      type: int64\n      primaryKey: true\n";
        let document = checked_document(text, Format::Yaml).unwrap();
        assert!(matches!(&document, Document::Mapping(root) if root.get("entity").is_some()));
    }

    #[test]
    fn text_is_judged_by_its_own_format() {
        let error = checked_document("entity: {name: Order", Format::Json).unwrap_err();
        assert!(
            matches!(&error, DescriptorError::Syntax(syntax) if syntax.format() == Format::Json)
        );
        assert_eq!(error.code(), "descriptor-invalid-syntax");
        assert!(error.source().is_some());
        assert!(
            error
                .to_string()
                .starts_with("descriptor-invalid-syntax: json syntax error")
        );
    }

    #[test]
    fn schema_violations_are_reported_together_in_canonical_order() {
        let error = checked_document("{}", Format::Yaml).unwrap_err();
        assert_eq!(error.code(), "descriptor-schema-invalid");
        assert!(error.source().is_none());
        assert_eq!(
            error.to_string(),
            "descriptor-schema-invalid:\n  $ oneOf: the value does not match exactly one alternative"
        );
    }
}
