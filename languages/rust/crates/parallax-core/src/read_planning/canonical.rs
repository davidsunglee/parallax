//! An object query's canonical document: the clauses its author wrote, with
//! every name, literal and set spelled as `m-object-query` serializes it.

use std::collections::BTreeSet;

use super::{JudgedQuery, ResolvedPath};
use crate::error::Error;
use crate::inheritance::{SubtypeSelection, spelling};
use crate::model::{EntityIdentity, EntityMetadata};
use crate::object_query::{IncludePath, IncludeSegment, ObjectQuery};
use crate::predicate::{Path, Resolution, Respelling};
use crate::value::Value;
use crate::wire::ScalarInput;

impl ObjectQuery {
    /// The canonical document of the query over `entity`, as its `target`
    /// and its other clauses, which a read of it there would be planned from
    /// alike. It holds what the query states and adds nothing: the
    /// predicate's nodes and the Sort Keys in the order they were written,
    /// and a Sort Key's direction and placement only where they were stated.
    ///
    /// # Errors
    ///
    /// The refusal a [`ReadPlan`](crate::ReadPlan) of the query names where
    /// the model does not admit a clause, then `reference-ambiguous-entity-name`
    /// for an entity no reference spells. A query whose combination of
    /// clauses Parallax does not execute yet has a document all the same.
    pub fn canonical(mut self, entity: EntityMetadata<'_>) -> Result<(String, Self), Error> {
        let mut resolution = Resolution {
            respelling: Some(Respelling::default()),
            ..Resolution::default()
        };
        let judged = JudgedQuery::of(entity, &mut self, &mut resolution)?;
        let target = spelling(entity, entity.identity())?;
        resolution.respelling.map_or(Ok(()), Respelling::finish)?;
        let temporal = judged
            .temporal
            .map(|instant| ScalarInput::Value(Value::Timestamp(instant)));
        Ok((target, Self { temporal, ..self }))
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

/// The canonical set `includes` states from `entity`, where each follows the
/// path of `followed` at its place. Paths are one path here only where they
/// are spelled alike: two narrowings that select the same concretes under
/// different names stay two, which planning reads as one view.
pub(super) fn includes<'m>(
    includes: &[IncludePath],
    followed: &[ResolvedPath<'m>],
    entity: EntityMetadata<'m>,
) -> Result<Vec<IncludePath>, Error> {
    let paths = includes
        .iter()
        .zip(followed)
        .map(|(path, followed)| spelled(path, followed, entity))
        .collect::<BTreeSet<_>>();
    let naming = |identities: &Option<BTreeSet<_>>| {
        let identities = identities.clone();
        identities
            .map(|identities| SubtypeSelection::naming(entity, identities))
            .transpose()
    };
    paths
        .iter()
        .filter(|path| !paths.iter().any(|other| path.extended_by(other)))
        .map(|path| {
            let segments = path.segments.iter().map(|segment| {
                let (declaring, name) = segment.relationship;
                Ok(IncludeSegment {
                    relationship: Path::qualified(spelling(entity, declaring)?, name),
                    narrow_to: naming(&segment.narrow_to)?,
                })
            });
            Ok(IncludePath {
                segments: segments.collect::<Result<_, Error>>()?,
                applies_to: naming(&path.guard)?,
            })
        })
        .collect()
}

fn spelled<'m>(
    path: &IncludePath,
    followed: &ResolvedPath<'m>,
    entity: EntityMetadata<'m>,
) -> SpelledPath<'m> {
    let identities = |selection: &SubtypeSelection| selection.identities(entity);
    let segments = path
        .segments
        .iter()
        .zip(&followed.navigations)
        .map(|(segment, navigation)| SpelledSegment {
            relationship: navigation.followed.identity(),
            narrow_to: segment.narrow_to.as_ref().map(identities),
        })
        .collect();
    SpelledPath {
        segments,
        guard: path.applies_to.as_ref().map(identities),
    }
}
