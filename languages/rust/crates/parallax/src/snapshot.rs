//! What a read publishes: one graph holding each object the read decoded,
//! once, in its concrete entity's arena, and each tree position's entries,
//! the handles and lists into it, and the snapshot container for both
//! representations.

use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::iter::FusedIterator;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::Arc;

use parallax_core::{
    AuthoredMembers, ClassifiedRoot, DomainModel, Edition, EntityId, EntityIdentity,
    EntityMetadata, EntityRow, Error, ErrorKind, FetchedConcreteRows, FetchedGraph, IncludeTree,
    MemberCells, MemberPosition, ObjectLocation, Origin, RootId, RootOutcomes, StoredDataIssue,
    TreePositionEntries, Value, Version, WIRE_TYPE_KEY,
};

use crate::database::Root;
use crate::entity::{Accessed, Entity, Tokens};
use crate::family::AbstractEntity;
use crate::framework_owned::{FrameworkOwned, Versioned};
use crate::read::{MemberReader, MemberWriter};
use crate::write::{Edit, WireDraft, WriteLicense};

/// The Wire representation, whose nodes are rows in member order.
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
    type Draft: Default + Send + Sync + 'static;

    /// What a snapshot holds for one object: the row, and for a struct the
    /// framework-owned values beside it.
    #[doc(hidden)]
    type SnapshotObject: Send + Sync + 'static;

    #[doc(hidden)]
    fn decode(cells: MemberCells<'_>) -> Result<Self::SnapshotObject, Error>;

    /// The arena holding an object for each row `rows` holds, each decoded
    /// as the representation reads its entity, or where a row does not
    /// decode, the arena of each row that does.
    #[doc(hidden)]
    fn arena(root: &Root, rows: FetchedConcreteRows<'_>) -> Result<AnyObjectArena, PartialArena>;

    /// The object's row as the type `row` reads it, where the object's
    /// entity is that type's or one of its subtypes, and the object's
    /// framework-owned values.
    #[doc(hidden)]
    fn object_as(object: &Self::SnapshotObject, row: TypeId) -> Option<(&dyn Any, &dyn Any)>;

    /// Each member's canonical Wire value, in member order.
    #[doc(hidden)]
    fn wire(object: &Self::SnapshotObject, entity: EntityMetadata<'_>) -> Box<[Value]>;

    /// A row holding at least what a write through `object` carries: its
    /// key members and its framework-owned ones.
    #[doc(hidden)]
    fn source<'r>(
        object: &'r Self::SnapshotObject,
        entity: EntityMetadata<'_>,
    ) -> Cow<'r, EntityRow>;

    #[doc(hidden)]
    fn assignments(draft: Self::Draft, entity: EntityMetadata<'_>) -> AuthoredMembers;
}

impl<T: Entity> Representation for T {
    type Row = T;
    type Draft = T::Draft;
    type SnapshotObject = (T, T::FrameworkOwned);

    fn decode(cells: MemberCells<'_>) -> Result<Self::SnapshotObject, Error> {
        let mut reader = MemberReader::new(cells);
        let fields = T::decode(&mut reader)?;
        Ok((fields, reader.framework_owned()?))
    }

    /// A Typed read decodes every entity it reaches with the struct its
    /// model registers for it.
    fn arena(root: &Root, rows: FetchedConcreteRows<'_>) -> Result<AnyObjectArena, PartialArena> {
        root.decoder(rows.entity())(rows)
    }

    fn object_as(
        (fields, framework_owned): &Self::SnapshotObject,
        row: TypeId,
    ) -> Option<(&dyn Any, &dyn Any)> {
        fields
            .as_ancestor(row)
            .map(|fields| (fields, framework_owned as &dyn Any))
    }

    fn wire(object: &Self::SnapshotObject, entity: EntityMetadata<'_>) -> Box<[Value]> {
        written(object, MemberWriter::all(entity)).wire()
    }

    fn source<'r>(
        object: &'r Self::SnapshotObject,
        entity: EntityMetadata<'_>,
    ) -> Cow<'r, EntityRow> {
        Cow::Owned(written(object, MemberWriter::source(entity)).row())
    }

    fn assignments(draft: T::Draft, entity: EntityMetadata<'_>) -> AuthoredMembers {
        let mut writer = MemberWriter::all(entity);
        T::encode_draft(&draft, &mut writer);
        writer.stated()
    }
}

