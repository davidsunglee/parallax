//! What a writable transaction's verbs take, and the handles an insertion
//! answers.

use std::any::TypeId;
use std::fmt;
use std::future::{Future, IntoFuture};
use std::ops::Deref;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

use parallax_core::{EntityMetadata, EntityRow, Error, Payload, Source, Value, entity_named};

use crate::database::{Root, TxnContext};
use crate::entity::Entity;
use crate::field_type::CarriedScalar;
use crate::framework_owned::FrameworkOwned;
use crate::read::MemberWriter;
use crate::read::sealed::ReadSource;
use crate::snapshot::{Node, Representation, Wire, WireObject};

/// One editable field of a draft: unassigned until `set`, which records
/// the value it is handed, null included, and when the field was first
/// assigned.
pub struct Assignment<T>(Option<(u64, T)>);

/// The process-wide sequence an assignment's place is drawn from, so a
/// draft's assignments sort into the order their author stated them, which
/// the fields' declaration order does not keep.
static STATED: AtomicU64 = AtomicU64::new(0);

impl<T> Assignment<T> {
    /// Assigns `value` to the field. A later `set` replaces its value and
    /// keeps the place it was first assigned.
    pub fn set(&mut self, value: impl Assignable<T>) {
        let stated = self.0.as_ref().map_or_else(
            || STATED.fetch_add(1, Ordering::Relaxed),
            |(stated, _)| *stated,
        );
        self.0 = Some((stated, value.into_field()));
    }

    pub(crate) fn value(&self) -> Option<(u64, &T)> {
        self.0.as_ref().map(|(stated, value)| (*stated, value))
    }
}

impl<T> Default for Assignment<T> {
    fn default() -> Self {
        Self(None)
    }
}

mod sealed {
    pub trait Assignable<T> {}

    pub trait InsertPayload {}

    pub trait WriteSource {}
}

/// What a field of type `T` can be assigned: a `T`, a value a `T` is built
/// from, such as a `&str` for a `String`, and for an optional scalar field
/// the value it holds, so that `note.set("gift")` assigns `Some("gift")`.
pub trait Assignable<T>: sealed::Assignable<T> {
    #[doc(hidden)]
    fn into_field(self) -> T;
}

impl<T> sealed::Assignable<T> for T {}

impl<T> Assignable<T> for T {
    fn into_field(self) -> T {
        self
    }
}

impl<S: CarriedScalar> sealed::Assignable<Option<S>> for S {}

impl<S: CarriedScalar> Assignable<Option<S>> for S {
    fn into_field(self) -> Option<S> {
        Some(self)
    }
}

impl sealed::Assignable<String> for &str {}

impl Assignable<String> for &str {
    fn into_field(self) -> String {
        self.to_owned()
    }
}

impl sealed::Assignable<Option<String>> for &str {}

impl Assignable<Option<String>> for &str {
    fn into_field(self) -> Option<String> {
        Some(self.to_owned())
    }
}

/// The members an edit of a Wire row assigns, by canonical name.
#[derive(Debug, Default)]
pub struct WireDraft(Vec<(String, Value)>);

impl WireDraft {
    /// Assigns `value` to the member named `member`. A later `set` of the
    /// same member replaces its value.
    pub fn set(&mut self, member: impl Into<String>, value: impl Into<Value>) {
        set(&mut self.0, member.into(), value.into());
    }

    pub(crate) fn into_members(self) -> Vec<(String, Value)> {
        self.0
    }
}

/// States `value` for `member`, in the place the member was first stated.
fn set(members: &mut Vec<(String, Value)>, member: String, value: Value) {
    match members.iter_mut().find(|(name, _)| *name == member) {
        Some((_, stated)) => *stated = value,
        None => members.push((member, value)),
    }
}

/// A Wire row an insertion takes: the entity's canonical name and each
/// member's name and value. A nullable member it omits is inserted null.
#[derive(Debug, Clone)]
pub struct WireRow {
    entity: String,
    members: Vec<(String, Value)>,
}

