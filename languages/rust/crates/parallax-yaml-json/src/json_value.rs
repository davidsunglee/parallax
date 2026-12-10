use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;

use crate::{Float, Integer};

/// A value of JSON's data model, which a YAML or JSON document decodes to.
///
/// A YAML float may also be infinite or NaN, which JSON cannot represent and
/// [`to_json`](crate::to_json) refuses.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Integer(Integer),
    Float(Float),
    String(String),
    Sequence(Vec<JsonValue>),
    Mapping(Mapping),
}

impl JsonValue {
    /// Compares two numbers by value, an integer exactly against a float;
    /// `None` when either is not a number, or is NaN.
    #[must_use]
    pub fn numeric_cmp(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Integer(left), Self::Integer(right)) => Some(left.cmp(right)),
            (Self::Integer(integer), Self::Float(float)) => integer.cmp_float(float.to_f64()),
            (Self::Float(float), Self::Integer(integer)) => {
                integer.cmp_float(float.to_f64()).map(Ordering::reverse)
            }
            (Self::Float(left), Self::Float(right)) => left.to_f64().partial_cmp(&right.to_f64()),
            _ => None,
        }
    }
}

/// A mapping in the order its entries were given. No key repeats.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mapping {
    entries: Vec<(String, JsonValue)>,
}

/// The key a mapping was given twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatedKey {
    key: String,
    position: usize,
}

impl Mapping {
    /// Builds a mapping, refusing the first key given twice.
    ///
    /// # Errors
    ///
    /// [`RepeatedKey`] names the first repeated key and its entry's position.
    pub fn from_entries(
        entries: impl IntoIterator<Item = (String, JsonValue)>,
    ) -> Result<Self, RepeatedKey> {
        entries
            .into_iter()
            .try_fold(MappingBuilder::default(), |mut builder, (key, value)| {
                builder.insert_with(key, || Ok(value), |repeated| repeated)?;
                Ok(builder)
            })
            .map(MappingBuilder::build)
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        self.entries
            .iter()
            .find_map(|(candidate, value)| (candidate == key).then_some(value))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &JsonValue)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl RepeatedKey {
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The zero-based position of the entry that repeats an earlier key.
    #[must_use]
    pub fn position(&self) -> usize {
        self.position
    }
}

impl fmt::Display for RepeatedKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "key {:?} is repeated", self.key)
    }
}

impl std::error::Error for RepeatedKey {}

/// The one place a mapping gains an entry, for every format's reader.
#[derive(Default)]
pub(crate) struct MappingBuilder {
    entries: Vec<(String, JsonValue)>,
    seen: HashSet<String>,
}

impl MappingBuilder {
    /// Refuses a repeated key before reading its value, so a reader can report
    /// the position of the key itself.
    pub(crate) fn insert_with<E>(
        &mut self,
        key: String,
        value: impl FnOnce() -> Result<JsonValue, E>,
        repeated: impl FnOnce(RepeatedKey) -> E,
    ) -> Result<(), E> {
        if self.seen.contains(&key) {
            return Err(repeated(RepeatedKey {
                key,
                position: self.entries.len(),
            }));
        }
        let value = value()?;
        self.seen.insert(key.clone());
        self.entries.push((key, value));
        Ok(())
    }

    pub(crate) fn build(self) -> Mapping {
        Mapping {
            entries: self.entries,
        }
    }
}
