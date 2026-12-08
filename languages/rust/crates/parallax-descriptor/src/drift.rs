//! The drift check: every difference between two models' canonical exports.

use std::collections::HashMap;
use std::fmt;

use parallax_core::DomainModel;
use parallax_yaml_json::{JsonValue, Mapping};

use crate::export::{ExportError, entity_values};

/// The differences between a compiled model and a shared descriptor's model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drift(Vec<Difference>);

/// One fact that differs, at the entity and member it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    location: String,
    kind: DifferenceKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DifferenceKind {
    Changed {
        fact: String,
        compiled: Option<String>,
        shared: Option<String>,
    },
    Missing {
        from: Side,
    },
    Reordered {
        fact: String,
        compiled: Vec<String>,
        shared: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Compiled,
    Shared,
}

/// Why the drift check failed.
#[derive(Debug)]
pub enum DriftError {
    Drift(Drift),
    Export(ExportError),
}

/// Checks that the compiled model equals the shared descriptor's model.
///
/// # Errors
///
/// [`DriftError::Drift`] lists every difference; [`DriftError::Export`]
/// reports an export defect.
pub fn check_drift(compiled: &DomainModel, shared: &DomainModel) -> Result<(), DriftError> {
    let compiled = entity_values(compiled).map_err(DriftError::Export)?;
    let shared = entity_values(shared).map_err(DriftError::Export)?;
    let differences = sequences(&compiled, &shared, &At::default());
    if differences.is_empty() {
        Ok(())
    } else {
        Err(DriftError::Drift(Drift(differences)))
    }
}

/// Where a compared value sits: the named elements that hold it, and the path
/// of keys and positions below the innermost one.
#[derive(Debug, Clone, Default)]
struct At {
    location: Vec<String>,
    fact: String,
}

impl At {
    fn element(&self, name: String) -> Self {
        Self {
            location: self.location.iter().cloned().chain([name]).collect(),
            fact: String::new(),
        }
    }

    fn key(&self, key: &str) -> Self {
        let separator = if self.fact.is_empty() { "" } else { "." };
        Self {
            location: self.location.clone(),
            fact: format!("{}{separator}{key}", self.fact),
        }
    }

    fn position(&self, position: usize) -> Self {
        Self {
            location: self.location.clone(),
            fact: format!("{}[{position}]", self.fact),
        }
    }

    fn difference(&self, kind: DifferenceKind) -> Difference {
        Difference {
            location: self.location.join("."),
            kind,
        }
    }

    fn changed(&self, compiled: Option<&JsonValue>, shared: Option<&JsonValue>) -> Difference {
        self.difference(DifferenceKind::Changed {
            fact: self.fact.clone(),
            compiled: compiled.map(summary),
            shared: shared.map(summary),
        })
    }
}

fn compare(compiled: &JsonValue, shared: &JsonValue, at: &At) -> Vec<Difference> {
    match (compiled, shared) {
        (JsonValue::Mapping(compiled), JsonValue::Mapping(shared)) => {
            mappings(compiled, shared, at)
        }
        (JsonValue::Sequence(compiled), JsonValue::Sequence(shared)) => {
            sequences(compiled, shared, at)
        }
        _ if compiled == shared => Vec::new(),
        _ => vec![at.changed(Some(compiled), Some(shared))],
    }
}

fn mappings(compiled: &Mapping, shared: &Mapping, at: &At) -> Vec<Difference> {
    let shared_only = shared.iter().filter(|(key, _)| compiled.get(key).is_none());
    compiled
        .iter()
        .chain(shared_only)
        .flat_map(|(key, _)| {
            let at = at.key(key);
            match (compiled.get(key), shared.get(key)) {
                (Some(compiled), Some(shared)) => compare(compiled, shared, &at),
                (None, Some(JsonValue::Sequence(shared))) => sequences(&[], shared, &at),
                (Some(JsonValue::Sequence(compiled)), None) => sequences(compiled, &[], &at),
                (compiled, shared) => vec![at.changed(compiled, shared)],
            }
        })
        .collect()
}

/// The name a sequence element is matched by: an entity's identity, or a
/// member's or an index's name.
fn element_name(element: &JsonValue) -> Option<String> {
    let JsonValue::Mapping(mapping) = element else {
        return None;
    };
    let text = |key| match mapping.get(key) {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    };
    text("name").map(|name| match text("namespace") {
        Some(namespace) => format!("{namespace}.{name}"),
        None => name.to_owned(),
    })
}

/// Each item with its name, when every item has one.
fn named(items: &[JsonValue]) -> Option<Vec<(String, &JsonValue)>> {
    items
        .iter()
        .map(|item| element_name(item).map(|name| (name, item)))
        .collect()
}

/// Named items are matched by name, so an empty side holds every name the
/// other side has as missing; other sequences are matched by position.
fn sequences(compiled: &[JsonValue], shared: &[JsonValue], at: &At) -> Vec<Difference> {
    match (named(compiled), named(shared)) {
        (Some(compiled), Some(shared)) => named_sequences(&compiled, &shared, at),
        _ => positional_sequences(compiled, shared, at),
    }
}

fn named_sequences(
    compiled: &[(String, &JsonValue)],
    shared: &[(String, &JsonValue)],
    at: &At,
) -> Vec<Difference> {
    let compiled_by_name: HashMap<&str, &JsonValue> = by_name(compiled);
    let shared_by_name: HashMap<&str, &JsonValue> = by_name(shared);
    let pairs = compiled.iter().flat_map(|(name, compiled)| {
        let element = at.element(name.clone());
        match shared_by_name.get(name.as_str()) {
            Some(shared) => compare(compiled, shared, &element),
            None => vec![element.difference(DifferenceKind::Missing { from: Side::Shared })],
        }
    });
    let compiled_missing = shared
        .iter()
        .filter(|(name, _)| !compiled_by_name.contains_key(name.as_str()))
        .map(|(name, _)| {
            at.element(name.clone())
                .difference(DifferenceKind::Missing {
                    from: Side::Compiled,
                })
        });
    let compiled_order = common(compiled, &shared_by_name);
    let shared_order = common(shared, &compiled_by_name);
    let reordered = (compiled_order != shared_order).then(|| {
        at.difference(DifferenceKind::Reordered {
            fact: at.fact.clone(),
            compiled: compiled_order,
            shared: shared_order,
        })
    });
    pairs.chain(compiled_missing).chain(reordered).collect()
}

fn by_name<'i, 'd>(items: &'i [(String, &'d JsonValue)]) -> HashMap<&'i str, &'d JsonValue> {
    items
        .iter()
        .map(|(name, item)| (name.as_str(), *item))
        .collect()
}

