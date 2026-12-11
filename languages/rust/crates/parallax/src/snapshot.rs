//! What a read publishes: one store holding each row the read fetched and
//! the edges of each include position, the handles and lists into it, and
//! the snapshot container for both representations.

use std::any::Any;
use std::borrow::Cow;
use std::fmt;
use std::iter::FusedIterator;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::Arc;

use parallax_core::{
    DomainModel, Edition, EntityId, EntityMetadata, EntityRow, Error, ErrorKind, FetchedGraph,
    FetchedTable, IncludeTree, MemberCells, Origin, Payload, PositionRows, RootId, Value, Version,
};

use crate::database::Root;
use crate::entity::Entity;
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

    /// What a snapshot holds for one row: the row, and for a struct the
    /// framework-owned values beside it.
    #[doc(hidden)]
    type Stored: Send + Sync + 'static;

    #[doc(hidden)]
    fn decode(cells: MemberCells<'_>) -> Result<Self::Stored, Error>;

    /// The table holding the rows `rows` holds, each decoded as the
    /// representation reads its entity.
    #[doc(hidden)]
    fn table(root: &Root, rows: FetchedTable<'_>) -> Result<Table, Error>;

    #[doc(hidden)]
    fn row(stored: &Self::Stored) -> &Self::Row;

    /// Each member's canonical Wire value, in member order.
    #[doc(hidden)]
    fn wire(stored: &Self::Stored, entity: EntityMetadata<'_>) -> Box<[Value]>;

    /// A row holding at least what a write through `stored` carries: its key
    /// members and its framework-owned ones.
    #[doc(hidden)]
    fn source<'r>(stored: &'r Self::Stored, entity: EntityMetadata<'_>) -> Cow<'r, EntityRow>;

    #[doc(hidden)]
    fn assignments(draft: Self::Draft, entity: EntityMetadata<'_>) -> Payload;
}

impl<T: Entity> Representation for T {
    type Row = T;
    type Draft = T::Draft;
    type Stored = (T, T::FrameworkOwned);

    fn decode(cells: MemberCells<'_>) -> Result<Self::Stored, Error> {
        let mut reader = MemberReader::new(cells);
        let fields = T::decode(&mut reader)?;
        Ok((fields, T::FrameworkOwned::read(&mut reader)?))
    }

    /// A Typed read decodes every entity it reaches with the struct its
    /// model registers for it.
    fn table(root: &Root, rows: FetchedTable<'_>) -> Result<Table, Error> {
        root.decoder(rows.entity())(rows)
    }

    fn row((fields, _): &Self::Stored) -> &T {
        fields
    }

    fn wire(stored: &Self::Stored, entity: EntityMetadata<'_>) -> Box<[Value]> {
        written(stored, MemberWriter::all(entity)).wire()
    }

    fn source<'r>(stored: &'r Self::Stored, entity: EntityMetadata<'_>) -> Cow<'r, EntityRow> {
        Cow::Owned(written(stored, MemberWriter::source(entity)).row())
    }

    fn assignments(draft: T::Draft, entity: EntityMetadata<'_>) -> Payload {
        let mut writer = MemberWriter::all(entity);
        T::encode_draft(&draft, &mut writer);
        writer.stated()
    }
}

/// `writer` holding a struct's fields and the framework-owned values beside
/// it.
fn written<'m, T: Entity>(
    (fields, framework_owned): &(T, T::FrameworkOwned),
    mut writer: MemberWriter<'m>,
) -> MemberWriter<'m> {
    fields.encode(&mut writer);
    framework_owned.write(&mut writer);
    writer
}

impl Representation for Wire {
    type Row = EntityRow;
    type Draft = WireDraft;
    type Stored = EntityRow;

    fn decode(cells: MemberCells<'_>) -> Result<EntityRow, Error> {
        cells.entity_row()
    }

    fn table(_: &Root, rows: FetchedTable<'_>) -> Result<Table, Error> {
        Table::decoded::<Self>(rows)
    }

    fn row(stored: &EntityRow) -> &EntityRow {
        stored
    }

    fn wire(row: &EntityRow, _: EntityMetadata<'_>) -> Box<[Value]> {
        row.values()
            .map(|value| value.cloned().unwrap_or(Value::Null))
            .collect()
    }

    fn source<'r>(row: &'r EntityRow, _: EntityMetadata<'_>) -> Cow<'r, EntityRow> {
        Cow::Borrowed(row)
    }

    fn assignments(draft: WireDraft, _: EntityMetadata<'_>) -> Payload {
        Payload::Named(draft.into_members())
    }
}

/// One entity's rows a read published, each decoded once, whatever
/// positions hold it. Public only so that the representation's hidden items
/// can name it; the module is private.
pub struct Table(Box<dyn Rows>);

/// A table's rows, as one representation decoded them.
trait Rows: Any + Send + Sync {
    /// Each member's canonical Wire value in the row at `row`.
    fn wire(&self, row: u32, entity: EntityMetadata<'_>) -> Box<[Value]>;
}

struct Stored<R: Representation>(Vec<R::Stored>);

impl<R: Representation> Rows for Stored<R> {
    fn wire(&self, row: u32, entity: EntityMetadata<'_>) -> Box<[Value]> {
        R::wire(&self.0[row as usize], entity)
    }
}

impl Table {
    /// The rows `rows` holds, each decoded as `R`.
    pub(crate) fn decoded<R: Representation>(rows: FetchedTable<'_>) -> Result<Self, Error> {
        let rows = rows.rows().map(R::decode).collect::<Result<_, _>>()?;
        Ok(Self(Box::new(Stored::<R>(rows))))
    }

    /// The rows, where they are `R`'s.
    fn stored<R: Representation>(&self) -> Option<&[R::Stored]> {
        let rows: &dyn Any = &*self.0;
        rows.downcast_ref::<Stored<R>>().map(|stored| &stored.0[..])
    }
}

/// Every row one read published, and the edges of each include position
/// between them.
struct PublishedGraph {
    includes: Arc<IncludeTree>,
    tables: Box<[Table]>,
    positions: Box<[PositionRows]>,
    model: DomainModel,
    root: RootId,
    origin: Origin,
    edition: Edition,
}

impl PublishedGraph {
    fn publish<R: Representation>(
        root: &Root,
        fetched: FetchedGraph,
        origin: Origin,
    ) -> Result<Self, Error> {
        let tables = fetched
            .tables()
            .map(|rows| R::table(root, rows))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            includes: Arc::clone(fetched.includes()),
            tables,
            positions: fetched.into_positions(),
            model: root.model().clone(),
            root: root.id(),
            origin,
            edition: root.edition(),
        })
    }

    fn table(&self, position: u32) -> &Table {
        &self.tables[self.positions[position as usize].table()]
    }

    /// The entity whose rows the position holds.
    fn entity(&self, position: u32) -> EntityMetadata<'_> {
        self.model.entity_by_id(self.includes.entity(position))
    }

    /// The position's row at `row`, as its table holds it.
    fn row(&self, position: u32, row: u32) -> u32 {
        self.positions[position as usize].row(row)
    }

    /// The position's row at `row`, which `R` decoded.
    fn stored<R: Representation>(&self, position: u32, row: u32) -> &R::Stored {
        let rows = self.table(position).stored::<R>();
        &rows.unwrap_or_else(|| unreachable!())[self.row(position, row) as usize]
    }

    /// The Wire value of the position's row at `row`: its attributes, then
    /// each relationship the position includes.
    fn wire(&self, position: u32, row: u32) -> WireObject {
        let entity = self.entity(position);
        let values = self.table(position).0.wire(self.row(position, row), entity);
        let edges = &self.positions[position as usize];
        let related = self
            .includes
            .included(position)
            .enumerate()
            .map(|(index, included)| {
                let edges = edges.edges(index);
                let related = if included.to_many {
                    Related::Many(
                        edges
                            .many(row)
                            .map(|target| self.wire(included.position, target))
                            .collect(),
                    )
                } else {
                    Related::One(
                        edges
                            .one(row)
                            .map(|target| Box::new(self.wire(included.position, target))),
                    )
                };
                (Arc::clone(included.name), related)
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

/// The handles a list holds: one position's rows from `start` to `end`.
struct Span {
    snapshot: Arc<PublishedGraph>,
    position: u32,
    start: u32,
    end: u32,
}

impl Clone for Span {
    fn clone(&self) -> Self {
        Self {
            snapshot: Arc::clone(&self.snapshot),
            ..*self
        }
    }
}

impl Span {
    fn len(&self) -> usize {
        (self.end - self.start) as usize
    }
}

/// Every root one read selected: a frozen value, which carries the edition
/// it was read under even when empty.
pub struct Snapshot<R: Representation>(NodeList<R>);

impl<R: Representation> Snapshot<R> {
    pub(crate) fn publish(
        root: &Root,
        fetched: FetchedGraph,
        origin: Origin,
    ) -> Result<Self, Error> {
        let graph = PublishedGraph::publish::<R>(root, fetched, origin)?;
        let end = graph.positions[0].len();
        Ok(Self(NodeList::new(Span {
            snapshot: Arc::new(graph),
            position: 0,
            start: 0,
            end,
        })))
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
            .field("entity", snapshot.entity(0).identity())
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
            .field("entity", snapshot.entity(0).identity())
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
    span: Span,
    representation: PhantomData<fn() -> R>,
}

impl<R: Representation> NodeList<R> {
    fn new(span: Span) -> Self {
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
                self.span.snapshot.entity(self.span.position).identity(),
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
    span: Span,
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

/// A handle to one row of a snapshot, which dereferences to the row: the
/// application's struct, or a Wire row. It answers for the relationships
/// its read included at the path that reached it.
pub struct Node<R: Representation> {
    snapshot: Arc<PublishedGraph>,
    position: u32,
    row: u32,
    representation: PhantomData<fn() -> R>,
}

impl<R: Representation> Node<R> {
    /// The node of the row at `row` of the position `span` lists.
    fn at(span: &Span, row: u32) -> Self {
        Self {
            snapshot: Arc::clone(&span.snapshot),
            position: span.position,
            row,
            representation: PhantomData,
        }
    }

    /// A node of its own, holding the one row `origin` published.
    pub(crate) fn alone(root: &Root, entity: EntityId, row: R::Stored, origin: Origin) -> Self {
        Self {
            snapshot: Arc::new(PublishedGraph {
                includes: Arc::new(IncludeTree::flat(entity)),
                tables: Box::new([Table(Box::new(Stored::<R>(vec![row])))]),
                positions: Box::new([PositionRows::flat(1)]),
                model: root.model().clone(),
                root: root.id(),
                origin,
                edition: root.edition(),
            }),
            position: 0,
            row: 0,
            representation: PhantomData,
        }
    }

    /// The entity the row is of, in the model of the root that published
    /// it.
    pub(crate) fn entity(&self) -> EntityMetadata<'_> {
        self.snapshot.entity(self.position)
    }

    pub(crate) fn root(&self) -> RootId {
        self.snapshot.root
    }

    pub(crate) fn origin(&self) -> Origin {
        self.snapshot.origin
    }

    fn stored(&self) -> &R::Stored {
        self.snapshot.stored::<R>(self.position, self.row)
    }

    /// A row holding what a write through the node carries.
    pub(crate) fn source(&self) -> Cow<'_, EntityRow> {
        R::source(self.stored(), self.entity())
    }

    /// An edit of the row: what `assign` assigns to a draft, which amending
    /// writes. The row itself is never changed.
    pub fn edit(&self, assign: impl FnOnce(&mut R::Draft)) -> Edit<R> {
        Edit::new(WriteLicense::SourceBacked(self.clone()), assign)
    }

    /// The row's canonical Wire value, with each relationship its read
    /// included at the node's path nested under the relationship's name.
    #[must_use]
    pub fn to_wire(&self) -> WireObject {
        self.snapshot.wire(self.position, self.row)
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

    /// The target the included relationship at `index` of the node's
    /// position reaches at `position`, a row of `T`.
    fn one_at<T: Representation>(&self, (index, position): (usize, u32)) -> Option<Node<T>> {
        let target = self.snapshot.positions[self.position as usize]
            .edges(index)
            .one(self.row);
        target.map(|row| Node {
            snapshot: Arc::clone(&self.snapshot),
            position,
            row,
            representation: PhantomData,
        })
    }

    /// The targets the included relationship at `index` of the node's
    /// position reaches at `position`, rows of `T` in the relationship's
    /// declared order.
    fn many_at<T: Representation>(&self, (index, position): (usize, u32)) -> NodeList<T> {
        let rows = self.snapshot.positions[self.position as usize]
            .edges(index)
            .many(self.row);
        NodeList::new(Span {
            snapshot: Arc::clone(&self.snapshot),
            position,
            start: rows.start,
            end: rows.end,
        })
    }

    /// The index among the node's position's included relationships of the
    /// one named `relationship`, and the position it reaches, which holds
    /// rows of `T`.
    fn included<T: Representation>(
        &self,
        relationship: &str,
        to_many: bool,
    ) -> Option<(usize, u32)> {
        let snapshot = &self.snapshot;
        snapshot
            .includes
            .child(self.position, relationship)
            .filter(|(_, included)| {
                included.to_many == to_many
                    && snapshot.table(included.position).stored::<T>().is_some()
            })
            .map(|(index, included)| (index, included.position))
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
        R::row(self.stored())
    }
}

impl<T: Entity> Node<T> {
    /// The version the read observed, of an entity whose header declares an
    /// explicit version.
    #[must_use]
    pub fn version(&self) -> Version
    where
        T::FrameworkOwned: Versioned,
    {
        self.stored().1.version()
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
        let values = R::wire(self.stored(), entity);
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

/// A relationship accessor's answer for a relationship its node's read did
/// not include at the path that reached the node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unloaded {
    relationship: Cow<'static, str>,
}

impl Unloaded {
    fn named(relationship: &str) -> Self {
        Self {
            relationship: Cow::Owned(relationship.to_owned()),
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
    /// the included relationships.
    pub fn iter(&self) -> impl Iterator<Item = (&str, WireMember<'_>)> {
        let attributes = self
            .model
            .entity_by_id(self.entity)
            .attributes()
            .zip(&self.values)
            .map(|(attribute, value)| (attribute.name(), WireMember::Value(value)));
        let related = self.related.iter().map(|(name, related)| {
            let member = match related {
                Related::One(target) => WireMember::Object(target.as_deref()),
                Related::Many(targets) => WireMember::List(targets),
            };
            (&**name, member)
        });
        attributes.chain(related)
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
