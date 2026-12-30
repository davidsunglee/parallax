//! Object Query: the canonical query every surface builds, which read
//! planning resolves once against the model.

use crate::error::{Error, ErrorKind};
use crate::inheritance::SubtypeSelection;
use crate::model::{
    EntityId, EntityIdentity, EntityMetadata, FieldPosition, NullPlacement, SortDirection,
    TemporalDimension,
};
use crate::predicate::{FieldPath, Predicate, PredicateScope, Resolution, SubjectRead};
use crate::wire::ScalarInput;

/// The query a reader states, clause by clause, before it is resolved
/// against a model.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectQuery {
    /// `true` when the query is unfiltered, as its document states it.
    pub predicate: Predicate,
    /// The Sort Keys, most significant first, and no others: none is added
    /// to break a tie.
    pub order_by: Vec<SortKey>,
    /// The cap on the roots the query returns, which is positive.
    pub limit: Option<u64>,
    /// The Subtype Selection narrowing the result position, which the
    /// predicate and the Sort Keys resolve over.
    pub narrow_to: Option<SubtypeSelection>,
    /// The Include Paths, a set whose order and repetition mean nothing.
    pub includes: Vec<IncludePath>,
    /// The Temporal Selection of each dimension the query names, an instant
    /// as its author gave it.
    pub temporal: TemporalSelections<ScalarInput>,
}

/// What a read selects on one As-Of Axis, each instant an `At`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TemporalSelection<At> {
    /// The current milestone: the one whose interval is still open.
    Latest,
    /// The milestone whose half-open interval holds the instant.
    AsOf(At),
    /// Every milestone whose interval overlaps the half-open window from
    /// the first instant to the second.
    Range(At, At),
    /// Every milestone, with no condition on the dimension.
    History,
}

/// The Temporal Selection of each dimension, of which a query names one for
/// every As-Of Axis its entity declares and no other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TemporalSelections<At> {
    pub valid: Option<TemporalSelection<At>>,
    pub tx: Option<TemporalSelection<At>>,
}

impl<At> Default for TemporalSelections<At> {
    fn default() -> Self {
        Self {
            valid: None,
            tx: None,
        }
    }
}

impl<At> TemporalSelection<At> {
    /// The same selection, each instant as `at` gives it.
    #[must_use]
    pub fn map<B>(self, mut at: impl FnMut(At) -> B) -> TemporalSelection<B> {
        match self {
            Self::Latest => TemporalSelection::Latest,
            Self::AsOf(instant) => TemporalSelection::AsOf(at(instant)),
            Self::Range(start, end) => TemporalSelection::Range(at(start), at(end)),
            Self::History => TemporalSelection::History,
        }
    }

    /// The instant an as-of selection stands at; none for any other.
    pub(crate) const fn as_of(&self) -> Option<&At> {
        match self {
            Self::AsOf(instant) => Some(instant),
            Self::Latest | Self::Range(..) | Self::History => None,
        }
    }

    /// The window a range selection scans, its start and its end; none for
    /// any other.
    pub(crate) const fn range(&self) -> Option<(&At, &At)> {
        match self {
            Self::Range(start, end) => Some((start, end)),
            Self::Latest | Self::AsOf(_) | Self::History => None,
        }
    }

    /// Whether the selection scans milestones rather than pinning one.
    pub(crate) const fn scans(&self) -> bool {
        matches!(self, Self::Range(..) | Self::History)
    }

    /// The same selection, each instant as `at` gives it, or `at`'s first
    /// error.
    pub(crate) fn try_map<B, E>(
        self,
        mut at: impl FnMut(At) -> Result<B, E>,
    ) -> Result<TemporalSelection<B>, E> {
        Ok(match self {
            Self::Latest => TemporalSelection::Latest,
            Self::AsOf(instant) => TemporalSelection::AsOf(at(instant)?),
            Self::Range(start, end) => TemporalSelection::Range(at(start)?, at(end)?),
            Self::History => TemporalSelection::History,
        })
    }
}

impl<At> TemporalSelections<At> {
    /// The selection the query names for `dimension`.
    #[must_use]
    pub fn get(&self, dimension: TemporalDimension) -> Option<&TemporalSelection<At>> {
        match dimension {
            TemporalDimension::ValidTime => self.valid.as_ref(),
            TemporalDimension::TransactionTime => self.tx.as_ref(),
        }
    }

    /// Whether a read at the selections is a milestone set: one that scans
    /// milestones on some dimension.
    pub(crate) fn scans(&self) -> bool {
        [&self.valid, &self.tx]
            .into_iter()
            .flatten()
            .any(TemporalSelection::scans)
    }

    /// Each dimension the selections name, in canonical order.
    pub(crate) fn dimensions(&self) -> impl Iterator<Item = TemporalDimension> + '_ {
        TemporalDimension::ALL
            .into_iter()
            .filter(|&dimension| self.get(dimension).is_some())
    }

    /// The same selections, each instant as `at` gives it.
    #[must_use]
    pub fn map<B>(self, mut at: impl FnMut(At) -> B) -> TemporalSelections<B> {
        TemporalSelections {
            valid: self.valid.map(|selection| selection.map(&mut at)),
            tx: self.tx.map(|selection| selection.map(&mut at)),
        }
    }

    /// The selections with the instants left out: what a statement's text
    /// depends on.
    pub(crate) fn shape(&self) -> TemporalSelections<()>
    where
        At: Copy,
    {
        (*self).map(|_| ())
    }
}

