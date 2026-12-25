//! The value an edit of an object derives, which is also what a write of
//! the edit takes.

use std::fmt;
use std::ops::Deref;
use std::sync::OnceLock;

use parallax_core::{Assignments, EntityRow, Error};

use crate::family::ConcreteEntity;
use crate::snapshot::{Node, Representation, Wire, WireObject};
use crate::write::{Drafts, Edit, Inserted, Replacement, WriteLicense};

use sealed::Internal;

mod sealed {
    use crate::snapshot::{Node, Representation};

    /// What a caller of the conversions below presents. Naming
    /// [`EditSource`](super::EditSource) as a bound brings them into scope,
    /// and the node of an inserted object has accessors the object must not
    /// offer, so only this crate has one.
    pub struct Internal(pub(super) ());

    pub trait EditSource<R: Representation> {
        /// The node holding the object and what licenses a write of it.
        fn node(&self, _: Internal) -> &Node<R>;

        fn into_node(self, _: Internal) -> Node<R>;
    }
}

/// An object an edit derives a value from: a [`Node`] a read published, or
/// an [`Inserted`] object.
pub trait EditSource<R: Representation>:
    sealed::EditSource<R> + Clone + Deref<Target = R::Row>
{
}

impl<R: Representation> sealed::EditSource<R> for Node<R> {
    fn node(&self, _: Internal) -> &Self {
        self
    }

    fn into_node(self, _: Internal) -> Self {
        self
    }
}

impl<R: Representation> EditSource<R> for Node<R> {}

impl<R: Representation> sealed::EditSource<R> for Inserted<R> {
    fn node(&self, _: Internal) -> &Node<R> {
        self.as_node()
    }

    fn into_node(self, _: Internal) -> Node<R> {
        self.into_node()
    }
}

impl<R: Representation> EditSource<R> for Inserted<R> {}

/// The value an edit derives from an object: it dereferences to the
/// object's struct or Wire row with every field the edit assigns replaced,
/// and `amend` and `replace` take it. The object itself is never changed.
///
/// `O` is the object edited, a [`Node`] or an [`Inserted`] object, which
/// [`source`](Self::source) answers and which keeps its snapshot alive. What
/// no edit assigns is read there: the relationships the object's read
/// loaded, its version and its milestone.
///
/// An edit whose write would be refused for what it assigns, such as a Wire
/// edit naming a field its entity does not declare, derives no value: it
/// reads as its source, and [`check`](Self::check) answers the refusal.
pub struct Edited<R: Representation, O = Node<R>> {
    source: O,
    drafts: Drafts<R::Draft>,
    /// What the drafts assign, judged when the value is first asked for or
    /// checked, which an amendment then writes.
    assignments: OnceLock<Result<Assignments, Error>>,
    /// The object read as its struct or row, derived when it first is.
    value: OnceLock<Result<Node<R>, Error>>,
}

impl<R: Representation, O: EditSource<R>> Edited<R, O> {
    pub(crate) fn new(source: O, drafts: Drafts<R::Draft>) -> Self {
        Self {
            source,
            drafts,
            assignments: OnceLock::new(),
            value: OnceLock::new(),
        }
    }

    /// The object the edit was made of, unchanged by it.
    #[must_use]
    pub fn source(&self) -> &O {
        &self.source
    }

    /// A further edit of the value, which assigns every field this one does
    /// and what `assign` assigns, whose value a field both assign holds.
    #[must_use]
    pub fn edit(&self, assign: impl FnOnce(&mut R::Draft)) -> Self {
        Self::new(self.source.clone(), self.drafts.clone().then(assign))
    }

    /// Whether every assignment is one the edited object's entity admits.
    ///
    /// # Errors
    ///
    /// The refusal a write of the edit answers for what it assigns.
    pub fn check(&self) -> Result<(), Error> {
        self.assignments().as_ref().map(drop).map_err(Clone::clone)
    }

    /// The value's canonical Wire value, without the relationships the read
    /// of its source loaded.
    #[must_use]
    pub fn to_wire(&self) -> WireObject {
        let row = self.row().unwrap_or_else(|_| self.source_node().wire_row());
        self.source_node().row_to_wire(row)
    }

    fn source_node(&self) -> &Node<R> {
        self.source.node(Internal(()))
    }

    fn assignments(&self) -> &Result<Assignments, Error> {
        self.assignments.get_or_init(|| {
            let entity = self.source_node().entity();
            Assignments::judged(entity, R::payload(self.drafts.clone(), entity))
        })
    }

    /// The complete row the edit derives.
    fn row(&self) -> Result<EntityRow, Error> {
        let assignments = self.assignments().as_ref().map_err(Clone::clone)?;
        Ok(assignments.derived(self.source_node().wire_row()))
    }

    fn derived(&self) -> &Result<Node<R>, Error> {
        self.value
            .get_or_init(|| self.row().and_then(|row| self.source_node().holding(row)))
    }

    fn value(&self) -> &Node<R> {
        self.derived()
            .as_ref()
            .unwrap_or_else(|_| self.source_node())
    }
}

impl<R: Representation, O: EditSource<R>> Deref for Edited<R, O> {
    type Target = R::Row;

    fn deref(&self) -> &R::Row {
        self.value()
    }
}

impl<R: Representation, O: Clone> Clone for Edited<R, O> {
    fn clone(&self) -> Self {
        Self {
            source: self.source.clone(),
            drafts: self.drafts.clone(),
            assignments: self.assignments.clone(),
            value: self.value.clone(),
        }
    }
}

/// Prints the value as its [`Node`] would print, or the refusal of an edit
/// that derives none.
impl<R: Representation, O: EditSource<R>> fmt::Debug for Edited<R, O> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("Edited")
            .field(self.derived())
            .finish()
    }
}

impl<R: Representation, O: EditSource<R>> From<Edited<R, O>> for Edit<R> {
    fn from(edited: Edited<R, O>) -> Self {
        Self::judged(
            WriteLicense::SourceBacked(edited.source.into_node(Internal(()))),
            edited.drafts,
            edited.assignments.into_inner(),
        )
    }
}

impl<T: ConcreteEntity, O: EditSource<T>> From<Edited<T, O>> for Replacement<T> {
    fn from(edited: Edited<T, O>) -> Self {
        Edit::from(edited).into()
    }
}

impl<O: EditSource<Wire>> From<Edited<Wire, O>> for Replacement<Wire> {
    fn from(edited: Edited<Wire, O>) -> Self {
        Edit::from(edited).into()
    }
}
