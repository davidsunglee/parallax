//! Read delivery: a planned read run on a connection, one depth of its
//! include tree at a time, each tree position's fetch locking where its
//! entity's strategy under the read's concurrency preference says, its
//! cells read back as each member's declared type, its rows grouped by
//! concrete entity before they are decoded, and each position's entries
//! attached to the entries of the position they relate to.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use crate::concurrency::Concurrency;
use crate::database_binding::ResolvedBinding;
use crate::database_call::{Pace, call};
use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityId, EntityMetadata, MemberPosition};
use crate::neutral_type::NeutralType;
use crate::port::{Bind, PortConnection, PortError, ResultSet, ResultSetRow, Statement};
use crate::read_planning::{Continuation, IncludeTree, ReadPlan};
use crate::sql::{ReadLock, StatementCache, StatementShape, StatementTemplate, Window};
use crate::value::{EntityRow, KeyValue, ObjectKey, Value};
use crate::value_types::ConversionError;

/// What a read fetched: each tree position's rows, those rows grouped by
/// the concrete entity whose objects they decode to, and the entries of
/// each tree position.
pub struct FetchedGraph {
    model: DomainModel,
    includes: Arc<IncludeTree>,
    /// Each tree position's rows, by tree position.
    position_rows: Vec<TreePositionRows>,
    /// One group per concrete entity the read reached, in the order it
    /// first reached it: the arena at an index is decoded from the group
    /// at that index.
    concrete_rows: Vec<ConcreteRows>,
    /// Each tree position's entries, by tree position.
    position_entries: Vec<TreePositionEntries>,
    /// Whether a root follows the page the read delivered.
    has_next: bool,
    after_page: StreamAfterPage<Continuation>,
}

/// What a stream does after one of its pages.
#[derive(Debug)]
pub enum StreamAfterPage<Next> {
    /// Nothing follows: the stream is exhausted, or the read is no stream
    /// page.
    Exhausted,
    /// The next page follows, from where this one ended.
    Continues(Next),
    /// The refusal of two roots tied in the Continuation Order, which the
    /// stream reports once, after the roots before them.
    StoppedAtTie(Error),
}

/// The rows one tree position's fetch returned: the statement's template,
/// which says where each member's cell is, its result set, and how many of
/// its leading rows the read keeps; none where the position ran no
/// statement, as a back reference never does and an included position
/// whose parents hold no key to look up does not.
struct TreePositionRows(Option<(Arc<StatementTemplate>, Box<dyn ResultSet>, usize)>);

impl TreePositionRows {
    fn answered(template: Arc<StatementTemplate>, rows: Box<dyn ResultSet>) -> Self {
        let kept = rows.len();
        Self(Some((template, rows, kept)))
    }

    /// The rows the read keeps.
    fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |(_, _, kept)| *kept)
    }

    /// The rows keeping only the first `kept`, so that no row past them is
    /// decoded, published or followed below.
    fn keep(self, kept: usize) -> Self {
        Self(
            self.0
                .map(|(template, rows, held)| (template, rows, held.min(kept))),
        )
    }

    fn members<'f>(&'f self, entity: EntityMetadata<'f>, row: usize) -> MemberCells<'f> {
        let (template, rows, _) = self.0.as_ref().unwrap_or_else(|| unreachable!());
        MemberCells {
            row: rows.row(row),
            entity,
            cells: template.member_cells(),
            next: 0,
        }
    }

    /// The coordinate the database evaluated for the row at `row`, one
    /// carrier for each member `ordered` names, read from the cells
    /// capturing them as each member's type reads and never admitted.
    fn coordinate(
        &self,
        entity: EntityMetadata<'_>,
        ordered: &[MemberPosition],
        row: usize,
    ) -> Result<Box<[Value]>, Error> {
        let (template, rows, _) = self.0.as_ref().unwrap_or_else(|| unreachable!());
        let row = rows.row(row);
        ordered
            .iter()
            .zip(template.coordinate_cells())
            .map(|(&member, &cell)| {
                row.value(cell, entity.member(member).neutral_type())
                    .map_err(|error| Error::from(PortError::Cell(error)))
            })
            .collect()
    }

    /// The value of `member` in the row at `row`, read as its declared type.
    fn value(
        &self,
        entity: EntityMetadata<'_>,
        row: usize,
        member: MemberPosition,
    ) -> Result<Value, Error> {
        let (template, rows, _) = self.0.as_ref().unwrap_or_else(|| unreachable!());
        cell(rows.row(row), entity, template.member_cells(), member)
    }
}

/// Where a fetched row is before it is decoded: the tree position whose
/// fetch returned it, and its index among that fetch's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowLocation {
    tree_position: u32,
    row: u32,
}

/// The rows of one concrete entity a read fetched, each logical row once:
/// the rows its arena's objects are decoded from, in object order.
struct ConcreteRows {
    entity: EntityId,
    rows: RowLocations,
}

enum RowLocations {
    /// Every row the tree position at this index fetched, in fetched
    /// order: the rows of a concrete one tree position alone fetches.
    WholePosition(u32),
    /// One location of each logical row, or of each unequal observation of
    /// one, in the order the tree positions fetched them.
    Deduplicated(Box<[RowLocation]>),
}

