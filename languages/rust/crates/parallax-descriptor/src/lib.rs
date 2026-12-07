//! Descriptor interchange: ingestion of YAML and JSON descriptors into a
//! [`DomainModel`], their canonical export, and the drift check between two
//! models.

mod attribute;
mod drift;
mod element;
mod entity;
mod error;
mod export;
mod index;
mod ingest;
mod schema;
mod type_spelling;
mod violation;

use parallax_core::DomainModel;

pub use drift::{Difference, Drift, DriftError, check_drift};
pub use error::DescriptorError;
pub use export::{ExportError, ExportTarget, to_document, to_json, to_yaml};
pub use parallax_yaml_json::{Format, SyntaxError};
pub use violation::{PathSegment, Violation, Violations};

/// Ingests a YAML descriptor and forms its model.
///
/// # Errors
///
/// [`DescriptorError`] reports the first failing phase: syntax, schema,
/// value, or Model Formation.
pub fn from_yaml(text: &str) -> Result<DomainModel, DescriptorError> {
    ingest(text, Format::Yaml)
}

/// Ingests a JSON descriptor and forms its model.
///
/// # Errors
///
/// [`DescriptorError`] reports the first failing phase: syntax, schema,
/// value, or Model Formation.
pub fn from_json(text: &str) -> Result<DomainModel, DescriptorError> {
    ingest(text, Format::Json)
}

fn ingest(text: &str, format: Format) -> Result<DomainModel, DescriptorError> {
    let document = ingest::checked_document(text, format)?;
    let declarations = entity::read_all(&element::Element::root(&document))?;
    parallax_core::form_model(declarations).map_err(DescriptorError::Model)
}
