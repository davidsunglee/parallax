use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};

/// One step of a descriptor path: an object member name or an array index.
///
/// Segments order names by codepoint and indices numerically.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PathSegment {
    Name(String),
    Index(usize),
}

/// A rule a descriptor breaks at one descriptor path.
///
/// Equality, hashing and order use the path and the rule only; the message
/// explains and never distinguishes. Violations order by path, a strict
/// prefix first, then by rule.
#[derive(Debug, Clone)]
pub struct Violation {
    path: Vec<PathSegment>,
    rule: &'static str,
    message: String,
}

impl Violation {
    pub(crate) fn new(path: Vec<PathSegment>, rule: &'static str, message: String) -> Self {
        Self {
            path,
            rule,
            message,
        }
    }

    /// The path from the descriptor root, empty for the root itself.
    #[must_use]
    pub fn path(&self) -> &[PathSegment] {
        &self.path
    }

    /// The JSON Schema keyword for a schema violation, or the value rule's name.
    #[must_use]
    pub fn rule(&self) -> &'static str {
        self.rule
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    fn identity(&self) -> (&[PathSegment], &'static str) {
        (&self.path, self.rule)
    }
}

impl PartialEq for Violation {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for Violation {}

impl Hash for Violation {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.identity().hash(state);
    }
}

impl PartialOrd for Violation {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Violation {
    fn cmp(&self, other: &Self) -> Ordering {
        self.identity().cmp(&other.identity())
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("$")?;
        self.path.iter().try_for_each(|segment| match segment {
            PathSegment::Name(name) => write!(formatter, ".{name}"),
            PathSegment::Index(index) => write!(formatter, "[{index}]"),
        })?;
        write!(formatter, " {}: {}", self.rule, self.message)
    }
}

/// The violations one ingestion phase found: never empty, without two equal
/// violations, and in canonical order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violations(Vec<Violation>);

impl Violations {
    /// Of violations equal under path and rule, the first given is kept.
    pub(crate) fn from_unordered(violations: impl IntoIterator<Item = Violation>) -> Option<Self> {
        let canonical = canonical(violations);
        (!canonical.is_empty()).then_some(Self(canonical))
    }

    pub(crate) fn from_nonempty(
        first: Violation,
        rest: impl IntoIterator<Item = Violation>,
    ) -> Self {
        Self(canonical(std::iter::once(first).chain(rest)))
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Violation> {
        self.0.iter()
    }
}

/// A stable sort keeps the first of equal violations ahead of the rest, and
/// deduplication keeps that one.
fn canonical(violations: impl IntoIterator<Item = Violation>) -> Vec<Violation> {
    let mut canonical: Vec<Violation> = violations.into_iter().collect();
    canonical.sort();
    canonical.dedup();
    canonical
}

impl IntoIterator for Violations {
    type Item = Violation;
    type IntoIter = std::vec::IntoIter<Violation>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Violations {
    type Item = &'a Violation;
    type IntoIter = std::slice::Iter<'a, Violation>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests;