impl WireRow {
    /// This row with `value` stated for the member named `member`.
    #[must_use]
    pub fn set(mut self, member: impl Into<String>, value: impl Into<Value>) -> Self {
        set(&mut self.members, member.into(), value.into());
        self
    }
}

impl Wire {
    /// A row of the entity of the canonical name `entity`, stating no member
    /// yet.
    #[must_use]
    pub fn row(entity: impl Into<String>) -> WireRow {
        WireRow {
            entity: entity.into(),
            members: Vec::new(),
        }
    }
}

/// What `insert` takes: a struct, or a [`WireRow`].
pub trait InsertPayload: sealed::InsertPayload + Send {
    /// The representation of the object the insertion answers.
    type Target: Representation;

    #[doc(hidden)]
    fn entity<'r>(&self, root: &'r Root) -> Result<EntityMetadata<'r>, Error>;

    #[doc(hidden)]
    fn payload(&self, entity: EntityMetadata<'_>) -> Result<Payload, Error>;

    /// What the inserted object holds, given the row the insertion opened.
    #[doc(hidden)]
    fn inserted(
        self,
        entity: EntityMetadata<'_>,
        opened: EntityRow,
    ) -> <Self::Target as Representation>::Stored;
}

impl<T: Entity> sealed::InsertPayload for T {}

impl<T: Entity> InsertPayload for T {
    type Target = T;

    fn entity<'r>(&self, root: &'r Root) -> Result<EntityMetadata<'r>, Error> {
        root.entity_of(TypeId::of::<T>(), &T::IDENTITY)
    }

    fn payload(&self, entity: EntityMetadata<'_>) -> Result<Payload, Error> {
        let mut writer = MemberWriter::all(entity);
        self.encode(&mut writer);
        writer.stated(entity).map(Payload::Positioned)
    }

    fn inserted(self, entity: EntityMetadata<'_>, opened: EntityRow) -> (T, T::FrameworkOwned) {
        let framework_owned = T::FrameworkOwned::opened(entity, &opened);
        (self, framework_owned)
    }
}

impl sealed::InsertPayload for WireRow {}

impl InsertPayload for WireRow {
    type Target = Wire;

    fn entity<'r>(&self, root: &'r Root) -> Result<EntityMetadata<'r>, Error> {
        entity_named(root.model(), &self.entity)
    }

    fn payload(&self, _: EntityMetadata<'_>) -> Result<Payload, Error> {
        Ok(Payload::Named(self.members.clone()))
    }

    fn inserted(self, _: EntityMetadata<'_>, opened: EntityRow) -> EntityRow {
        opened
    }
}

/// What `amend` and `delete` take as their source: an object this attempt
/// read, a [`Node`], or one it inserted, an [`Inserted`].
pub trait WriteSource: sealed::WriteSource {
    /// The representation of the object.
    type Target: Representation;

    #[doc(hidden)]
    fn node(&self) -> &Node<Self::Target>;
}

impl<R: Representation> sealed::WriteSource for Node<R> {}

impl<R: Representation> WriteSource for Node<R> {
    type Target = R;

    fn node(&self) -> &Node<R> {
        self
    }
}

impl<R: Representation> sealed::WriteSource for Inserted<R> {}

impl<R: Representation> WriteSource for Inserted<R> {
    type Target = R;

    fn node(&self) -> &Node<R> {
        &self.0
    }
}

/// The object an insertion answers, which dereferences to the struct or
/// Wire row it holds, and which carries the authority the insertion
/// granted. A clone carries it too; a copy of the struct does not.
pub struct Inserted<R: Representation>(Node<R>);

impl<R: Representation> Inserted<R> {
    /// An edit of the inserted object, as [`Node::edit`].
    pub fn edit(&self, assign: impl FnOnce(&mut R::Draft)) -> Edit<R> {
        self.0.edit(assign)
    }

