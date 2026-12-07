//! Canonical export: the accepted model's own facts, less core's omission set.

use std::fmt;

use parallax_core::DomainModel;
use parallax_yaml_json::{Document, JsonWriteError, Mapping, RepeatedKey};

use crate::entity;

/// A defect that kept export from producing its complete result.
#[derive(Debug)]
pub struct ExportError {
    target: ExportTarget,
    cause: Cause,
}

/// The form export was producing when it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportTarget {
    Document,
    Json,
    Yaml,
}

#[derive(Debug)]
enum Cause {
    RepeatedKey(RepeatedKey),
    Json(JsonWriteError),
}

pub(crate) type Written = Result<Document, ExportError>;

/// The entries of one exported mapping, in the order export writes them.
#[derive(Default)]
pub(crate) struct Entries(Vec<(String, Document)>);

pub(crate) fn text(value: &str) -> Document {
    Document::String(value.to_owned())
}

pub(crate) fn written_sequence(items: impl Iterator<Item = Written>) -> Written {
    items
        .collect::<Result<Vec<Document>, ExportError>>()
        .map(Document::Sequence)
}

impl Entries {
    pub(crate) fn with(self, key: &str, value: Document) -> Self {
        Self(
            self.0
                .into_iter()
                .chain([(key.to_owned(), value)])
                .collect(),
        )
    }

    pub(crate) fn with_optional(self, key: &str, value: Option<Document>) -> Self {
        match value {
            Some(value) => self.with(key, value),
            None => self,
        }
    }

    /// A boolean whose default, `false`, export omits.
    pub(crate) fn with_flag(self, key: &str, flag: bool) -> Self {
        self.with_optional(key, flag.then_some(Document::Bool(true)))
    }

    pub(crate) fn build(self) -> Written {
        Mapping::from_entries(self.0)
            .map(Document::Mapping)
            .map_err(ExportError::document)
    }
}

/// Each entity's canonical document, in canonical order.
pub(crate) fn entity_documents(model: &DomainModel) -> Result<Vec<Document>, ExportError> {
    model.entities().map(entity::write).collect()
}

/// The model's canonical descriptor document.
///
/// # Errors
///
/// [`ExportError`] reports a defect at the document target.
pub fn to_document(model: &DomainModel) -> Result<Document, ExportError> {
    entity::write_all(entity_documents(model)?)
}

/// The model's canonical YAML descriptor. Repeated exports of one model are
/// byte-identical.
///
/// # Errors
///
/// [`ExportError`] reports a defect at the document target.
pub fn to_yaml(model: &DomainModel) -> Result<String, ExportError> {
    to_document(model).map(|document| parallax_yaml_json::to_yaml(&document))
}

/// The model's canonical JSON descriptor. Repeated exports of one model are
/// byte-identical.
///
/// # Errors
///
/// [`ExportError`] reports a defect at the document or JSON target.
pub fn to_json(model: &DomainModel) -> Result<String, ExportError> {
    parallax_yaml_json::to_json(&to_document(model)?).map_err(ExportError::json)
}

impl ExportError {
    fn document(cause: RepeatedKey) -> Self {
        Self {
            target: ExportTarget::Document,
            cause: Cause::RepeatedKey(cause),
        }
    }

    fn json(cause: JsonWriteError) -> Self {
        Self {
            target: ExportTarget::Json,
            cause: Cause::Json(cause),
        }
    }

    #[must_use]
    pub fn target(&self) -> ExportTarget {
        self.target
    }

    /// The core code of every export defect.
    #[must_use]
    pub fn code(&self) -> &'static str {
        "descriptor-export-failed"
    }
}

impl fmt::Display for ExportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} at the {:?} target: {}",
            self.code(),
            self.target,
            self.source_error()
        )
    }
}

impl ExportError {
    fn source_error(&self) -> &(dyn std::error::Error + 'static) {
        match &self.cause {
            Cause::RepeatedKey(cause) => cause,
            Cause::Json(cause) => cause,
        }
    }
}

impl std::error::Error for ExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source_error())
    }
}

#[cfg(test)]
mod tests {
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
}
