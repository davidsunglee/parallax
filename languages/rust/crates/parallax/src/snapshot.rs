//! What a read publishes: one graph holding each object the read decoded,
//! once, in its concrete entity's arena, and each tree position's entries,
//! the handles and lists into it, and the snapshot container for both
//! representations.

mod arena;
mod wire;

use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::iter::FusedIterator;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::Arc;

use parallax_core::{
    AuthoredPayload, DomainModel, EntityId, EntityIdentity, EntityMetadata, EntityRow, Error,
    ErrorKind, FetchedConcreteRows, FetchedGraph, FetchedRow, IncludeTree, ModelEdition,
    ModelSelection, ObjectLocation, ObjectOrigin, ReadPurpose, RootId, RootOutcomes, TemporalBound,
    TemporalInterval, TemporalIntervals, TemporalPin, Temporality, Timestamp, TransactionAttempt,
    TreePositionEntries, Version, WireInputs,
};

use crate::edited::Edited;
use crate::entity::{Entity, Tokens, Traversal};
use crate::family::AbstractEntity;
use crate::framework_owned::{Bitemporal, FrameworkOwned, Temporal, Versioned};
use crate::read::{FieldReader, FieldWriter};
use crate::typed_model::StructIndex;
use crate::write::{Drafts, WireDraft};
use arena::ObjectArena;

pub(crate) use arena::{AnyObjectArena, PartialArena};
pub use wire::{WireField, WireObject, WireValueObject, WireValueObjects};

/// The Wire representation, whose nodes are rows in field order.
#[derive(Debug, Clone, Copy)]
pub enum Wire {}

mod sealed {
    pub trait Sealed {}
}

impl<T: crate::Entity> sealed::Sealed for T {}
impl sealed::Sealed for super::Wire {}

/// A representation a read publishes: an entity's structs, or [`Wire`] rows.
pub trait Representation: sealed::Sealed + Send + Sync + 'static {
    /// What a node of the representation dereferences to.
    type Row: Send + Sync + 'static;

    /// What an edit of a node assigns: a struct's generated draft, or a
    /// [`WireDraft`].
    type Draft: Clone + Default + Send + Sync + 'static;

    /// What a snapshot holds for one object: the row, and for a struct the
    /// framework-owned values beside it.
    #[doc(hidden)]
    type SnapshotObject: Send + Sync + 'static;

    /// What a read publishing the representation is for.
    #[doc(hidden)]
    const PURPOSE: ReadPurpose;

    #[doc(hidden)]
    fn decode(row: FetchedRow<'_>) -> Result<Self::SnapshotObject, Error>;

    /// What a snapshot holds for `row`, a complete row of `entity`.
    #[doc(hidden)]
    fn held(entity: EntityMetadata<'_>, row: EntityRow) -> Result<Self::SnapshotObject, Error>;

    /// The arena holding an object for each row `rows` holds, each decoded
    /// as the representation reads its entity, or where a row does not
    /// decode, the arena of each row that does.
    #[doc(hidden)]
    fn arena(
        selection: &ModelSelection<StructIndex>,
        rows: FetchedConcreteRows<'_>,
    ) -> Result<AnyObjectArena, PartialArena>;

    /// The object's row as the type `row` reads it, where the object's
    /// entity is that type's or one of its subtypes, and the object's
    /// framework-owned values.
    #[doc(hidden)]
    fn object_as(object: &Self::SnapshotObject, row: TypeId) -> Option<(&dyn Any, &dyn Any)>;

    /// The object's canonical Wire row: each field's value, and its
    /// milestone's intervals where its entity has an As-Of Axis.
    #[doc(hidden)]
    fn wire(object: &Self::SnapshotObject, entity: EntityMetadata<'_>) -> EntityRow;

    /// A row holding at least what a write through `object` carries: its
    /// key fields and its framework-owned ones, and every field of a
    /// temporal object.
    #[doc(hidden)]
    fn source<'r>(
        object: &'r Self::SnapshotObject,
        entity: EntityMetadata<'_>,
    ) -> Cow<'r, EntityRow>;

    /// Each field `drafts` assign with the value the last to assign it
    /// holds, in the order they were first assigned.
    #[doc(hidden)]
    fn payload(drafts: Drafts<Self::Draft>, entity: EntityMetadata<'_>) -> AuthoredPayload;
}

/// What a snapshot holds for one struct: the struct, the framework-owned
/// values beside it, and for a temporal entity's row that kept keys no
/// field declares, the stored state a write through the struct carries
/// that the struct cannot hold.
#[doc(hidden)]
pub struct TypedObject<T: Entity> {
    fields: T,
    framework_owned: T::FrameworkOwned,
    retained: Option<Box<EntityRow>>,
}

impl<T: Entity> TypedObject<T> {
    /// The object of the row `reader` reads.
    fn read(mut reader: FieldReader<'_>) -> Result<Self, Error> {
        let fields = T::decode(&mut reader)?;
        let framework_owned = reader.framework_owned()?;
        Ok(Self {
            fields,
            framework_owned,
            retained: reader.retained()?,
        })
    }

    /// The object an insertion of `fields` publishes, which retains
    /// nothing: its row holds only what its author stated.
    pub(crate) fn inserted(fields: T, framework_owned: T::FrameworkOwned) -> Self {
        Self {
            fields,
            framework_owned,
            retained: None,
        }
    }
}

impl<T: Entity> Representation for T {
    type Row = T;
    type Draft = T::Draft;
    type SnapshotObject = TypedObject<T>;
    const PURPOSE: ReadPurpose = ReadPurpose::Typed;

    fn decode(row: FetchedRow<'_>) -> Result<Self::SnapshotObject, Error> {
        TypedObject::read(FieldReader::new(row))
    }

    fn held(entity: EntityMetadata<'_>, row: EntityRow) -> Result<Self::SnapshotObject, Error> {
        TypedObject::read(FieldReader::held(entity, row))
    }

    /// A Typed read decodes every entity it reaches with the struct its
    /// model registers for it.
    fn arena(
        selection: &ModelSelection<StructIndex>,
        rows: FetchedConcreteRows<'_>,
    ) -> Result<AnyObjectArena, PartialArena> {
        selection.extension().decoder(rows.entity())(rows)
    }

    fn object_as(object: &Self::SnapshotObject, row: TypeId) -> Option<(&dyn Any, &dyn Any)> {
        object
            .fields
            .as_ancestor(row)
            .map(|fields| (fields, &object.framework_owned as &dyn Any))
    }

    fn wire(object: &Self::SnapshotObject, entity: EntityMetadata<'_>) -> EntityRow {
        written(object, FieldWriter::all(entity)).row()
    }

    /// A temporal object's source is its complete row, which a write
    /// carries into the milestones it opens after the one it reached, with
    /// the stored state its read retained beside the struct.
    fn source<'r>(
        object: &'r Self::SnapshotObject,
        entity: EntityMetadata<'_>,
    ) -> Cow<'r, EntityRow> {
        let writer = if entity.temporality() == Temporality::Nontemporal {
            FieldWriter::source(entity)
        } else {
            FieldWriter::all(entity)
        };
        let row = written(object, writer).row();
        Cow::Owned(row.retaining(object.retained.as_deref()))
    }

    fn payload(drafts: Drafts<T::Draft>, entity: EntityMetadata<'_>) -> AuthoredPayload {
        let stated = drafts.into_iter().map(|draft| {
            let mut writer = FieldWriter::all(entity);
            T::encode_draft(&draft, &mut writer);
            writer.stated()
        });
        let merged = stated.reduce(|mut merged, later| {
            for (field, value) in later {
                match merged.iter_mut().find(|(stated, _)| *stated == field) {
                    Some((_, held)) => *held = value,
                    None => merged.push((field, value)),
                }
            }
            merged
        });
        AuthoredPayload::Typed(merged.unwrap_or_default())
    }
}

