//! The drift check: every difference between two models' canonical exports.

use std::fmt;

use parallax_core::DomainModel;
use parallax_yaml_json::{Document, Mapping};

use crate::export::{ExportError, entity_documents};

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
    let compiled = entity_documents(compiled).map_err(DriftError::Export)?;
    let shared = entity_documents(shared).map_err(DriftError::Export)?;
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

    fn changed(&self, compiled: Option<&Document>, shared: Option<&Document>) -> Difference {
        self.difference(DifferenceKind::Changed {
            fact: self.fact.clone(),
            compiled: compiled.map(summary),
            shared: shared.map(summary),
        })
    }
}

fn compare(compiled: &Document, shared: &Document, at: &At) -> Vec<Difference> {
    match (compiled, shared) {
        (Document::Mapping(compiled), Document::Mapping(shared)) => mappings(compiled, shared, at),
        (Document::Sequence(compiled), Document::Sequence(shared)) => {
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
                (compiled, shared) => vec![at.changed(compiled, shared)],
            }
        })
        .collect()
}

/// The name a sequence element is matched by: an entity's identity, or a
/// member's or an index's name.
fn element_name(element: &Document) -> Option<String> {
    let Document::Mapping(mapping) = element else {
        return None;
    };
    let text = |key| match mapping.get(key) {
        Some(Document::String(text)) => Some(text.as_str()),
        _ => None,
    };
    text("name").map(|name| match text("namespace") {
        Some(namespace) => format!("{namespace}.{name}"),
        None => name.to_owned(),
    })
}

/// Each item with its name, when every item has one.
fn named(items: &[Document]) -> Option<Vec<(String, &Document)>> {
    items
        .iter()
        .map(|item| element_name(item).map(|name| (name, item)))
        .collect()
}

fn sequences(compiled: &[Document], shared: &[Document], at: &At) -> Vec<Difference> {
    match (named(compiled), named(shared)) {
        (Some(compiled), Some(shared)) if !compiled.is_empty() && !shared.is_empty() => {
            named_sequences(&compiled, &shared, at)
        }
        _ => positional_sequences(compiled, shared, at),
    }
}

fn named_sequences(
    compiled: &[(String, &Document)],
    shared: &[(String, &Document)],
    at: &At,
) -> Vec<Difference> {
    let pairs = compiled.iter().flat_map(|(name, compiled)| {
        let element = at.element(name.clone());
        match find(shared, name) {
            Some(shared) => compare(compiled, shared, &element),
            None => vec![element.difference(DifferenceKind::Missing { from: Side::Shared })],
        }
    });
    let compiled_missing = shared
        .iter()
        .filter(|(name, _)| find(compiled, name).is_none())
        .map(|(name, _)| {
            at.element(name.clone())
                .difference(DifferenceKind::Missing {
                    from: Side::Compiled,
                })
        });
    let reordered = (common(compiled, shared) != common(shared, compiled)).then(|| {
        at.difference(DifferenceKind::Reordered {
            fact: at.fact.clone(),
        })
    });
    pairs.chain(compiled_missing).chain(reordered).collect()
}

fn find<'d>(items: &[(String, &'d Document)], name: &str) -> Option<&'d Document> {
    items
        .iter()
        .find_map(|(candidate, item)| (candidate == name).then_some(*item))
}

/// The names of `items` that `other` also holds, in the order of `items`.
fn common(items: &[(String, &Document)], other: &[(String, &Document)]) -> Vec<String> {
    items
        .iter()
        .filter(|(name, _)| find(other, name).is_some())
        .map(|(name, _)| name.clone())
        .collect()
}

fn positional_sequences(compiled: &[Document], shared: &[Document], at: &At) -> Vec<Difference> {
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

/// A one-line rendering of a document value.
fn summary(document: &Document) -> String {
    match document {
        Document::Null => "null".to_owned(),
        Document::Bool(flag) => flag.to_string(),
        Document::Integer(integer) => integer.to_string(),
        Document::Float(float) => float.to_string(),
        Document::String(text) => text.clone(),
        Document::Sequence(items) => format!(
            "[{}]",
            items.iter().map(summary).collect::<Vec<_>>().join(", ")
        ),
        Document::Mapping(mapping) => format!(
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
            DifferenceKind::Reordered { fact } => {
                write!(formatter, "{}  {fact}: order differs", self.location)
            }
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
mod tests {
    use std::error::Error;

    use parallax_yaml_json::Document;

    use super::{DriftError, summary};
    use crate::export::Entries;

    #[test]
    fn an_export_defect_is_its_own_arm() {
        let defect = Entries::default()
            .with("name", Document::Null)
            .with("name", Document::Null)
            .build()
            .unwrap_err();
        let message = defect.to_string();
        let error = DriftError::Export(defect);
        assert_eq!(error.to_string(), message);
        assert!(error.source().is_some());
    }

    #[test]
    fn a_value_summary_is_one_line() {
        let mapping = Entries::default()
            .with("flag", Document::Bool(true))
            .with("none", Document::Null)
            .with("ratio", Document::Float(0.5))
            .with(
                "items",
                Document::Sequence(vec![Document::Integer(1), Document::String("a".to_owned())]),
            )
            .build()
            .unwrap();
        assert_eq!(
            summary(&mapping),
            "{flag: true, none: null, ratio: 0.5, items: [1, a]}"
        );
    }
}
