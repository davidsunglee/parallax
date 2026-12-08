//! Canonical export: the accepted model's own facts, less core's omission set.

use std::fmt;

use parallax_core::DomainModel;
use parallax_yaml_json::{JsonValue, JsonWriteError, Mapping, RepeatedKey};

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
    JsonValue,
    Json,
    Yaml,
}

#[derive(Debug)]
enum Cause {
    RepeatedKey(RepeatedKey),
    Json(JsonWriteError),
}

pub(crate) type Written = Result<JsonValue, ExportError>;

/// The entries of one exported mapping, in the order export writes them.
#[derive(Default)]
pub(crate) struct Entries(Vec<(String, JsonValue)>);

pub(crate) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

pub(crate) fn written_sequence(items: impl Iterator<Item = Written>) -> Written {
    items
        .collect::<Result<Vec<JsonValue>, ExportError>>()
        .map(JsonValue::Sequence)
}

impl Entries {
    pub(crate) fn with(self, key: &str, value: JsonValue) -> Self {
        Self(
            self.0
                .into_iter()
                .chain([(key.to_owned(), value)])
                .collect(),
        )
    }

    pub(crate) fn with_optional(self, key: &str, value: Option<JsonValue>) -> Self {
        match value {
            Some(value) => self.with(key, value),
            None => self,
        }
    }

    /// A boolean whose default, `false`, export omits.
    pub(crate) fn with_flag(self, key: &str, flag: bool) -> Self {
        self.with_optional(key, flag.then_some(JsonValue::Bool(true)))
    }

    pub(crate) fn build(self) -> Written {
        Mapping::from_entries(self.0)
            .map(JsonValue::Mapping)
            .map_err(ExportError::json_value)
    }
}

/// Each entity's canonical value, in canonical order.
pub(crate) fn entity_values(model: &DomainModel) -> Result<Vec<JsonValue>, ExportError> {
    model.entities().map(entity::write).collect()
}

/// The model's canonical descriptor as a JSON value.
///
/// # Errors
///
/// [`ExportError`] reports a defect at the JSON value target.
pub fn to_json_value(model: &DomainModel) -> Result<JsonValue, ExportError> {
    entity::write_all(entity_values(model)?)
}

/// The model's canonical YAML descriptor. Repeated exports of one model are
/// byte-identical.
///
/// # Errors
///
/// [`ExportError`] reports a defect at the JSON value target.
pub fn to_yaml(model: &DomainModel) -> Result<String, ExportError> {
    to_json_value(model).map(|descriptor| parallax_yaml_json::to_yaml(&descriptor))
}

/// The model's canonical JSON descriptor. Repeated exports of one model are
/// byte-identical.
///
/// # Errors
///
/// [`ExportError`] reports a defect at the JSON value or JSON target.
pub fn to_json(model: &DomainModel) -> Result<String, ExportError> {
    parallax_yaml_json::to_json(&to_json_value(model)?).map_err(ExportError::json)
}

impl ExportError {
    fn json_value(cause: RepeatedKey) -> Self {
        Self {
            target: ExportTarget::JsonValue,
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
mod tests;
