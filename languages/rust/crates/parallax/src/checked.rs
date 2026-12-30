//! What a checked read publishes: every root in result order, each a node
//! or, where its stored data contradicts the model, an invalid root in its
//! place.

use std::fmt;
use std::iter::FusedIterator;
use std::sync::Arc;

use parallax_core::{ClassifiedRoot, Error, FetchedGraph, InvalidRoot, ModelEdition, ObjectOrigin};

use crate::snapshot::{Node, Publisher, Representation, Snapshot};

/// Every root one checked read selected, in result order: a frozen value,
/// as a [`Snapshot`] is.
pub struct CheckedSnapshot<R: Representation> {
    nodes: Snapshot<R>,
    /// Each invalid root, by its index among the roots, in result order.
    invalid: Arc<[ClassifiedRoot]>,
}

impl<R: Representation> CheckedSnapshot<R> {
    /// Every root `fetched` holds, refused whole where one fails.
    pub(crate) fn publish(
        publisher: Publisher<'_>,
        fetched: FetchedGraph,
        origin: ObjectOrigin,
    ) -> Result<Self, Error> {
        let (roots, failure) = Self::prefix(publisher, fetched, origin);
        failure.map_or(Ok(roots), Err)
    }

    /// The roots `fetched` holds before the first that fails, and that
    /// root's failure.
    pub(crate) fn prefix(
        publisher: Publisher<'_>,
        fetched: FetchedGraph,
        origin: ObjectOrigin,
    ) -> (Self, Option<Error>) {
        let (nodes, outcomes) = Snapshot::classified(publisher, fetched, origin);
        let roots = Self {
            nodes,
            invalid: outcomes.classified.into(),
        };
        (roots, outcomes.failure)
    }

    /// How many roots the read selected, invalid ones among them.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len() + self.invalid.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The edition of the model the read was served under.
    #[must_use]
    pub fn edition(&self) -> &ModelEdition {
        self.nodes.edition()
    }

    #[must_use]
    pub fn first(&self) -> Option<Result<Node<R>, InvalidRoot>> {
        self.get(0)
    }

    /// The root at `index`.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Result<Node<R>, InvalidRoot>> {
        let before = self
            .invalid
            .partition_point(|invalid| (invalid.index as usize) < index);
        match self.invalid.get(before) {
            Some(invalid) if invalid.index as usize == index => Some(Err(invalid.root.clone())),
            _ => self.nodes.get(index - before).map(Ok),
        }
    }

    #[must_use]
    pub fn iter(&self) -> CheckedIter<R> {
        CheckedIter {
            roots: self.clone(),
            start: 0,
            end: self.len(),
        }
    }
}

impl<R: Representation> Clone for CheckedSnapshot<R> {
    fn clone(&self) -> Self {
        Self {
            nodes: self.nodes.clone(),
            invalid: Arc::clone(&self.invalid),
        }
    }
}

impl<R: Representation> fmt::Debug for CheckedSnapshot<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CheckedSnapshot")
            .field("nodes", &self.nodes)
            .field("invalid", &self.invalid.len())
            .finish()
    }
}

impl<R: Representation> IntoIterator for &CheckedSnapshot<R> {
    type Item = Result<Node<R>, InvalidRoot>;
    type IntoIter = CheckedIter<R>;

    fn into_iter(self) -> CheckedIter<R> {
        self.iter()
    }
}

/// One page of the roots one checked read selected, in result order, and
/// whether another root follows it.
pub struct CheckedSnapshotPage<R: Representation> {
    roots: CheckedSnapshot<R>,
    has_next: bool,
}

impl<R: Representation> CheckedSnapshotPage<R> {
    pub(crate) fn publish(
        publisher: Publisher<'_>,
        fetched: FetchedGraph,
        origin: ObjectOrigin,
    ) -> Result<Self, Error> {
        let has_next = fetched.has_next();
        Ok(Self {
            roots: CheckedSnapshot::publish(publisher, fetched, origin)?,
            has_next,
        })
    }

    /// Whether a root follows the page in the order it was read in.
    #[must_use]
    pub fn has_next(&self) -> bool {
        self.has_next
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.roots.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// The edition of the model the page was served under.
    #[must_use]
    pub fn edition(&self) -> &ModelEdition {
        self.roots.edition()
    }

    #[must_use]
    pub fn first(&self) -> Option<Result<Node<R>, InvalidRoot>> {
        self.roots.first()
    }

    /// The page's root at `index`.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Result<Node<R>, InvalidRoot>> {
        self.roots.get(index)
    }

    #[must_use]
    pub fn iter(&self) -> CheckedIter<R> {
        self.roots.iter()
    }
}

impl<R: Representation> Clone for CheckedSnapshotPage<R> {
    fn clone(&self) -> Self {
        Self {
            roots: self.roots.clone(),
            has_next: self.has_next,
        }
    }
}

impl<R: Representation> fmt::Debug for CheckedSnapshotPage<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CheckedSnapshotPage")
            .field("roots", &self.roots)
            .field("has_next", &self.has_next)
            .finish()
    }
}

impl<R: Representation> IntoIterator for &CheckedSnapshotPage<R> {
    type Item = Result<Node<R>, InvalidRoot>;
    type IntoIter = CheckedIter<R>;

    fn into_iter(self) -> CheckedIter<R> {
        self.iter()
    }
}

/// The roots of a checked snapshot or page, in result order. It holds its
/// snapshot, so it outlives what it iterates.
pub struct CheckedIter<R: Representation> {
    roots: CheckedSnapshot<R>,
    start: usize,
    end: usize,
}

impl<R: Representation> Iterator for CheckedIter<R> {
    type Item = Result<Node<R>, InvalidRoot>;

    fn next(&mut self) -> Option<Result<Node<R>, InvalidRoot>> {
        let index = (self.start < self.end).then(|| {
            self.start += 1;
            self.start - 1
        })?;
        self.roots.get(index)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.end - self.start, Some(self.end - self.start))
    }
}

impl<R: Representation> ExactSizeIterator for CheckedIter<R> {}

impl<R: Representation> FusedIterator for CheckedIter<R> {}

impl<R: Representation> Clone for CheckedIter<R> {
    fn clone(&self) -> Self {
        Self {
            roots: self.roots.clone(),
            start: self.start,
            end: self.end,
        }
    }
}

impl<R: Representation> fmt::Debug for CheckedIter<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CheckedIter")
            .field("remaining", &(self.end - self.start))
            .finish_non_exhaustive()
    }
}
