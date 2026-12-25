//! An object query's canonical document: the clauses its author wrote, with
//! every name, literal and set spelled as `m-object-query` serializes it.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::{JudgedQuery, followed};
use crate::error::Error;
use crate::inheritance::{ConcreteSelection, SubtypeSelection};
use crate::model::{EntityIdentity, EntityMetadata};
use crate::object_query::{IncludePath, IncludeSegment, ObjectQuery};
use crate::predicate::{Path, PredicateScope};
use crate::value::Value;
use crate::wire::ScalarInput;

impl ObjectQuery {
    /// The query's canonical document over `entity`, which a read of it
    /// there would be planned from alike. It holds what the query states and
    /// adds nothing: the predicate's nodes and the Sort Keys in the order
    /// they were written, and a Sort Key's direction and placement only
    /// where they were stated.
    ///
    /// # Errors
    ///
    /// The refusal a [`ReadPlan`](crate::ReadPlan) of the query names where
    /// the model does not admit a clause. A query whose combination of
    /// clauses Parallax does not execute yet has a document all the same.
    pub fn canonical(self, entity: EntityMetadata<'_>) -> Result<Self, Error> {
        let judged = JudgedQuery::of(entity, self.clone())?;
        let position = PredicateScope::queried(entity, Arc::clone(&judged.selection.concretes));
        let order_by: Result<_, Error> = self
            .order_by
            .into_iter()
            .map(|key| key.canonical(&position))
            .collect();
        let narrow_to = self
            .narrow_to
            .map(|narrowing| narrowing.identities(entity).map(SubtypeSelection::naming))
            .transpose();
        Ok(Self {
            predicate: self.predicate.canonical(&position)?,
            order_by: order_by?,
            limit: judged.limit,
            narrow_to: narrow_to?,
            includes: canonical_includes(&self.includes, entity, &judged.selection)?,
            temporal: judged
                .temporal
                .map(|instant| ScalarInput::Value(Value::Timestamp(instant))),
        })
    }
}

/// An Include Path by its spelling alone, ordered as `m-object-query` orders
/// the canonical set: by each segment's relationship and then its narrowing,
/// and last by the guard, an absent selection before any authored one.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct SpelledPath<'m> {
    segments: Vec<SpelledSegment<'m>>,
    guard: Option<BTreeSet<&'m EntityIdentity>>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct SpelledSegment<'m> {
    relationship: (&'m EntityIdentity, &'m str),
    narrow_to: Option<BTreeSet<&'m EntityIdentity>>,
}

impl SpelledPath<'_> {
    /// Whether `other` follows this path's every segment and further ones,
    /// from the same guard.
    fn extended_by(&self, other: &Self) -> bool {
        self.guard == other.guard
            && other.segments.len() > self.segments.len()
            && other.segments.starts_with(&self.segments)
    }
}

/// The canonical set `includes` states from `entity`, whose read selects
/// `selection`. Paths are one path here only where they are spelled alike:
/// two narrowings that select the same concretes under different names stay
/// two, which planning reads as one view.
fn canonical_includes(
    includes: &[IncludePath],
    entity: EntityMetadata<'_>,
    selection: &ConcreteSelection,
) -> Result<Vec<IncludePath>, Error> {
    let paths: Result<BTreeSet<_>, _> = includes
        .iter()
        .map(|path| spelled(path, entity, selection))
        .collect();
    let paths = paths?;
    Ok(paths
        .iter()
        .filter(|path| !paths.iter().any(|other| path.extended_by(other)))
        .map(|path| IncludePath {
            applies_to: path.guard.clone().map(SubtypeSelection::naming),
            segments: path
                .segments
                .iter()
                .map(|segment| IncludeSegment {
                    relationship: Path::qualified(segment.relationship.0, segment.relationship.1),
                    narrow_to: segment.narrow_to.clone().map(SubtypeSelection::naming),
                })
                .collect(),
        })
        .collect())
}

fn spelled<'m>(
    path: &IncludePath,
    entity: EntityMetadata<'m>,
    selection: &ConcreteSelection,
) -> Result<SpelledPath<'m>, Error> {
    let identities = |selection: Option<&SubtypeSelection>| {
        selection
            .map(|selection| selection.identities(entity))
            .transpose()
    };
    let navigations = followed(path, entity, selection)?.navigations;
    let segments: Result<_, Error> = path
        .segments
        .iter()
        .zip(navigations)
        .map(|(segment, navigation)| {
            Ok(SpelledSegment {
                relationship: navigation.followed.identity(),
                narrow_to: identities(segment.narrow_to.as_ref())?,
            })
        })
        .collect();
    Ok(SpelledPath {
        segments: segments?,
        guard: identities(path.applies_to.as_ref())?,
    })
}