/// `writer` holding a struct's fields and the framework-owned values beside
/// it.
fn written<'m, T: Entity>(object: &TypedObject<T>, writer: FieldWriter<'m>) -> FieldWriter<'m> {
    let mut writer = object.framework_owned.write(writer);
    object.fields.encode(&mut writer);
    writer
}

impl Representation for Wire {
    type Row = EntityRow;
    type Draft = WireDraft;
    type SnapshotObject = EntityRow;
    const PURPOSE: ReadPurpose = ReadPurpose::Wire;

    fn decode(row: FetchedRow<'_>) -> Result<EntityRow, Error> {
        row.entity_row()
    }

    fn held(_: EntityMetadata<'_>, row: EntityRow) -> Result<EntityRow, Error> {
        Ok(row)
    }

    fn arena(
        _: &ModelSelection<StructIndex>,
        rows: FetchedConcreteRows<'_>,
    ) -> Result<AnyObjectArena, PartialArena> {
        AnyObjectArena::decoded::<Self>(rows)
    }

    fn object_as(row: &EntityRow, read_as: TypeId) -> Option<(&dyn Any, &dyn Any)> {
        (read_as == TypeId::of::<EntityRow>()).then_some((row, row))
    }

    fn wire(row: &EntityRow, _: EntityMetadata<'_>) -> EntityRow {
        row.clone()
    }

    fn source<'r>(row: &'r EntityRow, _: EntityMetadata<'_>) -> Cow<'r, EntityRow> {
        Cow::Borrowed(row)
    }

    fn payload(drafts: Drafts<WireDraft>, _: EntityMetadata<'_>) -> AuthoredPayload {
        let stated = drafts.into_iter().map(WireDraft::into_fields);
        AuthoredPayload::Wire(stated.reduce(WireInputs::set_all).unwrap_or_default())
    }
}

/// What publishes a read's or an insertion's objects: the root it ran on,
/// and the selection its operation adopted.
#[derive(Clone, Copy)]
pub(crate) struct Publisher<'a> {
    pub(crate) root: RootId,
    pub(crate) selection: &'a ModelSelection<StructIndex>,
}

impl<'a> Publisher<'a> {
    pub(crate) fn of_attempt(attempt: &'a TransactionAttempt<StructIndex>) -> Self {
        Self {
            root: attempt.root(),
            selection: attempt.adopted_selection().selection(),
        }
    }
}