/// `writer` holding a struct's fields and the framework-owned values beside
/// it.
fn written<'m, T: Entity>(
    (fields, framework_owned): &(T, T::FrameworkOwned),
    writer: MemberWriter<'m>,
) -> MemberWriter<'m> {
    let mut writer = writer.owning(framework_owned.values());
    fields.encode(&mut writer);
    writer
}

impl Representation for Wire {
    type Row = EntityRow;
    type Draft = WireDraft;
    type SnapshotObject = EntityRow;

    fn decode(cells: MemberCells<'_>) -> Result<EntityRow, Error> {
        cells.entity_row()
    }

    fn arena(_: &Root, rows: FetchedConcreteRows<'_>) -> Result<AnyObjectArena, PartialArena> {
        AnyObjectArena::decoded::<Self>(rows)
    }

    fn object_as(row: &EntityRow, read_as: TypeId) -> Option<(&dyn Any, &dyn Any)> {
        (read_as == TypeId::of::<EntityRow>()).then_some((row, row))
    }

    fn wire(row: &EntityRow, entity: EntityMetadata<'_>) -> Box<[Value]> {
        (0..entity.attributes().count())
            .map(|member| row.get(MemberPosition::new(member)).cloned())
            .map(|value| value.unwrap_or(Value::Null))
            .collect()
    }

    fn source<'r>(row: &'r EntityRow, _: EntityMetadata<'_>) -> Cow<'r, EntityRow> {
        Cow::Borrowed(row)
    }

    fn assignments(draft: WireDraft, _: EntityMetadata<'_>) -> AuthoredMembers {
        AuthoredMembers::ByName(draft.into_members())
    }
}

/// One concrete entity's objects a read published, each decoded once,
/// whatever tree positions hold entries for it, as one representation
/// decoded them. Public only so that the representation's hidden items can
/// name it; the module is private.
pub struct AnyObjectArena {
    entity: EntityId,
    objects: Box<dyn UntypedArena>,
}