impl ConcreteRows {
    fn len(&self, position_rows: &[TreePositionRows]) -> usize {
        match &self.rows {
            RowLocations::WholePosition(tree_position) => {
                position_rows[*tree_position as usize].len()
            }
            RowLocations::Deduplicated(rows) => rows.len(),
        }
    }

    /// Where the row the object at `object` is decoded from was fetched.
    fn at(&self, object: u32) -> RowLocation {
        match &self.rows {
            RowLocations::WholePosition(tree_position) => RowLocation {
                tree_position: *tree_position,
                row: object,
            },
            RowLocations::Deduplicated(rows) => rows[object as usize],
        }
    }
}

/// The rows of one concrete entity a read fetched, which one arena's
/// objects are decoded from.
#[derive(Clone, Copy)]
pub struct FetchedConcreteRows<'f> {
    graph: &'f FetchedGraph,
    concrete_rows: &'f ConcreteRows,
}

impl<'f> FetchedConcreteRows<'f> {
    #[must_use]
    pub fn entity(&self) -> EntityId {
        self.concrete_rows.entity
    }

    /// Each row's members, in object order.
    pub fn rows(&self) -> impl Iterator<Item = MemberCells<'f>> + use<'f> {
        let graph = self.graph;
        let concrete_rows = self.concrete_rows;
        let entity = graph.model.entity_by_id(concrete_rows.entity);
        (0..concrete_rows.len(&graph.position_rows)).map(move |object| {
            let RowLocation { tree_position, row } = concrete_rows.at(read_index(object));
            graph.position_rows[tree_position as usize].members(entity, row as usize)
        })
    }
}

impl FetchedGraph {
    /// The rows of each concrete entity the read reached, in the order it
    /// first reached it, which is the order of the arenas decoded from
    /// them.
    pub fn concrete_rows(&self) -> impl ExactSizeIterator<Item = FetchedConcreteRows<'_>> {
        self.concrete_rows
            .iter()
            .map(|concrete_rows| FetchedConcreteRows {
                graph: self,
                concrete_rows,
            })
    }

    #[must_use]
    pub fn includes(&self) -> &Arc<IncludeTree> {
        &self.includes
    }

    /// Whether another root follows the page the read delivered; never for
    /// a read of every root.
    #[must_use]
    pub fn has_next(&self) -> bool {
        self.has_next
    }

    /// What a stream does after the page this read fetched, whose plan was
    /// `plan`: it continues with the plan of the page after its last root,
    /// it is exhausted, or it stops at the tie it found. A read that is no
    /// stream page is followed by nothing.
    #[must_use]
    pub fn after_page(&self, plan: ReadPlan) -> StreamAfterPage<ReadPlan> {
        match &self.after_page {
            StreamAfterPage::Exhausted => StreamAfterPage::Exhausted,
            StreamAfterPage::Continues(continuation) => {
                StreamAfterPage::Continues(plan.continued(continuation.clone()))
            }
            StreamAfterPage::StoppedAtTie(refusal) => {
                StreamAfterPage::StoppedAtTie(refusal.clone())
            }
        }
    }

    /// The entries of each tree position, by tree position.
    #[must_use]
    pub fn into_position_entries(self) -> Box<[TreePositionEntries]> {
        self.position_entries.into()
    }
}

/// What a tree position holds: where each of its entries' objects is, and
/// the related entries of each relationship the position includes. An
/// object is held once in its concrete's arena, and a tree position has an
/// entry for it each time the position reaches it.
#[derive(Debug)]
pub struct TreePositionEntries {
    object_locations: ObjectLocations,
    /// The related entries of each relationship the position includes, in
    /// the order the include tree lists them.
    related_entries: Box<[RelatedEntries]>,
}

/// Where each entry of a tree position has its object.
#[derive(Debug)]
enum ObjectLocations {
    /// Every entry's object is in one concrete's arena, at these indices.
    SingleConcrete { arena: u32, objects: IndexList },
}

impl ObjectLocations {
    fn len(&self) -> u32 {
        let Self::SingleConcrete { objects, .. } = self;
        objects.len()
    }

    fn location(&self, entry: u32) -> ObjectLocation {
        let Self::SingleConcrete { arena, objects } = self;
        ObjectLocation {
            arena: *arena,
            object: objects.at(entry),
        }
    }

    /// The locations of the entries `entries` names, each an index among
    /// these.
    fn picked(&self, entries: &IndexList) -> Self {
        let Self::SingleConcrete { arena, objects } = self;
        let objects = match objects {
            IndexList::First(_) => entries.clone(),
            IndexList::At(_) => {
                IndexList::At(entries.iter().map(|entry| objects.at(entry)).collect())
            }
        };
        Self::SingleConcrete {
            arena: *arena,
            objects,
        }
    }
}

/// Where one object is in a snapshot: its arena, by index among the read's
/// arenas, and its index among that arena's objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjectLocation {
    pub arena: u32,
    pub object: u32,
}

/// Indices into a list: its first ones, in order, or the ones listed.
#[derive(Debug, Clone)]
enum IndexList {
    First(u32),
    At(Box<[u32]>),
}

impl IndexList {
    fn len(&self) -> u32 {
        match self {
            Self::First(len) => *len,
            Self::At(indices) => read_index(indices.len()),
        }
    }