impl ObjectQuery {
    /// The query selecting what `predicate` selects, unordered and uncapped.
    #[must_use]
    pub fn filtered(predicate: Predicate) -> Self {
        Self {
            predicate,
            order_by: Vec::new(),
            limit: None,
            narrow_to: None,
            includes: Vec::new(),
            temporal: TemporalSelections::default(),
        }
    }
}

/// An Include Path: the relationship each of its segments follows, from the
/// queried entity onward, and the root objects it follows them from.
#[derive(Debug, Clone, PartialEq)]
pub struct IncludePath {
    /// The Subtype Selection guarding the path's root: the path is followed
    /// from the root objects of its concretes alone.
    pub applies_to: Option<SubtypeSelection>,
    pub segments: Vec<IncludeSegment>,
}

/// One relationship an Include Path follows: a field of the entity the
/// path has reached, and the Subtype Selection narrowing its target into a
/// view of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct IncludeSegment {
    pub relationship: FieldPath,
    pub narrow_to: Option<SubtypeSelection>,
}

impl From<FieldPath> for IncludeSegment {
    fn from(relationship: FieldPath) -> Self {
        Self {
            relationship,
            narrow_to: None,
        }
    }
}

/// One ordering term: the attribute it orders by, and its direction and
/// where it sorts a null where its author stated them, each otherwise the
/// default.
#[derive(Debug, Clone, PartialEq)]
pub struct SortKey {
    pub attribute: FieldPath,
    pub direction: Option<SortDirection>,
    pub nulls: Option<NullPlacement>,
}

/// An ordering term resolved against the entity whose rows it orders: an
/// authored Sort Key, or a term of a relationship's declared order. The
/// placement of a field that is never null orders nothing, so it takes the
/// default and both spellings share one statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FieldSortKey {
    /// The entity whose attributes `field` indexes: the ordered position,
    /// or a subtype its narrowing selects.
    pub(crate) entity: EntityId,
    pub(crate) field: FieldPosition,
    pub(crate) direction: SortDirection,
    pub(crate) nulls: NullPlacement,
}

impl SortKey {
    /// The term the key states at `position`, and the entity its attribute's
    /// path names there.
    fn resolve<'m>(
        &self,
        position: &PredicateScope<'m>,
    ) -> Result<(FieldSortKey, &'m EntityIdentity), Error> {
        let subject = self.attribute.subject_at(position, SubjectRead::Value)?;
        let refused = |why: &str| {
            Error::new(
                ErrorKind::Usage,
                "query-clause-invalid",
                format!(
                    "{} {why}, and a Sort Key orders by an attribute of the queried entity",
                    self.attribute
                ),
            )
        };
        if subject.navigates() {
            return Err(refused("reaches through a relationship"));
        }
        let (entity, field) = subject
            .attribute()
            .ok_or_else(|| refused("names a value object's field"))?;
        let term = FieldSortKey::new(
            entity,
            field,
            self.direction.unwrap_or_default(),
            self.nulls.unwrap_or_default(),
        );
        Ok((term, subject.named()))
    }
}

impl FieldSortKey {
    /// The term ordering `entity`'s rows by `field`.
    pub(crate) fn new(
        entity: EntityMetadata<'_>,
        field: FieldPosition,
        direction: SortDirection,
        nulls: NullPlacement,
    ) -> Self {
        Self {
            entity: entity.id(),
            field,
            direction,
            nulls: if entity.field(field).nullable() {
                nulls
            } else {
                NullPlacement::default()
            },
        }
    }

    /// The ascending term over `field` of `entity`, which is never null.
    pub(crate) fn ascending(entity: EntityId, field: FieldPosition) -> Self {
        Self {
            entity,
            field,
            direction: SortDirection::Ascending,
            nulls: NullPlacement::default(),
        }
    }
}

/// The Sort Keys `keys` resolved at the position their ordered rows
/// occupy, each attribute once: rows a key leaves tied agree on its
/// attribute, so a later key over it could never change the order. Each
/// key's path is respelled where `resolution` respells the query.
pub(crate) fn ordering(
    keys: &mut [SortKey],
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<Vec<FieldSortKey>, Error> {
    let mut terms: Vec<FieldSortKey> = Vec::with_capacity(keys.len());
    for key in keys {
        let (term, named) = key.resolve(position)?;
        if terms.iter().any(|earlier| earlier.field == term.field) {
            return Err(Error::new(
                ErrorKind::Usage,
                "sort-key-duplicate-attribute",
                format!(
                    "{} repeats an attribute an earlier Sort Key already orders by",
                    key.attribute
                ),
            ));
        }
        resolution.respell_path(&mut key.attribute, named, position);
        terms.push(term);
    }
    Ok(terms)
}

/// The cap `limit` states, which is positive.
pub(crate) fn cap(limit: Option<u64>) -> Result<Option<u64>, Error> {
    match limit {
        Some(0) => Err(Error::new(
            ErrorKind::Usage,
            "query-clause-invalid",
            "a query caps its roots at a positive count, and this one at none",
        )),
        limit => Ok(limit),
    }
}
