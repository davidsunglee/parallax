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
mod tests;