/// Every object one read published, each in its concrete entity's arena,
/// and the entries of each tree position, which locate them. It keeps the
/// selection its read adopted, and with it the model and edition, but none
/// of the statements rendered for that selection.
struct SnapshotGraph {
    includes: Arc<IncludeTree>,
    arenas: Box<[AnyObjectArena]>,
    position_entries: Box<[TreePositionEntries]>,
    selection: ModelSelection<StructIndex>,
    root: RootId,
    origin: ObjectOrigin,
}

impl SnapshotGraph {
    fn new(
        publisher: Publisher<'_>,
        includes: Arc<IncludeTree>,
        (arenas, position_entries): (Box<[AnyObjectArena]>, Box<[TreePositionEntries]>),
        origin: ObjectOrigin,
    ) -> Self {
        Self {
            includes,
            arenas,
            position_entries,
            selection: publisher.selection.clone(),
            root: publisher.root,
            origin,
        }
    }

    fn model(&self) -> &DomainModel {
        self.selection.model()
    }

    fn edition(&self) -> &ModelEdition {
        self.selection.edition()
    }

    /// The graph `fetched` publishes, and what its roots come to: core
    /// resolves each root against the objects whose rows did not decode.
    fn publish<R: Representation>(
        publisher: Publisher<'_>,
        mut fetched: FetchedGraph,
        origin: ObjectOrigin,
    ) -> (Self, RootOutcomes) {
        let (arenas, undecoded): (Vec<_>, Vec<_>) = fetched
            .concrete_rows()
            .enumerate()
            .map(|(arena, rows)| match R::arena(publisher.selection, rows) {
                Ok(decoded) => (decoded, Vec::new()),
                Err(PartialArena {
                    arena: partial,
                    undecoded,
                }) => {
                    let arena = u32::try_from(arena).unwrap_or(u32::MAX);
                    let undecoded = undecoded
                        .into_iter()
                        .map(|(object, error)| (ObjectLocation { arena, object }, error))
                        .collect();
                    (partial, undecoded)
                }
            })
            .unzip();
        let outcomes = fetched.resolve_roots(undecoded.into_iter().flatten().collect());
        let includes = Arc::clone(fetched.includes());
        let position_entries = fetched.into_position_entries();
        let graph = Self::new(
            publisher,
            includes,
            (arenas.into(), position_entries),
            origin,
        );
        (graph, outcomes)
    }

    /// Where the object of the tree position's entry at `entry` is.
    fn location(&self, tree_position: u32, entry: u32) -> ObjectLocation {
        self.position_entries[tree_position as usize].location(entry)
    }

    fn arena(&self, location: ObjectLocation) -> &AnyObjectArena {
        &self.arenas[location.arena as usize]
    }

    /// The entity whose objects the tree position holds entries for.
    fn position_entity(&self, tree_position: u32) -> EntityMetadata<'_> {
        self.model()
            .entity_by_id(self.includes.entity(tree_position))
    }

    /// The tree position's entry at `entry`'s object as the type `row`
    /// reads it, which the object's entity is or descends from, and its
    /// framework-owned values.
    fn object_as(&self, tree_position: u32, entry: u32, row: TypeId) -> (&dyn Any, &dyn Any) {
        let location = self.location(tree_position, entry);
        let viewed = self.arena(location).objects.object_as(location.object, row);
        viewed.unwrap_or_else(|| unreachable!("a node's type is its object's or an ancestor's"))
    }

    /// Whether every object the tree position can hold reads as `R`'s row:
    /// those in the arena of each concrete its view selects, never one only
    /// another view reached. A position that reached no object holds none
    /// to misread.
    fn decoded_as<R: Representation>(&self, tree_position: u32) -> bool {
        let concretes = self.includes.concretes(tree_position);
        let row = TypeId::of::<R::Row>();
        self.arenas
            .iter()
            .filter(|arena| concretes.contains(&arena.entity))
            .all(|arena| arena.objects.reads_as(row))
    }
}

/// The handles a list holds: one tree position's entries from `start` to
/// `end`, or where an included relationship reaches them, its targets from
/// `start` to `end` among those it reaches from every entry.
struct TreePositionEntrySpan {
    snapshot: Arc<SnapshotGraph>,
    tree_position: u32,
    /// The tree position including the relationship whose targets the span
    /// lists, and the relationship's index among those it includes; none
    /// for the root position's entries.
    reached: Option<(u32, usize)>,
    start: u32,
    end: u32,
}

impl Clone for TreePositionEntrySpan {
    fn clone(&self) -> Self {
        Self {
            snapshot: Arc::clone(&self.snapshot),
            ..*self
        }
    }
}

impl TreePositionEntrySpan {
    fn len(&self) -> usize {
        (self.end - self.start) as usize
    }

    /// The entry of the tree position that the span lists at `index`,
    /// counted from where the span's list begins rather than from `start`.
    fn entry(&self, index: u32) -> u32 {
        match self.reached {
            None => index,
            Some((parent, included)) => self.snapshot.position_entries[parent as usize]
                .related_entries(included)
                .target(index),
        }
    }
}

/// Every root one read selected: a frozen value, which carries the edition
/// it was read under even when empty.
pub struct Snapshot<R: Representation>(NodeList<R>);

