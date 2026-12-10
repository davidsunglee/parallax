//! Object Query: the canonical query every surface builds, which read
//! planning resolves once against the model.

use crate::predicate::Predicate;

/// The query a reader states, clause by clause, before it is resolved
/// against a model.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectQuery {
    /// `true` when the query is unfiltered, as its document states it.
    pub predicate: Predicate,
}
