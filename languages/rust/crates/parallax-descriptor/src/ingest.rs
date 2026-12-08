use parallax_core::DomainModel;
use parallax_yaml_json::JsonValue;

use crate::element::Element;
use crate::entity;
use crate::error::{DescriptorError, LoadError};
use crate::schema::SCHEMA;
use crate::violation::Violations;

/// The model of a decoded descriptor, once phases 2 (schema) and 3 (value)
/// accept it and Model Formation accepts its declarations.
pub(crate) fn formed(descriptor: &JsonValue) -> Result<DomainModel, LoadError> {
    if let Some(violations) = Violations::from_unordered(SCHEMA.violations(descriptor)) {
        return Err(DescriptorError::Schema(violations).into());
    }
    #[expect(
        clippy::expect_used,
        reason = "the schema phase admits only descriptors the reader reads"
    )]
    let declarations = entity::read_all(&Element::root(descriptor)).map_err(|error| {
        DescriptorError::Value(
            error
                .violations()
                .expect("the schema phase admitted an off-schema descriptor"),
        )
    })?;
    parallax_core::form_model(declarations).map_err(LoadError::Model)
}

#[cfg(test)]
mod tests;