impl<R: Representation> Snapshot<R> {
    /// Every root `fetched` holds, refused whole at the first root that
    /// fails or that its stored data classifies.
    pub(crate) fn publish(
        publisher: Publisher<'_>,
        fetched: FetchedGraph,
        origin: ObjectOrigin,
    ) -> Result<Self, Error> {
        let (snapshot, outcomes) = Self::classified(publisher, fetched, origin);
        match (outcomes.classified.first(), outcomes.failure) {
            (Some(classified), _) => Err(classified.root.clone().into()),
            (None, Some(failure)) => Err(failure),
            (None, None) => Ok(snapshot),
        }
    }

    /// The roots an object stands for before the first root that fails, and
    /// what the other roots come to: the classification of each before it,
    /// in result order, and its failure.
    pub(crate) fn classified(
        publisher: Publisher<'_>,
        fetched: FetchedGraph,
        origin: ObjectOrigin,
    ) -> (Self, RootOutcomes) {
        let (graph, outcomes) = SnapshotGraph::publish::<R>(publisher, fetched, origin);
        let end = graph.position_entries[0].len();
        let snapshot = Self(NodeList::new(TreePositionEntrySpan {
            snapshot: Arc::new(graph),
            tree_position: 0,
            reached: None,
            start: 0,
            end,
        }));
        (snapshot, outcomes)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The edition of the model the read was served under.
    #[must_use]
    pub fn edition(&self) -> &ModelEdition {
        self.0.span.snapshot.edition()
    }

    #[must_use]
    pub fn first(&self) -> Option<Node<R>> {
        self.0.first()
    }

    /// The node of the root at `index`.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Node<R>> {
        self.0.get(index)
    }

    #[must_use]
    pub fn iter(&self) -> NodeIter<R> {
        self.0.iter()
    }
}

impl<R: Representation> Clone for Snapshot<R> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<R: Representation> fmt::Debug for Snapshot<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let snapshot = &self.0.span.snapshot;
        formatter
            .debug_struct("Snapshot")
            .field("entity", snapshot.position_entity(0).identity())
            .field("len", &self.len())
            .field("origin", &snapshot.origin)
            .field("edition", snapshot.edition())
            .finish()
    }
}

impl<R: Representation> IntoIterator for &Snapshot<R> {
    type Item = Node<R>;
    type IntoIter = NodeIter<R>;

    fn into_iter(self) -> NodeIter<R> {
        self.iter()
    }
}

/// One page of the roots one read selected, and whether another root
/// follows it: a frozen value, as a [`Snapshot`] is.
pub struct SnapshotPage<R: Representation> {
    roots: Snapshot<R>,
    has_next: bool,
}

impl<R: Representation> SnapshotPage<R> {
    pub(crate) fn publish(
        publisher: Publisher<'_>,
        fetched: FetchedGraph,
        origin: ObjectOrigin,
    ) -> Result<Self, Error> {
        let has_next = fetched.has_next();
        Ok(Self {
            roots: Snapshot::publish(publisher, fetched, origin)?,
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
    pub fn first(&self) -> Option<Node<R>> {
        self.roots.first()
    }

    /// The node of the page's root at `index`.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Node<R>> {
        self.roots.get(index)
    }

    #[must_use]
    pub fn iter(&self) -> NodeIter<R> {
        self.roots.iter()
    }
}

impl<R: Representation> Clone for SnapshotPage<R> {
    fn clone(&self) -> Self {
        Self {
            roots: self.roots.clone(),
            has_next: self.has_next,
        }
    }
}

impl<R: Representation> fmt::Debug for SnapshotPage<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let snapshot = &self.roots.0.span.snapshot;
        formatter
            .debug_struct("SnapshotPage")
            .field("entity", snapshot.position_entity(0).identity())
            .field("len", &self.len())
            .field("has_next", &self.has_next)
            .field("origin", &snapshot.origin)
            .field("edition", snapshot.edition())
            .finish()
    }
}

impl<R: Representation> IntoIterator for &SnapshotPage<R> {
    type Item = Node<R>;
    type IntoIter = NodeIter<R>;

    fn into_iter(self) -> NodeIter<R> {
        self.iter()
    }
}

/// The nodes a to-many relationship reaches from one node, in the
/// relationship's declared order. It holds its snapshot, so it outlives the
/// node it came from.
pub struct NodeList<R: Representation> {
    span: TreePositionEntrySpan,
    representation: PhantomData<fn() -> R>,
}

impl<R: Representation> NodeList<R> {
    fn new(span: TreePositionEntrySpan) -> Self {
        Self {
            span,
            representation: PhantomData,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.span.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.span.start == self.span.end
    }

    #[must_use]
    pub fn first(&self) -> Option<Node<R>> {
        self.get(0)
    }

    /// The node at `index`.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Node<R>> {
        (index < self.len()).then(|| {
            let offset = u32::try_from(index).unwrap_or_else(|_| unreachable!());
            Node::at(&self.span, self.span.start + offset)
        })
    }

    #[must_use]
    pub fn iter(&self) -> NodeIter<R> {
        NodeIter {
            span: self.span.clone(),
            representation: PhantomData,
        }
    }
}

