//! The value an edit of an object derives, which is also what a write of
//! the edit takes.

use std::fmt;
use std::ops::Deref;
use std::sync::OnceLock;

use parallax_core::Error;

use crate::family::ConcreteEntity;
use crate::snapshot::{Node, Representation, Wire, WireObject};
use crate::write::{Edit, Inserted, Replacement, WriteLicense};

mod sealed {
    use crate::snapshot::{Node, Representation};

    pub trait EditSource<R: Representation> {
        /// The node holding the object and what licenses a write of it.
        fn node(&self) -> &Node<R>;

        fn into_node(self) -> Node<R>;
    }
}

/// An object an edit derives a value from: a [`Node`] a read published, or
/// an [`Inserted`] object.
pub trait EditSource<R: Representation>:
    sealed::EditSource<R> + Clone + Deref<Target = R::Row>
{
}

impl<R: Representation> sealed::EditSource<R> for Node<R> {
    fn node(&self) -> &Self {
        self
    }

    fn into_node(self) -> Self {
        self
    }
}

impl<R: Representation> EditSource<R> for Node<R> {}

impl<R: Representation> sealed::EditSource<R> for Inserted<R> {
    fn node(&self) -> &Node<R> {
        self.as_node()
    }

    fn into_node(self) -> Node<R> {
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
    draft: R::Draft,
    /// Derived when it is first read, so an edit only written derives none.
    value: OnceLock<Result<Node<R>, Error>>,
}

impl<R: Representation, O: EditSource<R>> Edited<R, O> {
    pub(crate) fn new(source: O, mut draft: R::Draft, assign: impl FnOnce(&mut R::Draft)) -> Self {
        assign(&mut draft);
        Self {
            source,
            draft,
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
        Self::new(self.source.clone(), self.draft.clone(), assign)
    }

    /// Whether every assignment is one the edited object's entity admits.
    ///
    /// # Errors
    ///
    /// The refusal a write of the edit answers for what it assigns.
    pub fn check(&self) -> Result<(), Error> {
        self.derived().as_ref().map(drop).map_err(Clone::clone)
    }

    /// The value's canonical Wire value, without the relationships the read
    /// of its source loaded.
    #[must_use]
    pub fn to_wire(&self) -> WireObject {
        self.value().object_to_wire()
    }

    fn derived(&self) -> &Result<Node<R>, Error> {
        self.value
            .get_or_init(|| self.source.node().derived(self.draft.clone()))
    }

    fn value(&self) -> &Node<R> {
        self.derived()
            .as_ref()
            .unwrap_or_else(|_| self.source.node())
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
            draft: self.draft.clone(),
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
        Self::drafted(
            WriteLicense::SourceBacked(edited.source.into_node()),
            edited.draft,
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