    /// The inserted row's canonical Wire value.
    #[must_use]
    pub fn to_wire(&self) -> WireObject {
        self.0.to_wire()
    }
}

impl<R: Representation> Deref for Inserted<R> {
    type Target = R::Row;

    fn deref(&self) -> &R::Row {
        &self.0
    }
}

impl<R: Representation> Clone for Inserted<R> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<R: Representation> fmt::Debug for Inserted<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// An edit of an object this attempt read or inserted: the members a draft
/// assigns, which `amend` writes.
pub struct Edit<R: Representation> {
    source: Node<R>,
    draft: R::Draft,
}

impl<R: Representation> Edit<R> {
    pub(crate) fn new(source: Node<R>, assign: impl FnOnce(&mut R::Draft)) -> Self {
        let mut draft = R::Draft::default();
        assign(&mut draft);
        Self { source, draft }
    }
}

type Pending<'t, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 't>>;

/// An insertion not yet admitted, which awaiting admits.
#[must_use = "a write runs only when it is awaited"]
pub struct Insert<'t, P> {
    context: &'t TxnContext,
    payload: P,
}

/// An amendment not yet admitted, which awaiting admits.
#[must_use = "a write runs only when it is awaited"]
pub struct Amend<'t, R: Representation> {
    context: &'t TxnContext,
    edit: Edit<R>,
}

/// A deletion not yet admitted, which awaiting admits.
#[must_use = "a write runs only when it is awaited"]
pub struct Delete<'t, R: Representation> {
    context: &'t TxnContext,
    source: Node<R>,
}

impl TxnContext {
    /// Inserts `payload`, a struct or a [`WireRow`], answering the inserted
    /// object.
    pub fn insert<P: InsertPayload>(&self, payload: P) -> Insert<'_, P> {
        Insert {
            context: self,
            payload,
        }
    }

    /// Writes the members `edit` assigns to the object it edits.
    pub fn amend<R: Representation>(&self, edit: Edit<R>) -> Amend<'_, R> {
        Amend {
            context: self,
            edit,
        }
    }

    /// Deletes the object `source` is.
    pub fn delete<S: WriteSource>(&self, source: &S) -> Delete<'_, S::Target> {
        Delete {
            context: self,
            source: source.node().clone(),
        }
    }
}

/// The source a write through `node` hands the unit of work, built from a
/// row holding what the node carries.
fn source<'n, R: Representation>(node: &'n Node<R>, carried: &'n EntityRow) -> Source<'n> {
    Source::new(node.root(), node.origin(), node.entity(), carried)
}

impl<'t, P: InsertPayload + 't> IntoFuture for Insert<'t, P> {
    type Output = Result<Inserted<P::Target>, Error>;
    type IntoFuture = Pending<'t, Inserted<P::Target>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let Self { context, payload } = self;
            let root = context.root();
            let entity = payload.entity(root)?;
            let (opened, origin) = context
                .attempt()
                .insert(entity, || payload.payload(entity))?;
            let stored = payload.inserted(entity, opened);
            Ok(Inserted(Node::alone(root, entity.id(), stored, origin)))
        })
    }
}

impl<'t, R: Representation> IntoFuture for Amend<'t, R> {
    type Output = Result<(), Error>;
    type IntoFuture = Pending<'t, ()>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let Edit {
                source: node,
                draft,
            } = self.edit;
            let carried = node.source();
            let context = self.context;
            context.attempt().amend(
                context.root().runtime(),
                source(&node, &carried),
                R::assignments(draft, node.entity())?,
            )
        })
    }
}

impl<'t, R: Representation> IntoFuture for Delete<'t, R> {
    type Output = Result<(), Error>;
    type IntoFuture = Pending<'t, ()>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let node = self.source;
            let carried = node.source();
            let context = self.context;
            context
                .attempt()
                .delete(context.root().runtime(), source(&node, &carried))
        })
    }
}