impl<R: Representation> Clone for NodeList<R> {
    fn clone(&self) -> Self {
        Self::new(self.span.clone())
    }
}

impl<R: Representation> fmt::Debug for NodeList<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NodeList")
            .field(
                "entity",
                self.span
                    .snapshot
                    .position_entity(self.span.tree_position)
                    .identity(),
            )
            .field("len", &self.len())
            .finish()
    }
}

impl<R: Representation> IntoIterator for NodeList<R> {
    type Item = Node<R>;
    type IntoIter = NodeIter<R>;

    fn into_iter(self) -> NodeIter<R> {
        NodeIter {
            span: self.span,
            representation: PhantomData,
        }
    }
}

impl<R: Representation> IntoIterator for &NodeList<R> {
    type Item = Node<R>;
    type IntoIter = NodeIter<R>;

    fn into_iter(self) -> NodeIter<R> {
        self.iter()
    }
}

/// The nodes of a snapshot or a list, in order. It holds its snapshot, so
/// it outlives what it iterates.
pub struct NodeIter<R: Representation> {
    span: TreePositionEntrySpan,
    representation: PhantomData<fn() -> R>,
}

impl<R: Representation> Iterator for NodeIter<R> {
    type Item = Node<R>;

    fn next(&mut self) -> Option<Node<R>> {
        (self.span.start < self.span.end).then(|| {
            let node = Node::at(&self.span, self.span.start);
            self.span.start += 1;
            node
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.span.len(), Some(self.span.len()))
    }
}

impl<R: Representation> DoubleEndedIterator for NodeIter<R> {
    fn next_back(&mut self) -> Option<Node<R>> {
        (self.span.start < self.span.end).then(|| {
            self.span.end -= 1;
            Node::at(&self.span, self.span.end)
        })
    }
}

impl<R: Representation> ExactSizeIterator for NodeIter<R> {}

impl<R: Representation> FusedIterator for NodeIter<R> {}

impl<R: Representation> Clone for NodeIter<R> {
    fn clone(&self) -> Self {
        Self {
            span: self.span.clone(),
            representation: PhantomData,
        }
    }
}

impl<R: Representation> fmt::Debug for NodeIter<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NodeIter")
            .field("remaining", &self.span.len())
            .finish()
    }
}

/// A handle to one entry of a snapshot, which dereferences to its object's
/// row: the application's struct, or a Wire row. It answers for the
/// relationships its read loaded at its entry: those of its tree position
/// that some fetch read along the path reaching it, never along another
/// root's path to the same object.
pub struct Node<R: Representation> {
    snapshot: Arc<SnapshotGraph>,
    tree_position: u32,
    entry: u32,
    representation: PhantomData<fn() -> R>,
}

impl<R: Representation> Node<R> {
    /// The node of the entry `span` lists at `index`, counted from where
    /// its list begins.
    fn at(span: &TreePositionEntrySpan, index: u32) -> Self {
        Self {
            snapshot: Arc::clone(&span.snapshot),
            tree_position: span.tree_position,
            entry: span.entry(index),
            representation: PhantomData,
        }
    }

    /// A node of its own, holding the one object `origin` published.
    pub(crate) fn alone(
        publisher: Publisher<'_>,
        entity: EntityId,
        object: R::SnapshotObject,
        origin: ObjectOrigin,
    ) -> Self {
        Self::sole(
            publisher,
            AnyObjectArena::of::<R>(entity, vec![object]),
            origin,
        )
    }

    /// The node of the one object `arena` holds.
    fn sole(publisher: Publisher<'_>, arena: AnyObjectArena, origin: ObjectOrigin) -> Self {
        let model = publisher.selection.model();
        let includes = Arc::new(IncludeTree::flat(model.entity_by_id(arena.entity)));
        let arenas = Box::new([arena]);
        let position_entries = Box::new([TreePositionEntries::flat(1)]);
        let snapshot = SnapshotGraph::new(publisher, includes, (arenas, position_entries), origin);
        Self {
            snapshot: Arc::new(snapshot),
            tree_position: 0,
            entry: 0,
            representation: PhantomData,
        }
    }

