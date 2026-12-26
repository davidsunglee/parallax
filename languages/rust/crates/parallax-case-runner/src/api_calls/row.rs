//! What a step states of one object, by its members' names.

use std::fmt;

use parallax::{Assignment, WireInputs};
use parallax_yaml_json::{JsonValue, Mapping, from_value};
use serde::de::DeserializeOwned;

use crate::corpus::Unassembled;
use crate::json::mapping;

/// The members a step states of one object: a write's row or a mutation's
/// assignments.
#[derive(Debug, Clone, PartialEq)]
pub struct Row(JsonValue);

impl Default for Row {
    fn default() -> Self {
        Self::new(Mapping::default())
    }
}

impl Row {
    pub(crate) fn new(stated: Mapping) -> Self {
        Self(JsonValue::Mapping(stated))
    }

    pub(crate) fn stated(&self) -> &Mapping {
        match &self.0 {
            JsonValue::Mapping(stated) => stated,
            _ => unreachable!("a row is built of a mapping"),
        }
    }

    /// The members as a change document reads them, through the public
    /// deserializer, so the shipped API judges each name and literal as it
    /// judges any.
    pub(crate) fn inputs(&self) -> Result<WireInputs, Unassembled> {
        from_value::<WireInputs>(&self.0)
            .map_err(|error| format!("a stated row is no change document: {error}"))
    }

    /// The row less the member `name`.
    pub(crate) fn without(&self, name: &str) -> Self {
        Self::new(mapping(
            self.stated()
                .iter()
                .filter(|(stated, _)| *stated != name)
                .map(|(stated, literal)| (stated, literal.clone())),
        ))
    }

    /// The member `name`, which an optional member need not state.
    ///
    /// # Errors
    ///
    /// The row states no `T` there.
    pub fn get<T: DeserializeOwned>(&self, name: &str) -> Result<T, Unassembled> {
        from_value(self.stated().get(name).unwrap_or(&JsonValue::Null))
            .map_err(|error| self.refused(name, &error))
    }

    /// Assigns the member `name` to `field`, where the row states it.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get).
    pub fn assign<T: DeserializeOwned>(
        &self,
        name: &str,
        field: &mut Assignment<T>,
    ) -> Result<(), Unassembled> {
        if self.states(name) {
            field.set(self.get::<T>(name)?);
        }
        Ok(())
    }

    /// The value object `name`, where the row states one.
    ///
    /// # Errors
    ///
    /// The member is no value object.
    pub fn object(&self, name: &str) -> Result<Option<Self>, Unassembled> {
        match self.stated().get(name) {
            None | Some(JsonValue::Null) => Ok(None),
            Some(object @ JsonValue::Mapping(_)) => Ok(Some(Self(object.clone()))),
            Some(_) => Err(self.refused(name, &"it is no value object")),
        }
    }

    /// Each value object of the list `name`, none where the row omits it.
    ///
    /// # Errors
    ///
    /// The member is no list of value objects.
    pub fn objects(&self, name: &str) -> Result<Vec<Self>, Unassembled> {
        let refused = || self.refused(name, &"it is no list of value objects");
        match self.stated().get(name) {
            None => Ok(Vec::new()),
            Some(JsonValue::Sequence(objects)) => objects
                .iter()
                .map(|object| match object {
                    JsonValue::Mapping(_) => Ok(Self(object.clone())),
                    _ => Err(refused()),
                })
                .collect(),
            Some(_) => Err(refused()),
        }
    }

    /// Whether the row states the member `name`.
    #[must_use]
    pub fn states(&self, name: &str) -> bool {
        self.stated().get(name).is_some()
    }

    fn refused(&self, name: &str, reason: &dyn fmt::Display) -> Unassembled {
        format!(
            "{name} cannot be read from the row {:?}: {reason}",
            self.stated()
        )
    }
}
