use parallax_core::DomainModel;
use parallax_yaml_json::{Document, Format, SyntaxError};

use crate::element::Element;
use crate::entity;
use crate::error::{DescriptorError, LoadError};
use crate::schema::SCHEMA;
use crate::violation::Violations;

/// The decoded document, once phase 1 (syntax) accepts it.
pub(crate) fn parsed(text: &str, format: Format) -> Result<Document, SyntaxError> {
    match format {
        Format::Json => parallax_yaml_json::parse_json(text),
        Format::Yaml => parallax_yaml_json::parse_yaml(text),
    }
}

/// The model of a decoded document, once phases 2 (schema) and 3 (value)
/// accept it and Model Formation accepts its declarations.
pub(crate) fn formed(document: &Document) -> Result<DomainModel, LoadError> {
    if let Some(violations) = Violations::from_unordered(SCHEMA.violations(document)) {
        return Err(DescriptorError::Schema(violations).into());
    }
    let declarations = entity::read_all(&Element::root(document)).map_err(DescriptorError::from)?;
    parallax_core::form_model(declarations).map_err(LoadError::Model)
}

#[cfg(test)]
mod tests;