    /// The index the list holds at `index`.
    fn at(&self, index: u32) -> u32 {
        match self {
            Self::First(_) => index,
            Self::At(indices) => indices[index as usize],
        }
    }

    /// The indices the list holds, in its order.
    fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.len()).map(|index| self.at(index))
    }
}

impl TreePositionEntries {
    /// The root position of a read that includes nothing, whose entries are
    /// the first `objects` objects of the first arena.
    #[must_use]
    pub fn flat(objects: u32) -> Self {
        Self {
            object_locations: ObjectLocations::SingleConcrete {
                arena: 0,
                objects: IndexList::First(objects),
            },
            related_entries: Box::default(),
        }
    }

    /// How many entries the position holds.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.object_locations.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Where the object of the entry at `entry` is.
    #[must_use]
    pub fn location(&self, entry: u32) -> ObjectLocation {
        self.object_locations.location(entry)
    }

    /// The related entries of the included relationship at `index`, in the
    /// order the include tree lists the position's.
    #[must_use]
    pub fn related_entries(&self, index: usize) -> &RelatedEntries {
        &self.related_entries[index]
    }
}

/// The entries one included relationship reaches from each entry of the
/// position that includes it, among the entries of the position it
/// reaches. The child position holds each entry's targets together, so
/// this is where each entry's run of targets starts, and where the last
/// ends.
#[derive(Debug)]
pub struct RelatedEntries(Box<[u32]>);

impl RelatedEntries {
    /// The entry of the child position that the entry at `entry` reaches
    /// through a to-one relationship; none where it reaches none.
    #[must_use]
    pub fn one(&self, entry: u32) -> Option<u32> {
        let targets = self.many(entry);
        (targets.start < targets.end).then_some(targets.start)
    }

    /// The entries of the child position that the entry at `entry`
    /// reaches, in the relationship's declared order.
    #[must_use]
    pub fn many(&self, entry: u32) -> Range<u32> {
        self.0[entry as usize]..self.0[entry as usize + 1]
    }

    /// How many entries of the position that includes the relationship
    /// these start from.
    fn sources(&self) -> u32 {
        read_index(self.0.len() - 1)
    }
}

/// One fetched row's members, read in member order.
pub struct MemberCells<'f> {
    row: &'f dyn ResultSetRow,
    entity: EntityMetadata<'f>,
    /// Each member's cell, in member order.
    cells: &'f [usize],
    next: usize,
}

impl MemberCells<'_> {
    /// The next member's value, read as its declared type.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when the stored value is not one
    /// the member admits, such as a null in a member that is not nullable,
    /// a float that is not finite, or a numeric wider than its declaration.
    pub fn next_value(&mut self) -> Result<Value, Error> {
        let member = MemberPosition::new(self.next);
        self.next += 1;
        cell(self.row, self.entity, self.cells, member)
    }

    /// The row with every member present.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when a stored value is not one
    /// its member admits.
    pub fn entity_row(mut self) -> Result<EntityRow, Error> {
        (0..self.cells.len())
            .map(|_| self.next_value().map(Some))
            .collect()
    }

    /// The next member's value, decoded by `decode`, which answers
    /// `Err(None)` for a value of another type and the conversion's failure
    /// for a value its type cannot hold.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when the stored value is not one
    /// the member or `decode` admits, and an [`ErrorKind::Usage`] error when
    /// `decode`'s type cannot hold the member's value.
    pub fn next_decoded<T>(
        &mut self,
        decode: impl FnOnce(Value) -> Result<T, Option<ConversionError>>,
    ) -> Result<T, Error> {
        let value = self.next_value()?;
        decode(value).map_err(|failure| match failure {
            None => invalid(self.last_name(), "a value of another type"),
            Some(failure) => Error::new(
                ErrorKind::Usage,
                "field-value-out-of-range",
                format!(
                    "the member {} holds a value its field's type cannot hold: {failure}",
                    self.last_name()
                ),
            ),
        })
    }

    /// The name of the member last read.
    fn last_name(&self) -> &str {
        self.next.checked_sub(1).map_or("", |member| {
            self.entity.member(MemberPosition::new(member)).name()
        })
    }
}

/// The value of `member` of `entity` in `row`, whose member cells are
/// `cells`, read as the member's declared type.
fn cell(
    row: &dyn ResultSetRow,
    entity: EntityMetadata<'_>,
    cells: &[usize],
    member: MemberPosition,
) -> Result<Value, Error> {
    let attribute = entity.member(member);
    let value = row
        .value(cells[member.index()], attribute.neutral_type())
        .map_err(|error| Error::from(PortError::Cell(error)))?;
    match value {
        Value::Null if attribute.nullable() => Ok(Value::Null),
        Value::Null => Err(invalid(attribute.name(), "a null")),
        value => value
            .admitted_as(attribute.neutral_type())
            .map_err(|_| invalid(attribute.name(), "a value outside its declared type")),
    }
}

/// The refusal of the member `name`, which held `stored`.
fn invalid(name: &str, stored: &str) -> Error {
    Error::new(
        ErrorKind::InvalidData,
        "stored-value-invalid",
        format!("the member {name} holds {stored}, which it does not admit"),
    )
}