/// An arena's objects, whatever representation decoded them.
trait UntypedArena: Any + Send + Sync {
    /// Each member's canonical Wire value of the object at `object`.
    fn wire(&self, object: u32, entity: EntityMetadata<'_>) -> Box<[Value]>;

    /// The object at `object` as the type `row` reads it, and its
    /// framework-owned values.
    fn object_as(&self, object: u32, row: TypeId) -> Option<(&dyn Any, &dyn Any)>;

    /// A row holding what a write through the object at `object` carries.
    fn source(&self, object: u32, entity: EntityMetadata<'_>) -> Cow<'_, EntityRow>;

    /// Whether every object reads as the type `row`. Its objects are of one
    /// concrete, so the first answers for all.
    fn reads_as(&self, row: TypeId) -> bool;
}

struct ObjectArena<R: Representation>(Vec<R::SnapshotObject>);

impl<R: Representation> UntypedArena for ObjectArena<R> {
    fn wire(&self, object: u32, entity: EntityMetadata<'_>) -> Box<[Value]> {
        R::wire(&self.0[object as usize], entity)
    }

    fn object_as(&self, object: u32, row: TypeId) -> Option<(&dyn Any, &dyn Any)> {
        R::object_as(&self.0[object as usize], row)
    }

    fn source(&self, object: u32, entity: EntityMetadata<'_>) -> Cow<'_, EntityRow> {
        R::source(&self.0[object as usize], entity)
    }

    fn reads_as(&self, row: TypeId) -> bool {
        self.0
            .first()
            .is_none_or(|object| R::object_as(object, row).is_some())
    }
}

/// An arena some of whose rows did not decode, which holds no object for
/// one. No root a read delivers reaches such a row.
struct PartialObjectArena<R: Representation>(Vec<Option<R::SnapshotObject>>);

impl<R: Representation> PartialObjectArena<R> {
    fn object(&self, object: u32) -> &R::SnapshotObject {
        let held = self.0[object as usize].as_ref();
        held.unwrap_or_else(|| unreachable!("no delivered root reaches a row that did not decode"))
    }
}

impl<R: Representation> UntypedArena for PartialObjectArena<R> {
    fn wire(&self, object: u32, entity: EntityMetadata<'_>) -> Box<[Value]> {
        R::wire(self.object(object), entity)
    }

    fn object_as(&self, object: u32, row: TypeId) -> Option<(&dyn Any, &dyn Any)> {
        R::object_as(self.object(object), row)
    }

    fn source(&self, object: u32, entity: EntityMetadata<'_>) -> Cow<'_, EntityRow> {
        R::source(self.object(object), entity)
    }

    fn reads_as(&self, row: TypeId) -> bool {
        let first = self.0.iter().flatten().next();
        first.is_none_or(|object| R::object_as(object, row).is_some())
    }
}

/// The arena of an object for each row of one concrete's rows that
/// decodes, and each other row's index among them and failure. Public only
/// so that the representation's hidden items can name it; the module is
/// private.
pub struct PartialArena {
    arena: AnyObjectArena,
    undecoded: Vec<(u32, Error)>,
}

impl PartialArena {
    /// The arena of each row of `rows` that decodes as `R`, by the decoder
    /// a whole arena's rows are decoded by.
    fn decoded<R: Representation>(rows: FetchedConcreteRows<'_>) -> Self {
        let decoded: Vec<Result<R::SnapshotObject, Error>> = rows.rows().map(R::decode).collect();
        let undecoded = decoded
            .iter()
            .enumerate()
            .filter_map(|(object, decoded)| {
                let error = decoded.as_ref().err()?;
                Some((u32::try_from(object).unwrap_or(u32::MAX), error.clone()))
            })
            .collect();
        let objects = decoded.into_iter().map(Result::ok).collect();
        Self {
            arena: AnyObjectArena {
                entity: rows.entity(),
                objects: Box::new(PartialObjectArena::<R>(objects)),
            },
            undecoded,
        }
    }
}

impl AnyObjectArena {
    /// The arena of an object for each row `rows` holds, each decoded as
    /// `R`; where a row does not decode, the arena of each row that does,
    /// its rows decoded again so that the whole arena's pays nothing for
    /// them.
    pub(crate) fn decoded<R: Representation>(
        rows: FetchedConcreteRows<'_>,
    ) -> Result<Self, PartialArena> {
        rows.rows()
            .map(R::decode)
            .collect::<Result<_, _>>()
            .map(|objects| Self::of::<R>(rows.entity(), objects))
            .map_err(|_| PartialArena::decoded::<R>(rows))
    }

    fn of<R: Representation>(entity: EntityId, objects: Vec<R::SnapshotObject>) -> Self {
        Self {
            entity,
            objects: Box::new(ObjectArena::<R>(objects)),
        }
    }
}

/// Every object one read published, each in its concrete entity's arena,
/// and the entries of each tree position, which locate them.
struct SnapshotGraph {
    includes: Arc<IncludeTree>,
    arenas: Box<[AnyObjectArena]>,
    position_entries: Box<[TreePositionEntries]>,
    model: DomainModel,
    root: RootId,
    origin: Origin,
    edition: Edition,
}

impl SnapshotGraph {
    fn new(
        root: &Root,
        includes: Arc<IncludeTree>,
        (arenas, position_entries): (Box<[AnyObjectArena]>, Box<[TreePositionEntries]>),
        origin: Origin,
    ) -> Self {
        Self {
            includes,
            arenas,
            position_entries,
            model: root.model().clone(),
            root: root.id(),
            origin,
            edition: root.edition(),
        }
    }

    /// The graph `fetched` publishes, and what its roots come to: core
    /// charges each object whose row did not decode to the roots reaching
    /// it.
    fn publish<R: Representation>(
        root: &Root,
        mut fetched: FetchedGraph,
        origin: Origin,
    ) -> (Self, RootOutcomes) {
        let (arenas, undecoded): (Vec<_>, Vec<_>) = fetched
            .concrete_rows()
            .enumerate()
            .map(|(arena, rows)| match R::arena(root, rows) {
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
        let outcomes = fetched.charge_to_roots(undecoded.into_iter().flatten().collect());
        let includes = Arc::clone(fetched.includes());
        let position_entries = fetched.into_position_entries();
        let graph = Self::new(root, includes, (arenas.into(), position_entries), origin);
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
        self.model.entity_by_id(self.includes.entity(tree_position))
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

    /// The Wire value of the tree position's entry at `entry`: its
    /// object's attributes, then each relationship the position includes
    /// that is loaded at the entry.
    fn wire(&self, tree_position: u32, entry: u32) -> WireObject {
        let location = self.location(tree_position, entry);
        let arena = self.arena(location);
        let entity = self.model.entity_by_id(arena.entity);
        let values = arena.objects.wire(location.object, entity);
        let entries = &self.position_entries[tree_position as usize];
        let related = self
            .includes
            .included(tree_position)
            .enumerate()
            .filter(|(index, _)| entries.related_entries(*index).loaded(entry))
            .map(|(index, included)| {
                let targets = entries.related_entries(index);
                let related = if included.to_many {
                    Related::Many(
                        targets
                            .many(entry)
                            .iter()
                            .map(|&target| self.wire(included.tree_position, target))
                            .collect(),
                    )
                } else {
                    Related::One(
                        targets
                            .one(entry)
                            .map(|target| Box::new(self.wire(included.tree_position, target))),
                    )
                };
                (Arc::clone(&included.name), related)
            })
            .collect();
        WireObject {
            model: self.model.clone(),
            entity: entity.id(),
            values,
            related,
        }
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
    /// Every root the read refuses none of: it fails at the first root its
    /// stored data classifies, or else with the failure of the first root
    /// that fails to decode, once every root is prepared.
    pub(crate) fn publish(
        root: &Root,
        fetched: FetchedGraph,
        origin: Origin,
    ) -> Result<Self, Error> {
        let (snapshot, outcomes) = Self::classified(root, fetched, origin);
        match (outcomes.classified.first(), outcomes.failure) {
            (Some(root), _) => Err(InvalidRoot::of(root).into()),
            (None, Some(failure)) => Err(failure),
            (None, None) => Ok(snapshot),
        }
    }

    /// The roots an object stands for, and what the other roots come to:
    /// the classification of each in result order, and the failure of the
    /// first that fails to decode, before which they are classified.
    pub(crate) fn classified(
        root: &Root,
        fetched: FetchedGraph,
        origin: Origin,
    ) -> (Self, RootOutcomes) {
        let (graph, outcomes) = SnapshotGraph::publish::<R>(root, fetched, origin);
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
    pub fn edition(&self) -> Edition {
        self.0.span.snapshot.edition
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
            .field("edition", &snapshot.edition)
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
        root: &Root,
        fetched: FetchedGraph,
        origin: Origin,
    ) -> Result<Self, Error> {
        let has_next = fetched.has_next();
        Ok(Self {
            roots: Snapshot::publish(root, fetched, origin)?,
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
    pub fn edition(&self) -> Edition {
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
            .field("edition", &snapshot.edition)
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
        root: &Root,
        entity: EntityId,
        object: R::SnapshotObject,
        origin: Origin,
    ) -> Self {
        let arenas = Box::new([AnyObjectArena::of::<R>(entity, vec![object])]);
        let position_entries = Box::new([TreePositionEntries::flat(1)]);
        let includes = Arc::new(IncludeTree::flat(root.model().entity_by_id(entity)));
        let snapshot = SnapshotGraph::new(root, includes, (arenas, position_entries), origin);
        Self {
            snapshot: Arc::new(snapshot),
            tree_position: 0,
            entry: 0,
            representation: PhantomData,
        }
    }

    /// The concrete entity the node's object is of, in the model of the
    /// root that published it.
    pub(crate) fn entity(&self) -> EntityMetadata<'_> {
        let location = self.snapshot.location(self.tree_position, self.entry);
        self.snapshot
            .model
            .entity_by_id(self.snapshot.arena(location).entity)
    }

    pub(crate) fn root(&self) -> RootId {
        self.snapshot.root
    }

    pub(crate) fn origin(&self) -> Origin {
        self.snapshot.origin
    }

    /// The node's object as its row's type reads it, and its
    /// framework-owned values.
    fn object_as(&self) -> (&dyn Any, &dyn Any) {
        self.snapshot
            .object_as(self.tree_position, self.entry, TypeId::of::<R::Row>())
    }

    /// Each member's canonical Wire value of the node's object, as its
    /// concrete entity holds them.
    fn wire_values(&self) -> Box<[Value]> {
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

    /// An edit of the node's object: what `assign` assigns to a draft,
    /// which amending writes. The object itself is never changed.
    pub fn edit(&self, assign: impl FnOnce(&mut R::Draft)) -> Edit<R> {
        Edit::new(WriteLicense::SourceBacked(self.clone()), assign)
    }

    /// The object's canonical Wire value, with each relationship its read
    /// included at the node's path nested under the relationship's name.
    #[must_use]
    pub fn to_wire(&self) -> WireObject {
        self.snapshot.wire(self.tree_position, self.entry)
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
                    .model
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
    pub fn view<P: Accessed>(
        &self,
        path: impl FnOnce(&T::Paths<T>) -> P,
    ) -> Result<P::Loaded, Unloaded> {
        path(&<T::Paths<T> as Tokens>::SCOPE).view(self)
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
        let values = self.wire_values();
        entity
            .attributes()
            .zip(&values)
            .fold(
                &mut formatter.debug_struct(&entity.identity().to_string()),
                |node, (attribute, value)| node.field(attribute.name(), value),
            )
            .finish_non_exhaustive()
    }
}

/// A root of a checked read whose stored data contradicts the model, in
/// place of the node it could not be. It converts into the
/// [`ErrorKind::InvalidData`] error the read fails with unchecked, coded as
/// its first issue is.
#[derive(Debug, Clone)]
pub struct InvalidRoot(Arc<[StoredDataIssue]>);

impl InvalidRoot {
    pub(crate) fn of(root: &ClassifiedRoot) -> Self {
        Self(root.issues.iter().cloned().collect())
    }

    /// What the root's stored data was found to be.
    #[must_use]
    pub fn issues(&self) -> &[StoredDataIssue] {
        &self.0
    }
}

impl fmt::Display for InvalidRoot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let issues: Vec<String> = self.0.iter().map(ToString::to_string).collect();
        formatter.write_str(&issues.join("; "))
    }
}

impl std::error::Error for InvalidRoot {}

impl From<InvalidRoot> for Error {
    fn from(invalid: InvalidRoot) -> Self {
        Self::new(
            ErrorKind::InvalidData,
            invalid.0[0].code(),
            invalid.to_string(),
        )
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

/// An entity's canonical Wire value: each attribute's name and value, in
/// member order, then each relationship its read included at the node's
/// path, under the relationship's name.
#[derive(Clone)]
pub struct WireObject {
    model: DomainModel,
    entity: EntityId,
    /// Each attribute's value, in member order.
    values: Box<[Value]>,
    related: Box<[(Arc<str>, Related)]>,
}

#[derive(Clone)]
enum Related {
    One(Option<Box<WireObject>>),
    Many(Vec<WireObject>),
}

/// One member of a [`WireObject`]: an attribute's value, or what an
/// included relationship reaches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WireMember<'w> {
    Value(&'w Value),
    /// A to-one relationship's target, or `None` where it has none.
    Object(Option<&'w WireObject>),
    /// A to-many relationship's targets, in its declared order.
    List(&'w [WireObject]),
}

impl WireObject {
    /// The value of the attribute named `attribute`.
    #[must_use]
    pub fn get(&self, attribute: &str) -> Option<&Value> {
        self.model
            .entity_by_id(self.entity)
            .attributes()
            .zip(&self.values)
            .find_map(|(member, value)| (member.name() == attribute).then_some(value))
    }

    /// The member named `name`: an attribute, or a relationship the read
    /// included.
    #[must_use]
    pub fn member(&self, name: &str) -> Option<WireMember<'_>> {
        self.iter()
            .find_map(|(member, value)| (member == name).then_some(value))
    }

    /// Each member's name and value: the attributes in member order, then
    /// the concrete entity's canonical name under `_type` on a node of an
    /// inheritance family, then the included relationships.
    pub fn iter(&self) -> impl Iterator<Item = (&str, WireMember<'_>)> {
        let entity = self.model.entity_by_id(self.entity);
        let attributes = entity
            .attributes()
            .zip(&self.values)
            .map(|(attribute, value)| (attribute.name(), WireMember::Value(value)));
        let wire_type = entity
            .wire_type()
            .map(|wire_type| (WIRE_TYPE_KEY, WireMember::Value(wire_type)));
        let related = self.related.iter().map(|(name, related)| {
            let member = match related {
                Related::One(target) => WireMember::Object(target.as_deref()),
                Related::Many(targets) => WireMember::List(targets),
            };
            (&**name, member)
        });
        attributes.chain(wire_type).chain(related)
    }
}

impl PartialEq for WireObject {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl fmt::Debug for WireObject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_map().entries(self.iter()).finish()
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for WireObject {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.iter())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for WireMember<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(value) => value.serialize(serializer),
            Self::Object(target) => target.serialize(serializer),
            Self::List(targets) => serializer.collect_seq(targets.iter()),
        }
    }
}
