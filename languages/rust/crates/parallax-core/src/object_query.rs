//! Object Query: the canonical query every surface builds, which read
//! planning resolves once against the model.

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, MemberPosition, NullPlacement, SortDirection};
use crate::predicate::{Path, Predicate, PredicateScope, Reading};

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
    /// The Include Paths, a set whose order and repetition mean nothing.
    pub includes: Vec<IncludePath>,
    /// The first clause the query states that Parallax reads and does not
    /// build yet, which resolution refuses once the rest is diagnosed.
    pub unbuilt: Option<UnbuiltClause>,
}

/// A clause the canonical query document admits and Parallax does not
/// build yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnbuiltClause {
    /// `narrowTo`: a Subtype Selection of the result position.
    ResultNarrowing,
    /// `temporal`: a Temporal Selection.
    TemporalSelection,
    /// A `narrow` predicate node.
    PredicateNarrowing,
    /// An Include Path's `appliesTo` guard.
    SourceGuard,
    /// An Include Path segment's `narrowTo`.
    SegmentNarrowing,
}

impl UnbuiltClause {
    pub(crate) fn refusal(self) -> Error {
        let clause = match self {
            Self::ResultNarrowing => "the result narrowing `narrowTo`",
            Self::TemporalSelection => "the Temporal Selection `temporal`",
            Self::PredicateNarrowing => "the predicate node `narrow`",
            Self::SourceGuard => "the Include Path guard `appliesTo`",
            Self::SegmentNarrowing => "the Include Path segment narrowing `narrowTo`",
        };
        Error::new(
            ErrorKind::Usage,
            "query-feature-unsupported",
            format!("the query states {clause}, which Parallax does not execute yet"),
        )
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
            includes: Vec::new(),
            unbuilt: None,
        }
    }
}

/// An Include Path: the relationship each of its segments follows, from the
/// queried entity onward. Each segment names one member of the entity the
/// path has reached.
#[derive(Debug, Clone, PartialEq)]
pub struct IncludePath {
    pub segments: Vec<Path>,
}

/// One ordering term: the attribute it orders by, its direction, and where
/// it sorts a null.
#[derive(Debug, Clone, PartialEq)]
pub struct SortKey {
    pub attribute: Path,
    pub direction: SortDirection,
    pub nulls: NullPlacement,
}

/// An ordering term resolved against the entity whose rows it orders: an
/// authored Sort Key, or a term of a relationship's declared order. The
/// placement of a member that is never null orders nothing, so it takes the
/// default and both spellings share one statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MemberSortKey {
    pub(crate) member: MemberPosition,
    pub(crate) direction: SortDirection,
    pub(crate) nulls: NullPlacement,
}

impl SortKey {
    pub(crate) fn resolve(self, entity: EntityMetadata<'_>) -> Result<MemberSortKey, Error> {
        let subject = self
            .attribute
            .field(PredicateScope::queried(entity), Reading::Value)?;
        if !subject.navigations.is_empty() {
            return Err(Error::new(
                ErrorKind::Usage,
                "query-clause-invalid",
                format!(
                    "{} reaches through a relationship, and a Sort Key orders by an attribute of \
                     the queried entity",
                    self.attribute
                ),
            ));
        }
        Ok(MemberSortKey::new(
            entity,
            subject.member,
            self.direction,
            self.nulls,
        ))
    }
}

impl MemberSortKey {
    /// The term ordering `entity`'s rows by `member`.
    pub(crate) fn new(
        entity: EntityMetadata<'_>,
        member: MemberPosition,
        direction: SortDirection,
        nulls: NullPlacement,
    ) -> Self {
        Self {
            member,
            direction,
            nulls: if entity.member(member).nullable() {
                nulls
            } else {
                NullPlacement::default()
            },
        }
    }

    /// The ascending term over `member`, which is never null.
    pub(crate) fn ascending(member: MemberPosition) -> Self {
        Self {
            member,
            direction: SortDirection::Ascending,
            nulls: NullPlacement::default(),
        }
    }
}

/// The Sort Keys `keys` resolved against `entity`, each attribute once:
/// rows a key leaves tied agree on its attribute, so a later key over it
/// could never change the order.
pub(crate) fn ordering(
    keys: Vec<SortKey>,
    entity: EntityMetadata<'_>,
) -> Result<Vec<MemberSortKey>, Error> {
    let mut terms: Vec<MemberSortKey> = Vec::with_capacity(keys.len());
    for key in keys {
        let attribute = key.attribute.to_string();
        let term = key.resolve(entity)?;
        if terms.iter().any(|earlier| earlier.member == term.member) {
            return Err(Error::new(
                ErrorKind::Usage,
                "sort-key-duplicate-attribute",
                format!("{attribute} repeats an attribute an earlier Sort Key already orders by"),
            ));
        }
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