/// An index among a read's rows, objects, entries or tree positions, each
/// counted below what a snapshot holds.
fn read_index(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

/// What a read's statements are rendered and run with: the connection,
/// the model, the statements rendered for it, the binding placing it, and
/// the concurrency preference of the writable attempt reading, if one is.
struct Reading<'r> {
    connection: &'r dyn PortConnection,
    model: &'r DomainModel,
    statements: &'r StatementCache,
    binding: &'r ResolvedBinding,
    preference: Option<Concurrency>,
    /// How many rows the read's statements fetched so far.
    fetched: usize,
}

impl Reading<'_> {
    fn template(&self, shape: &StatementShape) -> Arc<StatementTemplate> {
        self.statements.template(shape, self.model, self.binding)
    }

    /// Runs the statement of each template with its binds, all of them polled
    /// together on the one connection and presented in the order given,
    /// refusing rows past what a snapshot indexes, so that no arena of the
    /// read outgrows a `u32`.
    async fn run(
        &mut self,
        requests: Vec<(Arc<StatementTemplate>, Vec<Bind>)>,
    ) -> Result<Vec<TreePositionRows>, Error> {
        let (templates, statements): (Vec<_>, Vec<_>) = requests
            .into_iter()
            .map(|(template, binds)| {
                let statement = Statement::new(Arc::clone(template.sql()), binds);
                (template, statement)
            })
            .unzip();
        let answers: Vec<Box<dyn ResultSet>> =
            call(self.connection, &statements, Pace::Together).await?;
        templates
            .into_iter()
            .zip(answers)
            .map(|(template, rows)| {
                self.fetched = self.fetched.saturating_add(rows.len());
                if u32::try_from(self.fetched).is_err() {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "read-too-large",
                        "a read fetched more rows than a snapshot holds",
                    ));
                }
                Ok(TreePositionRows::answered(template, rows))
            })
            .collect()
    }

    fn lock(&self, entity: EntityId) -> ReadLock {
        if self.model.entity_by_id(entity).locks_reads(self.preference) {
            ReadLock::Shared
        } else {
            ReadLock::None
        }
    }
}

/// What a tree position's entries are while its read runs, before the rows
/// are grouped and each object's location is known.
enum EntrySources {
    /// Each entry is the row at this index of the position's own fetch.
    FetchedRows(IndexList),
    /// A back reference, which fetches nothing: each entry is the entry at
    /// this index of its parent's parent position.
    GrandparentEntries(IndexList),
}

impl EntrySources {
    /// The indices the entries are, into the position's own fetch or into
    /// its grandparent's entries.
    fn indices(&self) -> &IndexList {
        match self {
            Self::FetchedRows(indices) | Self::GrandparentEntries(indices) => indices,
        }
    }
}

/// Runs `plan` on `connection` with the statements `statements` renders
/// for `model` placed by `binding`, each fetch locking where its entity's
/// strategy under `preference`, which only a writable attempt's read
/// carries, is Locking: the root's fetch, then the included tree positions
/// one depth at a time, the fetches of one depth polled together. An
/// included position's fetch issues one statement over the distinct values
/// its parent's entries join on, and none where they join on none; a back
/// reference issues none. A page drops its lookahead root before any tree
/// position below the root, and a page the query's cap leaves empty issues
/// no statement. A stream page also drops every root from the first two
/// its coordinates tie, and keeps where the next page resumes.
pub(crate) async fn read(
    connection: &dyn PortConnection,
    plan: &ReadPlan,
    preference: Option<Concurrency>,
    (model, statements, binding): (&DomainModel, &StatementCache, &ResolvedBinding),
) -> Result<FetchedGraph, Error> {
    let mut reading = Reading {
        connection,
        model,
        statements,
        binding,
        preference,
        fetched: 0,
    };
    let tree = plan.includes();
    let root = if plan.reads_roots() {
        let shape = StatementShape::read(plan, reading.lock(tree.entity(0)));
        let template = reading.template(&shape);
        let binds = plan.binds(template.read_binds());
        let mut answers = reading.run(vec![(template, binds)]).await?;
        answers.pop().unwrap_or_else(|| unreachable!())
    } else {
        TreePositionRows(None)
    };
    if plan.single() && root.len() > 1 {
        return Err(Error::new(
            ErrorKind::TooManyResults,
            "too-many-results-found",
            "the query selected more than one row where it asked for one",
        ));
    }
    let returned = root.len();
    let (kept, after_page) = if plan.streamed_delivery() {
        let preceding = plan.continuation().map_or(0, |after| after.delivered);
        streamed(model, plan, &root, preceding)?
    } else {
        (plan.kept(returned), StreamAfterPage::Exhausted)
    };
    let root = root.keep(kept);
    let has_next = root.len() < returned;
    let mut builder = FetchedGraphBuilder {
        model,
        plan,
        entry_sources: vec![EntrySources::FetchedRows(IndexList::First(read_index(
            root.len(),
        )))],
        position_rows: vec![root],
        related_entries: (0..tree.len())
            .map(|tree_position| tree.included(tree_position).map(|_| None).collect())
            .collect(),
    };
    for depth in tree.depths() {
        builder.fetch_depth(&mut reading, depth).await?;
    }
    builder.finish(has_next, after_page)
}