    /// The concrete entity the node's object is of, in the model of the
    /// selection its read or insertion adopted.
    pub(crate) fn entity(&self) -> EntityMetadata<'_> {
        let location = self.snapshot.location(self.tree_position, self.entry);
        self.snapshot
            .model()
            .entity_by_id(self.snapshot.arena(location).entity)
    }

    pub(crate) fn root(&self) -> RootId {
        self.snapshot.root
    }

    pub(crate) fn origin(&self) -> ObjectOrigin {
        self.snapshot.origin
    }

    /// The node's object as its row's type reads it, and its
    /// framework-owned values.
    fn object_as(&self) -> (&dyn Any, &dyn Any) {
        self.snapshot
            .object_as(self.tree_position, self.entry, TypeId::of::<R::Row>())
    }

    /// The canonical Wire row of the node's object, as its concrete entity
    /// holds it.
    pub(crate) fn wire_row(&self) -> EntityRow {
        let location = self.snapshot.location(self.tree_position, self.entry);
        let arena = self.snapshot.arena(location);
        arena.objects.wire(location.object, self.entity())
    }

    /// A row holding what a write through the node carries, as its concrete
    /// entity's struct or row writes it.
    pub(crate) fn source(&self) -> Cow<'_, EntityRow> {
        let location = self.snapshot.location(self.tree_position, self.entry);
        let arena = self.snapshot.arena(location);
        arena.objects.source(location.object, self.entity())
    }

    /// Where the read of the node's object stood, for the write `source`
    /// carries, the row [`Self::source`] answered.
    pub(crate) fn source_pin(&self, source: &EntityRow) -> Option<TemporalPin> {
        self.snapshot
            .includes
            .pin(self.tree_position, source.intervals())
    }

    /// A node of its own holding the object `row`, a complete row of the
    /// node's concrete entity, describes.
    pub(crate) fn holding(&self, row: EntityRow) -> Result<Self, Error> {
        let entity = self.entity();
        let location = self.snapshot.location(self.tree_position, self.entry);
        let arena = self.snapshot.arena(location).objects.holding(entity, row)?;
        let publisher = Publisher {
            root: self.root(),
            selection: &self.snapshot.selection,
        };
        Ok(Self::sole(publisher, arena, self.origin()))
    }

    /// The value an edit of the node's object derives, holding what
    /// `assign` assigns to a draft, which amending writes. The object
    /// itself is never changed.
    #[must_use]
    pub fn edit(&self, assign: impl FnOnce(&mut R::Draft)) -> Edited<R> {
        Edited::new(self.clone(), Drafts::of(assign))
    }

    /// The object's canonical Wire value, with each relationship its read
    /// included at the node's path nested under the relationship's name.
    #[must_use]
    pub fn to_wire(&self) -> WireObject {
        self.snapshot.wire(self.tree_position, self.entry)
    }

    /// The canonical Wire value of `row`, a complete row of the node's
    /// concrete entity, with no relationship.
    pub(crate) fn row_to_wire(&self, row: EntityRow) -> WireObject {
        WireObject::built(self.snapshot.model(), self.entity(), row)
    }

    /// What the to-one relationship `relationship` of `node` reaches, a
    /// struct of `T`: `None` for a loaded relationship with no target.
    ///
    /// # Errors
    ///
    /// [`Unloaded`] when the read did not include the relationship at the
    /// node's path.
    #[doc(hidden)]
    pub fn to_one<T: Entity>(
        node: &Self,
        relationship: &'static str,
    ) -> Result<Option<Node<T>>, Unloaded> {
        node.included::<T>(relationship, false)
            .map(|reached| node.one_at(reached))
            .ok_or(Unloaded {
                relationship: Cow::Borrowed(relationship),
            })
    }

    /// What the to-many relationship `relationship` of `node` reaches,
    /// structs of `T` in the relationship's declared order.
    ///
    /// # Errors
    ///
    /// [`Unloaded`] when the read did not include the relationship at the
    /// node's path.
    #[doc(hidden)]
    pub fn to_many<T: Entity>(
        node: &Self,
        relationship: &'static str,
    ) -> Result<NodeList<T>, Unloaded> {
        node.included::<T>(relationship, true)
            .map(|reached| node.many_at(reached))
            .ok_or(Unloaded {
                relationship: Cow::Borrowed(relationship),
            })
    }

    /// What the to-one relationship `relationship` of `node` reaches in the
    /// view narrowed to `view`, or in its broad view where none is named.
    pub(crate) fn viewed_one<T: Entity>(
        node: &Self,
        relationship: &'static str,
        view: Option<&EntityIdentity>,
    ) -> Result<Option<Node<T>>, Unloaded> {
        node.view_of::<T>(relationship, view, false)
            .map(|reached| node.one_at(reached))
            .ok_or_else(|| Unloaded::viewed(relationship, view))
    }

    /// What the to-many relationship `relationship` of `node` reaches in
    /// the view narrowed to `view`, or in its broad view where none is
    /// named.
    pub(crate) fn viewed_many<T: Entity>(
        node: &Self,
        relationship: &'static str,
        view: Option<&EntityIdentity>,
    ) -> Result<NodeList<T>, Unloaded> {
        node.view_of::<T>(relationship, view, true)
            .map(|reached| node.many_at(reached))
            .ok_or_else(|| Unloaded::viewed(relationship, view))
    }

    /// The entry the included relationship at `index` of the node's tree
    /// position reaches at `tree_position`, whose object `T` decoded.
    fn one_at<T: Representation>(&self, (index, tree_position): (usize, u32)) -> Option<Node<T>> {
        let target = self.snapshot.position_entries[self.tree_position as usize]
            .related_entries(index)
            .one(self.entry);
        target.map(|entry| Node {
            snapshot: Arc::clone(&self.snapshot),
            tree_position,
            entry,
            representation: PhantomData,
        })
    }

    /// The entries the included relationship at `index` of the node's tree
    /// position reaches at `tree_position`, whose objects `T` decoded, in
    /// the relationship's declared order.
    fn many_at<T: Representation>(&self, (index, tree_position): (usize, u32)) -> NodeList<T> {
        let targets = self.snapshot.position_entries[self.tree_position as usize]
            .related_entries(index)
            .span(self.entry);
        NodeList::new(TreePositionEntrySpan {
            snapshot: Arc::clone(&self.snapshot),
            tree_position,
            reached: Some((self.tree_position, index)),
            start: targets.start,
            end: targets.end,
        })
    }

    /// The index among the node's tree position's included relationships
    /// of the view of `relationship` that selects the concretes of `view`,
    /// or its broad view where `view` names none, loaded at the node's
    /// entry, and the tree position it reaches, whose objects `T` decoded.
    fn view_of<T: Representation>(
        &self,
        relationship: &str,
        view: Option<&EntityIdentity>,
        to_many: bool,
    ) -> Option<(usize, u32)> {
        let snapshot = &self.snapshot;
        let selected: Option<BTreeSet<EntityId>> = match view {
            None => None,
            Some(view) => Some(
                snapshot
                    .model()
                    .entity(view)?
                    .concretes()
                    .map(|c| c.id())
                    .collect(),
            ),
        };
        snapshot
            .includes
            .included(self.tree_position)
            .enumerate()
            .find(|(index, included)| {
                &*included.relationship == relationship
                    && included
                        .view
                        .as_ref()
                        .map(|view| view.iter().copied().collect())
                        == selected
                    && self.loaded(*index)
            })
            .filter(|(_, included)| {
                included.to_many == to_many && snapshot.decoded_as::<T>(included.tree_position)
            })
            .map(|(index, included)| (index, included.tree_position))
    }

    /// The index among the node's tree position's included relationships
    /// of the one published as `relationship` that is loaded at the node's
    /// entry, and the tree position it reaches, whose objects `T` decoded.
    fn included<T: Representation>(
        &self,
        relationship: &str,
        to_many: bool,
    ) -> Option<(usize, u32)> {
        let snapshot = &self.snapshot;
        snapshot
            .includes
            .included(self.tree_position)
            .enumerate()
            .find(|(index, included)| &*included.name == relationship && self.loaded(*index))
            .filter(|(_, included)| {
                included.to_many == to_many && snapshot.decoded_as::<T>(included.tree_position)
            })
            .map(|(index, included)| (index, included.tree_position))
    }

    /// Whether the included relationship at `index` of the node's tree
    /// position is loaded at the node's entry.
    fn loaded(&self, index: usize) -> bool {
        self.snapshot.position_entries[self.tree_position as usize]
            .related_entries(index)
            .loaded(self.entry)
    }
}