/// The names of `items` that `other` also holds, in the order of `items`.
fn common(items: &[(String, &JsonValue)], other: &HashMap<&str, &JsonValue>) -> Vec<String> {
    items
        .iter()
        .filter(|(name, _)| other.contains_key(name.as_str()))
        .map(|(name, _)| name.clone())
        .collect()
}

fn positional_sequences(compiled: &[JsonValue], shared: &[JsonValue], at: &At) -> Vec<Difference> {
    (0..compiled.len().max(shared.len()))
        .flat_map(|position| {
            let at = at.position(position);
            match (compiled.get(position), shared.get(position)) {
                (Some(compiled), Some(shared)) => compare(compiled, shared, &at),
                (compiled, shared) => vec![at.changed(compiled, shared)],
            }
        })
        .collect()
}

/// A one-line rendering of a value.
fn summary(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_owned(),
        JsonValue::Bool(flag) => flag.to_string(),
        JsonValue::Integer(integer) => integer.to_string(),
        JsonValue::Float(float) => float.to_string(),
        JsonValue::String(text) => format!("{text:?}"),
        JsonValue::Sequence(items) => format!(
            "[{}]",
            items.iter().map(summary).collect::<Vec<_>>().join(", ")
        ),
        JsonValue::Mapping(mapping) => format!(
            "{{{}}}",
            mapping
                .iter()
                .map(|(key, value)| format!("{key}: {}", summary(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

impl Drift {
    pub fn differences(&self) -> impl ExactSizeIterator<Item = &Difference> {
        self.0.iter()
    }
}

impl fmt::Display for Drift {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("drift between the compiled model and the shared descriptor:")?;
        self.0
            .iter()
            .try_for_each(|difference| write!(formatter, "\n  {difference}"))
    }
}

impl fmt::Display for Difference {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let absent = |value: &Option<String>| value.clone().unwrap_or_else(|| "absent".to_owned());
        match &self.kind {
            DifferenceKind::Changed {
                fact,
                compiled,
                shared,
            } => write!(
                formatter,
                "{}  {fact}: {} shared, {} compiled",
                self.location,
                absent(shared),
                absent(compiled)
            ),
            DifferenceKind::Missing { from } => {
                let side = match from {
                    Side::Compiled => "the compiled model",
                    Side::Shared => "the shared descriptor",
                };
                write!(formatter, "{}  missing from {side}", self.location)
            }
            DifferenceKind::Reordered {
                fact,
                compiled,
                shared,
            } => write!(
                formatter,
                "{}  {fact} order: [{}] shared, [{}] compiled",
                self.location,
                shared.join(", "),
                compiled.join(", ")
            ),
        }
    }
}

impl std::error::Error for Drift {}

impl fmt::Display for DriftError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Drift(drift) => drift.fmt(formatter),
            Self::Export(export) => export.fmt(formatter),
        }
    }
}

impl std::error::Error for DriftError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Drift(drift) => Some(drift),
            Self::Export(export) => Some(export),
        }
    }
}

#[cfg(test)]
mod tests;