/// How many of the roots a stream page's statement returned, `root`, the
/// page keeps, and what follows them, `preceding` roots having been
/// delivered before it. Two adjacent roots at one coordinate end the
/// stream: the page keeps the roots before the first of them, and the
/// stream is then refused. The scan reaches the lookahead root, so a tie
/// across a page boundary is found before a seek could pass over it.
fn streamed(
    model: &DomainModel,
    plan: &ReadPlan,
    root: &TreePositionRows,
    preceding: u64,
) -> Result<(usize, StreamAfterPage<Continuation>), Error> {
    let entity = model.entity_by_id(plan.includes().entity(0));
    let ordered: Vec<MemberPosition> = plan
        .root_fetch()
        .sort_keys
        .iter()
        .map(|key| key.member)
        .collect();
    let coordinates = (0..root.len())
        .map(|row| root.coordinate(entity, &ordered, row))
        .collect::<Result<Vec<_>, _>>()?;
    let delivered = |kept: usize| preceding.saturating_add(u64::try_from(kept).unwrap_or(u64::MAX));
    if let Some(tied) = (1..coordinates.len()).find(|&row| coordinates[row] == coordinates[row - 1])
    {
        let kept = tied - 1;
        let order = ordered
            .iter()
            .map(|&member| format!("{}.{}", entity.identity(), entity.member(member).name()))
            .collect::<Vec<_>>()
            .join(", ");
        let refusal = Error::new(
            ErrorKind::InvalidData,
            "snapshot-stream-continuation-order-not-total",
            format!(
                "the stream cannot deliver past its first {} roots: the next two stand at one \
                 Continuation Order coordinate, {:?}, so ({order}) is not total over the stored \
                 data",
                delivered(kept),
                coordinates[kept],
            ),
        );
        return Ok((kept, StreamAfterPage::StoppedAtTie(refusal)));
    }
    let kept = plan.kept(coordinates.len());
    let next = if kept < coordinates.len() {
        StreamAfterPage::Continues(Continuation {
            delivered: delivered(kept),
            coordinate: coordinates[kept - 1].clone(),
        })
    } else {
        StreamAfterPage::Exhausted
    };
    Ok((kept, next))
}

/// A read under way: each tree position's rows and entry sources so far,
/// and the related entries of each relationship it includes, once the
/// child position is attached.
struct FetchedGraphBuilder<'p> {
    model: &'p DomainModel,
    plan: &'p ReadPlan,
    position_rows: Vec<TreePositionRows>,
    entry_sources: Vec<EntrySources>,
    related_entries: Vec<Vec<Option<RelatedEntries>>>,
}