impl Node<Wire> {
    /// Where the read of the node's row stood on each dimension its entity
    /// declares, a root of a history or range read at its own milestone's
    /// start on each; none for an entity with no As-Of Axis.
    #[must_use]
    pub fn temporal_pin(&self) -> Option<TemporalPin> {
        self.snapshot
            .includes
            .pin(self.tree_position, EntityRow::intervals(self))
    }

    /// What the to-one relationship named `relationship` reaches: `None`
    /// for a loaded relationship with no target.
    ///
    /// # Errors
    ///
    /// [`Unloaded`] when the read did not include a to-one relationship of
    /// that name at the node's path.
    pub fn one(&self, relationship: &str) -> Result<Option<Self>, Unloaded> {
        self.included::<Wire>(relationship, false)
            .map(|reached| self.one_at(reached))
            .ok_or_else(|| Unloaded::named(relationship))
    }

    /// What the to-many relationship named `relationship` reaches, in the
    /// relationship's declared order.
    ///
    /// # Errors
    ///
    /// [`Unloaded`] when the read did not include a to-many relationship of
    /// that name at the node's path.
    pub fn many(&self, relationship: &str) -> Result<NodeList<Wire>, Unloaded> {
        self.included::<Wire>(relationship, true)
            .map(|reached| self.many_at(reached))
            .ok_or_else(|| Unloaded::named(relationship))
    }
}

impl<R: Representation> Deref for Node<R> {
    type Target = R::Row;

    fn deref(&self) -> &R::Row {
        let row = self.object_as().0.downcast_ref();
        row.unwrap_or_else(|| unreachable!("the object is read as the row's type"))
    }
}

impl<T: Entity> Node<T> {
    /// What the relationship `path` names reaches from the node, in the
    /// view its narrowing names: a to-one's target if it has one, or a
    /// to-many's list, as structs of the subtype the view narrows to. A
    /// view is identified by the concretes it selects, and a narrowed view
    /// is another than the relationship's broad one.
    ///
    /// # Errors
    ///
    /// [`Unloaded`] when the read did not include the view at the node's
    /// path, and for a path naming more than one relationship.
    pub fn view<P: Traversal>(
        &self,
        path: impl FnOnce(&T::Paths<T>) -> P,
    ) -> Result<P::Loaded, Unloaded> {
        path(&<T::Paths<T> as Tokens>::SCOPE).view(self)
    }

    /// The milestone's intervals, of an entity whose header declares a
    /// temporality: a read publishes each node with its milestone's.
    fn intervals(&self) -> &TemporalIntervals
    where
        T::FrameworkOwned: Temporal,
    {
        let owned = self.object_as().1.downcast_ref::<T::FrameworkOwned>();
        let intervals = owned.and_then(Temporal::intervals);
        intervals.unwrap_or_else(|| unreachable!("a read publishes its intervals"))
    }

