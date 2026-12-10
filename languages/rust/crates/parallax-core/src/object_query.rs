//! Object Query: the canonical query every surface builds, which read
//! planning resolves once against the model.

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, MemberPosition, NullPlacement, SortDirection};
use crate::predicate::{Path, Position, Predicate, Reading};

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
}

impl ObjectQuery {
    /// The query selecting what `predicate` selects, unordered and uncapped.
    #[must_use]
    pub fn filtered(predicate: Predicate) -> Self {
        Self {
            predicate,
            order_by: Vec::new(),
            limit: None,
        }
    }
}

/// One ordering term: the attribute it orders by, its direction, and where
/// it sorts a null.
#[derive(Debug, Clone, PartialEq)]
pub struct SortKey {
    pub attribute: Path,
    pub direction: SortDirection,
    pub nulls: NullPlacement,
}

/// A Sort Key resolved against the queried entity. The placement of a member
/// that is never null orders nothing, so it takes the default and both
/// spellings share one statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct OrderTerm {
    pub(crate) member: MemberPosition,
    pub(crate) direction: SortDirection,
    pub(crate) nulls: NullPlacement,
}

impl SortKey {
    pub(crate) fn resolve(self, entity: EntityMetadata<'_>) -> Result<OrderTerm, Error> {
        let subject = self
            .attribute
            .field(Position::queried(entity), Reading::Value)?;
        if !subject.hops.is_empty() {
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
        let member = subject.member;
        Ok(OrderTerm {
            member,
            direction: self.direction,
            nulls: if entity.member(member).nullable() {
                self.nulls
            } else {
                NullPlacement::default()
            },
        })
    }
}

/// The Sort Keys `keys` resolved against `entity`, each attribute once:
/// rows a key leaves tied agree on its attribute, so a later key over it
/// could never change the order.
pub(crate) fn ordering(
    keys: Vec<SortKey>,
    entity: EntityMetadata<'_>,
) -> Result<Vec<OrderTerm>, Error> {
    let mut terms: Vec<OrderTerm> = Vec::with_capacity(keys.len());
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