impl FetchedGraphBuilder<'_> {
    /// Fetches and attaches the tree positions `depth` spans, whose parents
    /// are attached: the statements of their fetches polled together, in
    /// tree position order.
    async fn fetch_depth(
        &mut self,
        reading: &mut Reading<'_>,
        depth: Range<u32>,
    ) -> Result<(), Error> {
        let tree = self.plan.includes();
        let fetching: Vec<u32> = depth
            .clone()
            .filter(|&tree_position| self.plan.fetch(tree_position).is_some())
            .collect();
        let gathered = fetching
            .iter()
            .map(|&tree_position| self.gather(tree_position))
            .collect::<Result<Vec<_>, _>>()?;
        let requests = fetching
            .iter()
            .zip(&gathered)
            .filter(|(_, (_, keys))| !keys.is_empty())
            .map(|(&tree_position, (_, keys))| {
                let entity = tree.entity(tree_position);
                let fetch = self.plan.fetch(tree_position);
                let fetch = fetch.unwrap_or_else(|| unreachable!());
                let shape =
                    StatementShape::fetch(entity, fetch, Window::Whole, reading.lock(entity));
                (
                    reading.template(&shape),
                    vec![Bind::Array(self.key_type(tree_position), keys.clone())],
                )
            })
            .collect();
        let mut answers = reading.run(requests).await?.into_iter();
        let mut gathered = gathered.into_iter();
        for tree_position in depth {
            let (parent, included) = tree.parent(tree_position).unwrap_or_else(|| unreachable!());
            let (rows, sources, related) = if self.plan.fetch(tree_position).is_some() {
                let navigation = tree.arrived_by(tree_position);
                let navigation = navigation.unwrap_or_else(|| unreachable!());
                let (joined, keys) = gathered.next().unwrap_or_else(|| unreachable!());
                let rows = if keys.is_empty() {
                    TreePositionRows(None)
                } else {
                    answers.next().unwrap_or_else(|| unreachable!())
                };
                let (picked, related) = attached(
                    &joined,
                    &rows,
                    (
                        self.model.entity_by_id(tree.entity(tree_position)),
                        navigation.target_member(),
                    ),
                    navigation.to_many(),
                )?;
                (rows, EntrySources::FetchedRows(picked), related)
            } else {
                let (sources, related) = self.back_reference(parent);
                (TreePositionRows(None), sources, related)
            };
            self.related_entries[parent as usize][included] = Some(related);
            self.position_rows.push(rows);
            self.entry_sources.push(sources);
        }
        Ok(())
    }

    /// The value each entry of `tree_position`'s parent joins on, none
    /// where it holds a null, and the distinct values among them in
    /// first-seen order.
    fn gather(&self, tree_position: u32) -> Result<(Vec<Option<KeyValue>>, Vec<Value>), Error> {
        let tree = self.plan.includes();
        let (parent, _) = tree.parent(tree_position).unwrap_or_else(|| unreachable!());
        let navigation = tree.arrived_by(tree_position);
        let navigation = navigation.unwrap_or_else(|| unreachable!());
        let sources = &self.entry_sources[parent as usize];
        debug_assert!(
            matches!(sources, EntrySources::FetchedRows(_)),
            "an Include Path ends at a back reference, so nothing is fetched below one"
        );
        let rows = sources.indices();
        let entity = self.model.entity_by_id(tree.entity(parent));
        let joined: Vec<Option<KeyValue>> = rows
            .iter()
            .map(|row| {
                self.position_rows[parent as usize]
                    .value(entity, row as usize, navigation.source_member())
                    .map(|value| (value != Value::Null).then_some(KeyValue(value)))
            })
            .collect::<Result<_, _>>()?;
        let mut seen = HashSet::new();
        let keys = joined
            .iter()
            .flatten()
            .filter(|key| seen.insert(*key))
            .map(|key| key.0.clone())
            .collect();
        Ok((joined, keys))
    }

    /// The type of the parent member whose distinct values `tree_position`'s
    /// fetch binds as one array.
    fn key_type(&self, tree_position: u32) -> NeutralType {
        let tree = self.plan.includes();
        let (parent, _) = tree.parent(tree_position).unwrap_or_else(|| unreachable!());
        let navigation = tree.arrived_by(tree_position);
        let navigation = navigation.unwrap_or_else(|| unreachable!());
        self.model
            .entity_by_id(tree.entity(parent))
            .member(navigation.source_member())
            .neutral_type()
    }

    /// What the entries of a back reference below `parent` are, and its
    /// related entries from `parent`: for each entry of `parent`, the
    /// entry of `parent`'s own parent that reached it.
    fn back_reference(&self, parent: u32) -> (EntrySources, RelatedEntries) {
        let tree = self.plan.includes();
        let (grandparent, through) = tree.parent(parent).unwrap_or_else(|| unreachable!());
        let arrived = &self.related_entries[grandparent as usize][through];
        let arrived = arrived.as_ref().unwrap_or_else(|| unreachable!());
        let reached: Box<[u32]> = (0..arrived.sources())
            .flat_map(|entry| arrived.many(entry).map(move |_| entry))
            .collect();
        let related = RelatedEntries((0..=read_index(reached.len())).collect());
        (
            EntrySources::GrandparentEntries(IndexList::At(reached)),
            related,
        )
    }

    /// The graph the read fetched, each tree position's entries located in
    /// its concrete's arena, refused where one root reaches unequal
    /// observations of one logical row; `has_next` says whether a root
    /// follows its page, and `after_page` what a stream does after it.
    fn finish(
        self,
        has_next: bool,
        after_page: StreamAfterPage<Continuation>,
    ) -> Result<FetchedGraph, Error> {
        let GroupedRows {
            concrete_rows,
            position_locations,
            conflicts,
        } = group_by_concrete(self.model, self.plan, &self.position_rows)?;
        let tree = self.plan.includes();
        let mut position_entries: Vec<TreePositionEntries> =
            Vec::with_capacity(self.entry_sources.len());
        for (tree_position, (sources, related)) in self
            .entry_sources
            .into_iter()
            .zip(self.related_entries)
            .enumerate()
        {
            let object_locations = match sources {
                EntrySources::FetchedRows(rows) => {
                    let located = position_locations[tree_position].as_ref();
                    located.unwrap_or_else(|| unreachable!()).picked(&rows)
                }
                EntrySources::GrandparentEntries(entries) => {
                    let parent = tree.parent(read_index(tree_position));
                    let grandparent = parent.and_then(|(parent, _)| tree.parent(parent));
                    let grandparent = grandparent.unwrap_or_else(|| unreachable!()).0;
                    position_entries[grandparent as usize]
                        .object_locations
                        .picked(&entries)
                }
            };
            position_entries.push(TreePositionEntries {
                object_locations,
                related_entries: related
                    .into_iter()
                    .map(|related| related.unwrap_or_else(|| unreachable!()))
                    .collect(),
            });
        }
        let graph = FetchedGraph {
            model: self.model.clone(),
            includes: Arc::clone(self.plan.includes()),
            position_rows: self.position_rows,
            concrete_rows,
            position_entries,
            has_next,
            after_page,
        };
        graph.refuse_conflicts(&conflicts)?;
        Ok(graph)
    }
}