    /// When the milestone the read observed began in Transaction Time.
    #[must_use]
    pub fn tx_start(&self) -> Timestamp
    where
        T::FrameworkOwned: Temporal,
    {
        self.intervals().tx_interval().start()
    }

    /// When the milestone the read observed ended in Transaction Time:
    /// [`TemporalBound::Infinity`] while it is current.
    #[must_use]
    pub fn tx_end(&self) -> TemporalBound
    where
        T::FrameworkOwned: Temporal,
    {
        self.intervals().tx_interval().end()
    }

    /// When the milestone the read observed began in Valid Time.
    #[must_use]
    pub fn valid_start(&self) -> Timestamp
    where
        T::FrameworkOwned: Bitemporal,
    {
        self.valid_interval().start()
    }

    /// When the milestone the read observed ends in Valid Time:
    /// [`TemporalBound::Infinity`] where it holds on.
    #[must_use]
    pub fn valid_end(&self) -> TemporalBound
    where
        T::FrameworkOwned: Bitemporal,
    {
        self.valid_interval().end()
    }

    fn valid_interval(&self) -> TemporalInterval
    where
        T::FrameworkOwned: Bitemporal,
    {
        let valid = self.intervals().valid_interval();
        valid.unwrap_or_else(|| unreachable!("a bitemporal milestone has a Valid-Time interval"))
    }

    /// Where the read of the node's object stood on each dimension its
    /// entity declares, which a read of another entity reads at through
    /// `at_pin`. Two reads at different points that select the same
    /// milestone report different pins, and each root of a history or
    /// range read stands at its own milestone's start on each.
    #[must_use]
    pub fn temporal_pin(&self) -> TemporalPin
    where
        T::FrameworkOwned: Temporal,
    {
        let pin = self
            .snapshot
            .includes
            .pin(self.tree_position, Some(self.intervals()));
        pin.unwrap_or_else(|| unreachable!("a temporal read stands at a pin"))
    }

    /// The version the read observed, of an entity whose header declares an
    /// explicit version.
    #[must_use]
    pub fn version(&self) -> Version
    where
        T::FrameworkOwned: Versioned,
    {
        let owned = self.object_as().1.downcast_ref::<T::FrameworkOwned>();
        owned.map_or_else(|| unreachable!(), Versioned::version)
    }

    /// The node of the same entry as a node of `U`, where its object is of
    /// the concrete entity `U`: what an abstract entity's `variant()` is
    /// built from.
    #[doc(hidden)]
    #[must_use]
    pub fn narrowed<U: Entity>(node: &Self) -> Option<Node<U>> {
        let location = node.snapshot.location(node.tree_position, node.entry);
        let objects: &dyn Any = &*node.snapshot.arena(location).objects;
        objects.is::<ObjectArena<U>>().then(|| Node {
            snapshot: Arc::clone(&node.snapshot),
            tree_position: node.tree_position,
            entry: node.entry,
            representation: PhantomData,
        })
    }
}

impl<T: AbstractEntity> Node<T> {
    /// The node of the same object as a node of its concrete subtype's
    /// struct, in the variant of that subtype, which edits, replaces and
    /// deletes as any node does.
    #[must_use]
    pub fn variant(&self) -> T::Variant {
        T::variant(self).unwrap_or_else(|| unreachable!("every concrete is listed"))
    }
}

impl<R: Representation> Clone for Node<R> {
    fn clone(&self) -> Self {
        Self {
            snapshot: Arc::clone(&self.snapshot),
            ..*self
        }
    }
}

/// Prints the entity and the row's attributes as Wire values, so a node
/// prints whether or not the application's struct does, and prints none of
/// the graph it reaches.
impl<R: Representation> fmt::Debug for Node<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entity = self.entity();
        let row = self.wire_row();
        wire::fields(entity, &row)
            .fold(
                &mut formatter.debug_struct(&entity.identity().to_string()),
                |node, (name, field)| node.field(name, &field),
            )
            .finish_non_exhaustive()
    }
}

/// A relationship accessor's answer for a relationship its node's read did
/// not include at the path that reached the node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unloaded {
    relationship: Cow<'static, str>,
}

impl Unloaded {
    pub(crate) fn named(relationship: &str) -> Self {
        Self {
            relationship: Cow::Owned(relationship.to_owned()),
        }
    }

    /// The refusal of the view of `relationship` narrowed to `view`.
    fn viewed(relationship: &'static str, view: Option<&EntityIdentity>) -> Self {
        match view {
            None => Self {
                relationship: Cow::Borrowed(relationship),
            },
            Some(view) => Self {
                relationship: Cow::Owned(format!("{relationship} narrowed to {view}")),
            },
        }
    }
}

impl fmt::Display for Unloaded {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the relationship {} is unloaded: the read did not include it at this node's path",
            self.relationship
        )
    }
}

impl std::error::Error for Unloaded {}

impl From<Unloaded> for Error {
    fn from(unloaded: Unloaded) -> Self {
        Self::new(
            ErrorKind::Usage,
            "relationship-unloaded",
            unloaded.to_string(),
        )
    }
}
