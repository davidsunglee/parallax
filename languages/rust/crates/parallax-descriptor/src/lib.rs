//! Descriptor interchange: ingestion of YAML and JSON descriptors into a
//! [`DomainModel`], their canonical export, and the drift check between two
//! models.

mod attribute;
mod diagnosis;
mod drift;
mod element;
mod entity;
mod error;
mod export;
mod index;
mod ingest;
mod inheritance;
mod key_generation;
mod relationship;
mod schema;
mod type_spelling;
mod value_object;
mod violation;

use parallax_core::DomainModel;

pub use drift::{Difference, Drift, DriftError, check_drift};
pub use error::{DescriptorError, LoadError};
pub use export::{ExportError, ExportTarget, to_document, to_json, to_yaml};
pub use parallax_yaml_json::{Format, SyntaxError};
pub use violation::{PathSegment, Violation, Violations};

#[doc(hidden)]
pub mod __private {
    pub use crate::diagnosis::{Undiagnosed, diagnose};
}

/// Ingests a YAML descriptor and forms its model.
///
/// # Errors
///
/// [`LoadError::Descriptor`] reports the first failing ingestion phase,
/// syntax, schema or value, and [`LoadError::Model`] Model Formation's issues.
pub fn from_yaml(text: &str) -> Result<DomainModel, LoadError> {
    ingest(text, Format::Yaml)
}

/// Ingests a JSON descriptor and forms its model.
///
/// # Errors
///
/// [`LoadError::Descriptor`] reports the first failing ingestion phase,
/// syntax, schema or value, and [`LoadError::Model`] Model Formation's issues.
pub fn from_json(text: &str) -> Result<DomainModel, LoadError> {
    ingest(text, Format::Json)
}

fn ingest(text: &str, format: Format) -> Result<DomainModel, LoadError> {
    ingest::formed(&ingest::parsed(text, format).map_err(DescriptorError::Syntax)?)
}