/// The rows of a fetch that its tree position's entries are, and the
/// related entries reaching them from each parent entry, which joins on
/// the value `joined` holds for it: each fetched row whose member `target`
/// holds that value, in fetched order, or the first of them where the
/// relationship reaches one. The position holds each parent entry's
/// targets together.
fn attached(
    joined: &[Option<KeyValue>],
    rows: &TreePositionRows,
    (entity, target): (EntityMetadata<'_>, MemberPosition),
    to_many: bool,
) -> Result<(IndexList, RelatedEntries), Error> {
    let mut children: HashMap<KeyValue, Vec<u32>> = HashMap::new();
    for row in 0..rows.len() {
        let key = rows.value(entity, row, target)?;
        children
            .entry(KeyValue(key))
            .or_default()
            .push(read_index(row));
    }
    let targets = |key: &Option<KeyValue>| {
        key.as_ref()
            .and_then(|key| children.get(key))
            .map_or(&[][..], Vec::as_slice)
    };
    let reached = if to_many { usize::MAX } else { 1 };
    let mut held = Vec::new();
    let starts = std::iter::once(0)
        .chain(joined.iter().map(|key| {
            held.extend(targets(key).iter().take(reached));
            read_index(held.len())
        }))
        .collect();
    Ok((IndexList::At(held.into()), RelatedEntries(starts)))
}

/// One logical row the read observed with unequal stored values: the
/// concrete group holding it, its key, and the object each unequal
/// observation of it is decoded to.
struct FetchedRowConflict {
    group: u32,
    key: ObjectKey,
    rows: Vec<u32>,
}

/// Each concrete entity's rows, in the order the read first reached it,
/// where each fetched tree position's rows are as objects, and the logical
/// rows observed unequally.
struct GroupedRows {
    concrete_rows: Vec<ConcreteRows>,
    /// By tree position: where each of its fetched rows will be as an
    /// object; none for a back reference, which fetches nothing.
    position_locations: Vec<Option<ObjectLocations>>,
    conflicts: Vec<FetchedRowConflict>,
}

/// The rows `position_rows` holds, a tree position each of `plan`'s,
/// grouped by concrete entity. The group of a concrete one tree position
/// fetches is that position's rows; the group of a concrete several fetch
/// holds each logical row once, keyed as the entity's key members are,
/// except that unequal observations of one row are each held, and each
/// such row is a possible conflict.
fn group_by_concrete(
    model: &DomainModel,
    plan: &ReadPlan,
    position_rows: &[TreePositionRows],
) -> Result<GroupedRows, Error> {
    let tree = plan.includes();
    let mut concretes: Vec<(EntityId, Vec<u32>)> = Vec::new();
    for tree_position in (0..tree.len()).filter(|&position| plan.fetch(position).is_some()) {
        let entity = tree.entity(tree_position);
        match concretes
            .iter_mut()
            .find(|(concrete, _)| *concrete == entity)
        {
            Some((_, positions)) => positions.push(tree_position),
            None => concretes.push((entity, vec![tree_position])),
        }
    }
    let mut position_locations: Vec<Option<ObjectLocations>> =
        position_rows.iter().map(|_| None).collect();
    let mut conflicts = Vec::new();
    let mut concrete_rows = Vec::with_capacity(concretes.len());
    for (arena, (entity, positions)) in concretes.into_iter().enumerate() {
        let arena = read_index(arena);
        if let [tree_position] = positions[..] {
            position_locations[tree_position as usize] = Some(ObjectLocations::SingleConcrete {
                arena,
                objects: IndexList::First(read_index(position_rows[tree_position as usize].len())),
            });
            concrete_rows.push(ConcreteRows {
                entity,
                rows: RowLocations::WholePosition(tree_position),
            });
            continue;
        }
        let (locations, maps, unequal) =
            deduplicated(position_rows, model.entity_by_id(entity), &positions)?;
        for (tree_position, map) in positions.into_iter().zip(maps) {
            position_locations[tree_position as usize] = Some(ObjectLocations::SingleConcrete {
                arena,
                objects: IndexList::At(map),
            });
        }
        conflicts.extend(unequal.into_iter().map(|(key, rows)| FetchedRowConflict {
            group: arena,
            key,
            rows,
        }));
        concrete_rows.push(ConcreteRows {
            entity,
            rows: RowLocations::Deduplicated(locations),
        });
    }
    conflicts.sort_by_key(|conflict| (conflict.group, conflict.rows[0]));
    Ok(GroupedRows {
        concrete_rows,
        position_locations,
        conflicts,
    })
}

/// One location of each logical row of `entity` that the tree positions
/// `positions` fetched, or of each unequal observation of one, the object
/// each fetched row of each position is, and the key and objects of each
/// logical row observed unequally.
type Deduplicated = (
    Box<[RowLocation]>,
    Vec<Box<[u32]>>,
    Vec<(ObjectKey, Vec<u32>)>,
);

fn deduplicated(
    position_rows: &[TreePositionRows],
    entity: EntityMetadata<'_>,
    positions: &[u32],
) -> Result<Deduplicated, Error> {
    let mut locations: Vec<RowLocation> = Vec::new();
    let mut keyed: HashMap<ObjectKey, Vec<u32>> = HashMap::new();
    let mut maps = Vec::with_capacity(positions.len());
    for &tree_position in positions {
        let rows = &position_rows[tree_position as usize];
        let mut map = Vec::with_capacity(rows.len());
        for row in 0..rows.len() {
            let key = ObjectKey::read(entity, |member| rows.value(entity, row, member))?;
            let location = RowLocation {
                tree_position,
                row: read_index(row),
            };
            let objects = keyed.entry(key).or_default();
            let object = equal(position_rows, entity, &locations, objects, location)?
                .unwrap_or_else(|| {
                    let object = read_index(locations.len());
                    locations.push(location);
                    objects.push(object);
                    object
                });
            map.push(object);
        }
        maps.push(map.into());
    }
    let unequal = keyed
        .into_iter()
        .filter(|(_, objects)| objects.len() > 1)
        .collect();
    Ok((locations.into(), maps, unequal))
}

/// The first of `objects`, each decoded from the row `locations` holds at
/// its index, whose row holds the stored values the row at `location`
/// holds.
fn equal(
    position_rows: &[TreePositionRows],
    entity: EntityMetadata<'_>,
    locations: &[RowLocation],
    objects: &[u32],
    location: RowLocation,
) -> Result<Option<u32>, Error> {
    for &object in objects {
        if differing(position_rows, entity, locations[object as usize], location)?.is_empty() {
            return Ok(Some(object));
        }
    }
    Ok(None)
}

/// The members whose stored values two fetched rows of `entity` disagree
/// on, in member order.
fn differing(
    position_rows: &[TreePositionRows],
    entity: EntityMetadata<'_>,
    left: RowLocation,
    right: RowLocation,
) -> Result<Vec<MemberPosition>, Error> {
    let value = |location: RowLocation, member| {
        position_rows[location.tree_position as usize].value(entity, location.row as usize, member)
    };
    entity
        .attributes()
        .enumerate()
        .map(|(member, _)| MemberPosition::new(member))
        .filter_map(|member| match (value(left, member), value(right, member)) {
            (Ok(left), Ok(right)) => (left != right).then_some(Ok(member)),
            (Err(error), _) | (_, Err(error)) => Some(Err(error)),
        })
        .collect()
}

impl FetchedGraph {
    /// Refuses the read where one root reaches unequal observations of one
    /// logical row: the first such root and its first such row. Unequal
    /// observations that only separate roots reach stand, each in its own
    /// root's graph.
    fn refuse_conflicts(&self, conflicts: &[FetchedRowConflict]) -> Result<(), Error> {
        if conflicts.is_empty() {
            return Ok(());
        }
        let grouped: HashMap<ObjectLocation, usize> = conflicts
            .iter()
            .enumerate()
            .flat_map(|(index, conflict)| {
                conflict.rows.iter().map(move |&object| {
                    let location = ObjectLocation {
                        arena: conflict.group,
                        object,
                    };
                    (location, index)
                })
            })
            .collect();
        for root in 0..self.position_entries[0].len() {
            let mut reached: Vec<Vec<u32>> = conflicts.iter().map(|_| Vec::new()).collect();
            let mut pending = vec![(0, root)];
            while let Some((tree_position, entry)) = pending.pop() {
                let entries = &self.position_entries[tree_position as usize];
                let location = entries.location(entry);
                if let Some(&index) = grouped.get(&location) {
                    reached[index].push(location.object);
                }
                for (index, included) in self.includes.included(tree_position).enumerate() {
                    pending.extend(
                        entries
                            .related_entries(index)
                            .many(entry)
                            .map(|target| (included.tree_position, target)),
                    );
                }
            }
            let conflicting = reached
                .into_iter()
                .enumerate()
                .find_map(|(index, mut objects)| {
                    objects.sort_unstable();
                    objects.dedup();
                    (objects.len() > 1).then_some((index, objects))
                });
            if let Some((index, objects)) = conflicting {
                return Err(self.conflict(&conflicts[index], &objects)?);
            }
        }
        Ok(())
    }

    /// The refusal of a logical row whose unequal observations are decoded
    /// to the objects `objects`, naming its key, the members the two of
    /// them first in stored-value order disagree on and where each was
    /// fetched, and none of their values. Which two it names is independent
    /// of the order rows arrive in and of the order Include Paths are
    /// stated in.
    fn conflict(&self, conflict: &FetchedRowConflict, objects: &[u32]) -> Result<Error, Error> {
        let concrete_rows = &self.concrete_rows[conflict.group as usize];
        let entity = self.model.entity_by_id(concrete_rows.entity);
        let stored = |location: RowLocation| {
            let rows = &self.position_rows[location.tree_position as usize];
            (0..entity.attributes().count())
                .map(|member| {
                    rows.value(entity, location.row as usize, MemberPosition::new(member))
                })
                .collect::<Result<Vec<_>, _>>()
        };
        let mut ordered = Vec::with_capacity(objects.len());
        for location in objects.iter().map(|&object| concrete_rows.at(object)) {
            let stored = stored(location);
            ordered.push((
                format!("{:?}", stored?),
                location.tree_position,
                location.row,
            ));
        }
        ordered.sort_unstable();
        let [left, right] = [&ordered[0], &ordered[1]].map(|(_, tree_position, row)| RowLocation {
            tree_position: *tree_position,
            row: *row,
        });
        let members = differing(&self.position_rows, entity, left, right)?
            .into_iter()
            .map(|member| entity.member(member).name())
            .collect::<Vec<_>>()
            .join(", ");
        let mut fetched = [
            (left.tree_position, left.row),
            (right.tree_position, right.row),
        ];
        fetched.sort_unstable();
        let [(left_position, left_row), (right_position, right_row)] = fetched;
        Ok(Error::new(
            ErrorKind::InvalidData,
            "snapshot-fetched-row-conflict",
            format!(
                "{} {}: the rows fetched at ({}, {}) and ({}, {}), each a tree position and \
                 its row's ordinal there, hold unequal stored values for {members}",
                entity.identity(),
                conflict.key,
                left_position,
                left_row,
                right_position,
                right_row,
            ),
        ))
    }
}

#[cfg(test)]
mod tests;
