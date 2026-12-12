//! Read delivery: a planned read run on a connection, one depth of its
//! include tree at a time, each tree position's fetch locking where its
//! entity's strategy under the read's concurrency preference says, its
//! cells read back as each member's declared type, its rows grouped by
//! concrete entity before they are decoded, and each position's entries
//! attached to the entries of the position they relate to.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use crate::WIRE_TYPE_KEY;
use crate::concurrency::Concurrency;
use crate::database_binding::ResolvedBinding;
use crate::database_call::{Pace, call};
use crate::error::{Error, ErrorKind};
use crate::model::{
    AttributeMetadata, DomainModel, EntityId, EntityIdentity, EntityMetadata, MemberPosition,
};
use crate::neutral_type::NeutralType;
use crate::port::{Bind, PortConnection, PortError, ResultSet, ResultSetRow, Statement};
use crate::read_planning::{Continuation, IncludeTree, ReadPlan};
use crate::sql::{
    MappedConcrete, ReadInputs, ReadLock, StatementCache, StatementShape, StatementTemplate,
    Window, binds,
};
use crate::supported::locking_read;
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
    /// Each root the read kept that its stored data classifies, in result
    /// order.
    classified_roots: Box<[ClassifiedRoot]>,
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

/// What one statement returned: its template, which says which concretes
/// its rows may be and where each cell is, and its result set, before the
/// read decides how many of its rows it keeps.
struct Answer {
    template: Arc<StatementTemplate>,
    rows: Box<dyn ResultSet>,
}

impl Answer {
    fn len(&self) -> usize {
        self.rows.len()
    }

    /// The coordinate the database evaluated for the row at `row`, one
    /// carrier for each member `ordered` names, read from the cells
    /// capturing them as each member's type reads and never admitted.
    fn coordinate(
        &self,
        ordered: &[AttributeMetadata<'_>],
        row: usize,
    ) -> Result<Box<[Value]>, Error> {
        let row = self.rows.row(row);
        ordered
            .iter()
            .zip(self.template.capture_cells())
            .map(|(attribute, &cell)| read_cell(row, cell, attribute.neutral_type()))
            .collect()
    }
}

/// The rows one tree position's fetch returned that the read keeps and
/// classified as a concrete's: the statement's template and result set,
/// and each such row's place in it and concrete; none where the position
/// ran no statement, as a back reference never does and an included
/// position whose parents hold no key to look up does not. A kept row its
/// stored data classifies is no row of the position: it is decoded,
/// grouped and followed nowhere.
struct TreePositionRows(Option<FetchedStatement>);

struct FetchedStatement {
    template: Arc<StatementTemplate>,
    rows: Box<dyn ResultSet>,
    kept: KeptRows,
}

/// The rows of a statement the read keeps as a concrete's, in fetched
/// order.
enum KeptRows {
    /// Its first rows, each of the template's one concrete.
    First(usize),
    /// Each row's index in the result set and its concrete's index among
    /// the template's.
    Tagged(Box<[(u32, u32)]>),
}

impl TreePositionRows {
    /// The first `kept` rows of `answer`, each filed under the concrete its
    /// variant cell names, and the classification of each whose tag names
    /// no concrete the read selects, by its index among the `kept`. No row
    /// past them is classified, decoded, published or followed below.
    fn answered(
        model: &DomainModel,
        answer: Answer,
        kept: usize,
    ) -> Result<(Self, Vec<ClassifiedRoot>), Error> {
        let Answer { template, rows } = answer;
        let kept = kept.min(rows.len());
        let (kept, classified) = match template.variant_cell() {
            None => (KeptRows::First(kept), Vec::new()),
            Some(cell) => {
                let mut tagged = Vec::with_capacity(kept);
                let mut classified = Vec::new();
                for row in 0..kept {
                    let tag = read_cell(rows.row(row), cell, NeutralType::String)?;
                    match template.concrete_named(model, &tag) {
                        Some(concrete) => tagged.push((read_index(row), read_index(concrete))),
                        None => classified.push(ClassifiedRoot {
                            ordinal: read_index(row),
                            issues: Box::new([StoredDataIssue::family_tag_unknown(
                                model, &template, tag,
                            )]),
                        }),
                    }
                }
                (KeptRows::Tagged(tagged.into()), classified)
            }
        };
        let statement = FetchedStatement {
            template,
            rows,
            kept,
        };
        Ok((Self(Some(statement)), classified))
    }

    /// Every row of `answer`, the fetch of an included position, and the
    /// classification of each whose tag names no concrete it selects, by
    /// its index in the result set.
    fn whole(model: &DomainModel, answer: Answer) -> Result<(Self, Vec<ClassifiedRoot>), Error> {
        let kept = answer.len();
        Self::answered(model, answer, kept)
    }

    /// The value of `member`, which the tree position's entity declares, in
    /// the fetched row at `fetched`, whichever concrete it is.
    fn fetched_value(
        &self,
        model: &DomainModel,
        fetched: usize,
        member: MemberPosition,
    ) -> Result<Value, Error> {
        let statement = self.statement();
        let concrete = &statement.template.concretes()[0];
        cell(
            statement.rows.row(fetched),
            model.entity_by_id(concrete.entity),
            &concrete.member_cells,
            member,
        )
    }

    fn statement(&self) -> &FetchedStatement {
        self.0.as_ref().unwrap_or_else(|| unreachable!())
    }

    /// The rows the read keeps as a concrete's.
    fn len(&self) -> usize {
        self.0
            .as_ref()
            .map_or(0, |statement| match &statement.kept {
                KeptRows::First(kept) => *kept,
                KeptRows::Tagged(rows) => rows.len(),
            })
    }

    /// The concrete every row is, where the position's statement names one
    /// or ran none: then `position_entity`, the entity the tree position
    /// reads, where it is no abstract position.
    fn single_concrete(&self, position_entity: EntityMetadata<'_>) -> Option<EntityId> {
        match &self.0 {
            None => (!position_entity.is_abstract()).then(|| position_entity.id()),
            Some(statement) => matches!(statement.kept, KeptRows::First(_))
                .then(|| statement.template.concretes()[0].entity),
        }
    }

    /// The index in the result set of the row at `row`, and its concrete
    /// with each of its members' cells.
    fn located(&self, row: usize) -> (usize, &MappedConcrete) {
        let statement = self.statement();
        let (fetched, concrete) = match &statement.kept {
            KeptRows::First(_) => (row, 0),
            KeptRows::Tagged(rows) => (rows[row].0 as usize, rows[row].1 as usize),
        };
        (fetched, &statement.template.concretes()[concrete])
    }

    /// The concrete the row at `row` is, and each of its members' cells.
    fn concrete(&self, row: usize) -> &MappedConcrete {
        self.located(row).1
    }

    fn members<'f>(&'f self, model: &'f DomainModel, row: usize) -> MemberCells<'f> {
        let (fetched, concrete) = self.located(row);
        MemberCells {
            row: self.statement().rows.row(fetched),
            entity: model.entity_by_id(concrete.entity),
            cells: &concrete.member_cells,
        }
    }

    /// The value of `member` in the row at `row`, read as its concrete
    /// declares it. A member the tree position's entity declares has the
    /// same position in every concrete at or below it.
    fn value(
        &self,
        model: &DomainModel,
        row: usize,
        member: MemberPosition,
    ) -> Result<Value, Error> {
        self.members(model, row).value(member)
    }
}

/// A root a read kept whose stored data contradicts the model, which no
/// object stands for: its index among the roots the read kept, and what
/// its stored data was found to be.
#[derive(Debug, Clone)]
pub struct ClassifiedRoot {
    pub ordinal: u32,
    pub issues: Box<[StoredDataIssue]>,
}

/// One diagnosis of stored data that contradicts the model: its code, the
/// entity it is reported at and the stored value it rejected. The rejected
/// value is reached only by asking for it, and `Debug` leaves it out.
#[derive(Clone, PartialEq)]
pub struct StoredDataIssue {
    code: &'static str,
    entity: EntityIdentity,
    rejected: Value,
}

impl StoredDataIssue {
    /// The issue of a row of `template`'s statement whose tag, `tag`, names
    /// no concrete the read selects, reported at its family's root.
    fn family_tag_unknown(model: &DomainModel, template: &StatementTemplate, tag: Value) -> Self {
        let family = model
            .entity_by_id(template.concretes()[0].entity)
            .family_root();
        Self {
            code: "stored-data-family-tag-unknown",
            entity: family.identity().clone(),
            rejected: tag,
        }
    }

    /// The issue's code, one of core's stored-data issue codes.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// The entity the issue is reported at.
    #[must_use]
    pub fn entity(&self) -> &EntityIdentity {
        &self.entity
    }

    /// The stored value the issue rejected, which is diagnosis only.
    #[must_use]
    pub fn rejected_value(&self) -> &Value {
        &self.rejected
    }
}

/// What the issue found, spelling no stored value.
impl std::fmt::Display for StoredDataIssue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "a row of the {} family holds a tag that names no concrete subtype the read selects",
            self.entity
        )
    }
}

impl std::fmt::Debug for StoredDataIssue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredDataIssue")
            .field("code", &self.code)
            .field("entity", &self.entity)
            .finish_non_exhaustive()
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
        (0..concrete_rows.len(&graph.position_rows)).map(move |object| {
            let RowLocation { tree_position, row } = concrete_rows.at(read_index(object));
            graph.position_rows[tree_position as usize].members(&graph.model, row as usize)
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

    /// Each root the read kept that its stored data classifies, in result
    /// order. The root position has no entry for one.
    #[must_use]
    pub fn classified_roots(&self) -> &[ClassifiedRoot] {
        &self.classified_roots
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
    /// The entries' objects are in several concretes' arenas, each where
    /// its location says.
    ManyConcretes(Box<[ObjectLocation]>),
}

impl ObjectLocations {
    /// The compact form of `locations`, each entry's in order, where they
    /// share one arena: `arena`, for a tree position of no entries.
    fn of(locations: Vec<ObjectLocation>, arena: Option<u32>) -> Self {
        let first = locations.first().map(|location| location.arena).or(arena);
        match first {
            Some(arena) if locations.iter().all(|location| location.arena == arena) => {
                Self::SingleConcrete {
                    arena,
                    objects: IndexList::At(
                        locations.iter().map(|location| location.object).collect(),
                    ),
                }
            }
            _ => Self::ManyConcretes(locations.into()),
        }
    }

    fn len(&self) -> u32 {
        match self {
            Self::SingleConcrete { objects, .. } => objects.len(),
            Self::ManyConcretes(locations) => read_index(locations.len()),
        }
    }

    fn location(&self, entry: u32) -> ObjectLocation {
        match self {
            Self::SingleConcrete { arena, objects } => ObjectLocation {
                arena: *arena,
                object: objects.at(entry),
            },
            Self::ManyConcretes(locations) => locations[entry as usize],
        }
    }

    /// The locations of the entries `entries` names, each an index among
    /// these.
    fn picked(&self, entries: &IndexList) -> Self {
        match self {
            Self::SingleConcrete { arena, objects } => Self::SingleConcrete {
                arena: *arena,
                objects: match objects {
                    IndexList::First(_) => entries.clone(),
                    IndexList::At(_) => {
                        IndexList::At(entries.iter().map(|entry| objects.at(entry)).collect())
                    }
                },
            },
            Self::ManyConcretes(_) => {
                Self::ManyConcretes(entries.iter().map(|entry| self.location(entry)).collect())
            }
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

/// One fetched row's members, each read by its position.
pub struct MemberCells<'f> {
    row: &'f dyn ResultSetRow,
    entity: EntityMetadata<'f>,
    /// Each member's cell, in member order.
    cells: &'f [usize],
}

impl<'f> MemberCells<'f> {
    /// The entity whose members the row holds.
    #[must_use]
    pub fn entity(&self) -> EntityMetadata<'f> {
        self.entity
    }

    /// The value of `member`, read as its declared type.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when the stored value is not one
    /// the member admits, such as a null in a member that is not nullable,
    /// a float that is not finite, or a numeric wider than its declaration.
    pub fn value(&self, member: MemberPosition) -> Result<Value, Error> {
        cell(self.row, self.entity, self.cells, member)
    }

    /// The row with every member present.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when a stored value is not one
    /// its member admits.
    pub fn entity_row(self) -> Result<EntityRow, Error> {
        (0..self.cells.len())
            .map(|member| self.value(MemberPosition::new(member)).map(Some))
            .collect()
    }

    /// The value of `member`, decoded by `decode`, which answers `Err(None)`
    /// for a value of another type and the conversion's failure for a value
    /// its type cannot hold.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error when the stored value is not one
    /// the member or `decode` admits, and an [`ErrorKind::Usage`] error when
    /// `decode`'s type cannot hold the member's value.
    pub fn decoded<T>(
        &self,
        member: MemberPosition,
        decode: impl FnOnce(Value) -> Result<T, Option<ConversionError>>,
    ) -> Result<T, Error> {
        let name = self.entity.member(member).name();
        decode(self.value(member)?).map_err(|failure| match failure {
            None => invalid(name, "a value of another type"),
            Some(failure) => Error::new(
                ErrorKind::Usage,
                "field-value-out-of-range",
                format!("the member {name} holds a value its field's type cannot hold: {failure}"),
            ),
        })
    }
}

/// The value of `row`'s cell at `cell`, read as `neutral_type`.
fn read_cell(
    row: &dyn ResultSetRow,
    cell: usize,
    neutral_type: NeutralType,
) -> Result<Value, Error> {
    row.value(cell, neutral_type)
        .map_err(|error| Error::from(PortError::Cell(error)))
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
    let value = read_cell(row, cells[member.index()], attribute.neutral_type())?;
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
    ) -> Result<Vec<Answer>, Error> {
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
                Ok(Answer { template, rows })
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
    let answer = if plan.reads_roots() {
        let lock = reading.lock(tree.entity(0));
        if lock == ReadLock::Shared {
            locking_read(model, &plan.root_fetch().selection)?;
        }
        let shape = StatementShape::read(plan, lock);
        let template = reading.template(&shape);
        let inputs = ReadInputs {
            plan,
            parent_keys: &[],
        };
        let binds = binds(template.read_placeholders(), &inputs);
        let mut answers = reading.run(vec![(template, binds)]).await?;
        answers.pop()
    } else {
        None
    };
    let returned = answer.as_ref().map_or(0, Answer::len);
    if plan.single() && returned > 1 {
        return Err(Error::new(
            ErrorKind::TooManyResults,
            "too-many-results-found",
            "the query selected more than one row where it asked for one",
        ));
    }
    let (kept, after_page) = match &answer {
        Some(answer) if plan.streamed_delivery() => {
            let preceding = plan.continuation().map_or(0, |after| after.delivered);
            streamed(model, plan, answer, preceding)?
        }
        _ => (plan.kept(returned), StreamAfterPage::Exhausted),
    };
    let (root, classified_roots) = match answer {
        Some(answer) => TreePositionRows::answered(model, answer, kept)?,
        None => (TreePositionRows(None), Vec::new()),
    };
    let has_next = kept < returned;
    let root_entries = read_index(root.len());
    let mut builder = FetchedGraphBuilder {
        model,
        plan,
        entry_sources: vec![EntrySources::FetchedRows(IndexList::First(root_entries))],
        position_rows: vec![root],
        related_entries: (0..tree.len())
            .map(|tree_position| tree.included(tree_position).map(|_| None).collect())
            .collect(),
        roots: vec![(0..root_entries).collect()],
        invalidated: Vec::new(),
    };
    for depth in tree.depths() {
        builder.fetch_depth(&mut reading, depth).await?;
    }
    builder.finish(has_next, after_page, classified_roots.into())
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
    root: &Answer,
    preceding: u64,
) -> Result<(usize, StreamAfterPage<Continuation>), Error> {
    let ordered: Vec<AttributeMetadata<'_>> = plan
        .root_fetch()
        .sort_keys
        .iter()
        .map(|key| model.entity_by_id(key.entity).member(key.member))
        .collect();
    let coordinates = (0..root.len())
        .map(|row| root.coordinate(&ordered, row))
        .collect::<Result<Vec<_>, _>>()?;
    let delivered = |kept: usize| preceding.saturating_add(u64::try_from(kept).unwrap_or(u64::MAX));
    if let Some(tied) = (1..coordinates.len()).find(|&row| coordinates[row] == coordinates[row - 1])
    {
        let kept = tied - 1;
        let order = ordered
            .iter()
            .map(|attribute| format!("{}.{}", attribute.entity(), attribute.name()))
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
    /// Each tree position's entries' root entries, by tree position.
    roots: Vec<Vec<u32>>,
    /// Each root entry an included row its stored data classifies is
    /// reached from, and what that row was found to be.
    invalidated: Vec<(u32, StoredDataIssue)>,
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
        // A position selecting no concrete issues no statement.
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
                let shape = StatementShape::fetch(fetch, Window::Whole, reading.lock(entity));
                let template = reading.template(&shape);
                let inputs = ReadInputs {
                    plan: self.plan,
                    parent_keys: keys,
                };
                let binds = binds(template.read_placeholders(), &inputs);
                (template, binds)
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
                let (rows, classified) = if keys.is_empty() {
                    (TreePositionRows(None), Vec::new())
                } else {
                    let answer = answers.next().unwrap_or_else(|| unreachable!());
                    TreePositionRows::whole(self.model, answer)?
                };
                self.invalidate(
                    parent,
                    &joined,
                    &rows,
                    navigation.target_member(),
                    classified,
                )?;
                let (picked, related) = attached(
                    &joined,
                    &rows,
                    (self.model, navigation.target_member()),
                    navigation.to_many(),
                )?;
                (rows, EntrySources::FetchedRows(picked), related)
            } else {
                let (sources, related) = self.back_reference(tree_position);
                (TreePositionRows(None), sources, related)
            };
            let parent_roots = &self.roots[parent as usize];
            let roots = (0..related.sources())
                .flat_map(|entry| {
                    related
                        .many(entry)
                        .map(move |_| parent_roots[entry as usize])
                })
                .collect();
            self.roots.push(roots);
            self.related_entries[parent as usize][included] = Some(related);
            self.position_rows.push(rows);
            self.entry_sources.push(sources);
        }
        Ok(())
    }

    /// Charges the issues of each row `rows` classified to every root whose
    /// entry of the parent position joins on that row's `target_member`.
    fn invalidate(
        &mut self,
        parent: u32,
        joined: &[Option<KeyValue>],
        rows: &TreePositionRows,
        target_member: MemberPosition,
        classified: Vec<ClassifiedRoot>,
    ) -> Result<(), Error> {
        for row in classified {
            let key = rows.fetched_value(self.model, row.ordinal as usize, target_member)?;
            let key = Some(KeyValue(key));
            for (entry, _) in joined.iter().enumerate().filter(|(_, held)| **held == key) {
                let root = self.roots[parent as usize][entry];
                self.invalidated
                    .extend(row.issues.iter().map(|issue| (root, issue.clone())));
            }
        }
        Ok(())
    }

    /// The value each entry of `tree_position`'s parent joins on, none
    /// where it holds a null or is of a concrete the relationship is not
    /// followed from, and the distinct values among them in first-seen
    /// order: none for a position selecting no concrete.
    fn gather(&self, tree_position: u32) -> Result<(Vec<Option<KeyValue>>, Vec<Value>), Error> {
        let tree = self.plan.includes();
        let (parent, included) = tree.parent(tree_position).unwrap_or_else(|| unreachable!());
        let included = tree.included(parent).nth(included);
        let included = included.unwrap_or_else(|| unreachable!());
        let dormant = tree.selection(tree_position).concretes.is_empty();
        let navigation = tree.arrived_by(tree_position);
        let navigation = navigation.unwrap_or_else(|| unreachable!());
        let sources = &self.entry_sources[parent as usize];
        debug_assert!(
            matches!(sources, EntrySources::FetchedRows(_)),
            "an Include Path ends at a back reference, so nothing is fetched below one"
        );
        let rows = sources.indices();
        let parent_rows = &self.position_rows[parent as usize];
        let joined: Vec<Option<KeyValue>> = rows
            .iter()
            .map(|row| {
                let concrete = parent_rows.concrete(row as usize).entity;
                if dormant || !included.follows_from(concrete) {
                    return Ok(None);
                }
                parent_rows
                    .value(self.model, row as usize, navigation.source_member())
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

    /// What the entries of the back reference `tree_position` are, and its
    /// related entries from its parent: for each entry of the parent, the
    /// entry of the parent's own parent that reached it, where the back
    /// reference's view selects that entry's concrete.
    fn back_reference(&self, tree_position: u32) -> (EntrySources, RelatedEntries) {
        let tree = self.plan.includes();
        let (parent, _) = tree.parent(tree_position).unwrap_or_else(|| unreachable!());
        let (grandparent, through) = tree.parent(parent).unwrap_or_else(|| unreachable!());
        let arrived = &self.related_entries[grandparent as usize][through];
        let arrived = arrived.as_ref().unwrap_or_else(|| unreachable!());
        let selection = tree.selection(tree_position);
        let grandparent_rows = &self.position_rows[grandparent as usize];
        let grandparent_sources = self.entry_sources[grandparent as usize].indices();
        let selected = |entry: u32| {
            let row = grandparent_sources.at(entry) as usize;
            selection.admits(grandparent_rows.concrete(row).entity)
        };
        let reached: Vec<Option<u32>> = (0..arrived.sources())
            .flat_map(|entry| arrived.many(entry).map(move |_| entry))
            .map(|entry| selected(entry).then_some(entry))
            .collect();
        let starts = std::iter::once(0)
            .chain(reached.iter().scan(0, |held, entry| {
                *held += u32::from(entry.is_some());
                Some(*held)
            }))
            .collect();
        (
            EntrySources::GrandparentEntries(IndexList::At(
                reached.into_iter().flatten().collect(),
            )),
            RelatedEntries(starts),
        )
    }

    /// The graph the read fetched, each tree position's entries located in
    /// its concrete's arena, refused where one root reaches unequal
    /// observations of one logical row; `has_next` says whether a root
    /// follows its page, `after_page` what a stream does after it, and
    /// `classified_roots` which of its roots no object stands for.
    fn finish(
        self,
        has_next: bool,
        after_page: StreamAfterPage<Continuation>,
        classified_roots: Box<[ClassifiedRoot]>,
    ) -> Result<FetchedGraph, Error> {
        let mut invalid: Vec<(u32, Vec<StoredDataIssue>)> = Vec::new();
        for (root, issue) in self.invalidated {
            match invalid.iter_mut().find(|(entry, _)| *entry == root) {
                Some((_, issues)) => issues.push(issue),
                None => invalid.push((root, vec![issue])),
            }
        }
        let mut classified_roots = classified_roots.into_vec();
        classified_roots.extend(invalid.iter().map(|(root, issues)| ClassifiedRoot {
            ordinal: read_index(self.position_rows[0].located(*root as usize).0),
            issues: issues.clone().into(),
        }));
        classified_roots.sort_by_key(|root| root.ordinal);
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
        if !invalid.is_empty() {
            let kept: Vec<bool> = (0..position_entries[0].len())
                .map(|entry| invalid.iter().all(|(root, _)| *root != entry))
                .collect();
            prune(&mut position_entries, tree, 0, &kept);
        }
        let graph = FetchedGraph {
            model: self.model.clone(),
            includes: Arc::clone(self.plan.includes()),
            position_rows: self.position_rows,
            concrete_rows,
            position_entries,
            classified_roots: classified_roots.into(),
            has_next,
            after_page,
        };
        graph.refuse_conflicts(&conflicts)?;
        Ok(graph)
    }
}

/// `entries` with only the entries of `tree_position` that `kept` says,
/// and below them only the entries they reach: a root whose stored data
/// is classified takes no part in the graph its read publishes.
fn prune(
    entries: &mut [TreePositionEntries],
    tree: &IncludeTree,
    tree_position: u32,
    kept: &[bool],
) {
    for (index, included) in tree.included(tree_position).enumerate() {
        let related = &entries[tree_position as usize].related_entries[index];
        let mut reached = vec![false; entries[included.tree_position as usize].len() as usize];
        let mut starts = vec![0];
        for (entry, _) in kept.iter().enumerate().filter(|(_, kept)| **kept) {
            let targets = related.many(read_index(entry));
            for target in targets.clone() {
                reached[target as usize] = true;
            }
            starts.push(starts[starts.len() - 1] + read_index(targets.len()));
        }
        entries[tree_position as usize].related_entries[index] = RelatedEntries(starts.into());
        prune(entries, tree, included.tree_position, &reached);
    }
    let picked = IndexList::At(
        kept.iter()
            .enumerate()
            .filter(|(_, kept)| **kept)
            .map(|(entry, _)| read_index(entry))
            .collect(),
    );
    let entries = &mut entries[tree_position as usize];
    entries.object_locations = entries.object_locations.picked(&picked);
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
    (model, target): (&DomainModel, MemberPosition),
    to_many: bool,
) -> Result<(IndexList, RelatedEntries), Error> {
    let mut children: HashMap<KeyValue, Vec<u32>> = HashMap::new();
    for row in 0..rows.len() {
        let key = rows.value(model, row, target)?;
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

/// One logical row the read observed with unequal stored values: its key,
/// and the object each unequal observation of it is decoded to.
struct FetchedRowConflict {
    key: ObjectKey,
    objects: Vec<ObjectLocation>,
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

/// One concrete's rows while they are grouped: every row of one tree
/// position, or the rows listed.
struct PendingArena {
    entity: EntityId,
    whole_position: Option<u32>,
    listed: Vec<RowLocation>,
}

/// The rows `position_rows` holds, a tree position each of `plan`'s,
/// grouped by concrete entity. A family one tree position fetches, every
/// row of one concrete, groups as that position's rows; the rows of any
/// other family are filed under each row's own concrete. Where several tree
/// positions fetch a family, its rows are its logical rows, keyed as its
/// root's key members are: equal stored values of one concrete are one
/// object, every unequal observation of one row is an object of its own
/// concrete, and each such row is a possible conflict.
fn group_by_concrete(
    model: &DomainModel,
    plan: &ReadPlan,
    position_rows: &[TreePositionRows],
) -> Result<GroupedRows, Error> {
    let tree = plan.includes();
    let mut families: Vec<(EntityId, Vec<u32>)> = Vec::new();
    for tree_position in (0..tree.len()).filter(|&position| plan.fetch(position).is_some()) {
        let family = model
            .entity_by_id(tree.entity(tree_position))
            .family_root()
            .id();
        match families.iter_mut().find(|(root, _)| *root == family) {
            Some((_, positions)) => positions.push(tree_position),
            None => families.push((family, vec![tree_position])),
        }
    }
    let mut position_locations: Vec<Option<ObjectLocations>> =
        position_rows.iter().map(|_| None).collect();
    let mut arenas: Vec<PendingArena> = Vec::new();
    let mut conflicts = Vec::new();
    for (family, positions) in families {
        let single = |tree_position: u32| {
            position_rows[tree_position as usize]
                .single_concrete(model.entity_by_id(tree.entity(tree_position)))
        };
        if let [tree_position] = positions[..]
            && let Some(entity) = single(tree_position)
        {
            position_locations[tree_position as usize] = Some(ObjectLocations::SingleConcrete {
                arena: read_index(arenas.len()),
                objects: IndexList::First(read_index(position_rows[tree_position as usize].len())),
            });
            arenas.push(PendingArena {
                entity,
                whole_position: Some(tree_position),
                listed: Vec::new(),
            });
            continue;
        }
        let root = model.entity_by_id(family);
        let keyed_rows = positions.len() > 1;
        let mut keyed: HashMap<ObjectKey, Vec<ObjectLocation>> = HashMap::new();
        for tree_position in positions {
            let rows = &position_rows[tree_position as usize];
            let declared = single(tree_position).map(|concrete| arena_of(&mut arenas, concrete));
            let mut locations = Vec::with_capacity(rows.len());
            for row in 0..rows.len() {
                let fetched = RowLocation {
                    tree_position,
                    row: read_index(row),
                };
                let observed = if keyed_rows {
                    let key = ObjectKey::read(root, |member| rows.value(model, row, member))?;
                    Some(keyed.entry(key).or_default())
                } else {
                    None
                };
                locations.push(filed(model, position_rows, &mut arenas, observed, fetched)?);
            }
            position_locations[tree_position as usize] =
                Some(ObjectLocations::of(locations, declared));
        }
        conflicts.extend(
            keyed
                .into_iter()
                .filter(|(_, objects)| objects.len() > 1)
                .map(|(key, objects)| FetchedRowConflict { key, objects }),
        );
    }
    conflicts.sort_by_key(|conflict| ordinal(conflict.objects[0]));
    let concrete_rows = arenas
        .into_iter()
        .map(|arena| ConcreteRows {
            entity: arena.entity,
            rows: arena.whole_position.map_or_else(
                || RowLocations::Deduplicated(arena.listed.into()),
                RowLocations::WholePosition,
            ),
        })
        .collect();
    Ok(GroupedRows {
        concrete_rows,
        position_locations,
        conflicts,
    })
}

/// Where the row at `fetched` is as an object: an object of its concrete
/// whose row holds its stored values among `observed`, the objects its
/// logical row was decoded to so far, where the read compares its rows, or
/// else a new object of its concrete, which joins `observed`.
fn filed(
    model: &DomainModel,
    position_rows: &[TreePositionRows],
    arenas: &mut Vec<PendingArena>,
    observed: Option<&mut Vec<ObjectLocation>>,
    fetched: RowLocation,
) -> Result<ObjectLocation, Error> {
    let concrete = position_rows[fetched.tree_position as usize].concrete(fetched.row as usize);
    let arena = arena_of(arenas, concrete.entity);
    let held = observed.as_deref().map_or(Ok(None), |observed| {
        equal(model, position_rows, (arenas, observed), (arena, fetched))
    })?;
    if let Some(held) = held {
        return Ok(held);
    }
    let listed = &mut arenas[arena as usize].listed;
    listed.push(fetched);
    let location = ObjectLocation {
        arena,
        object: read_index(listed.len() - 1),
    };
    if let Some(observed) = observed {
        observed.push(location);
    }
    Ok(location)
}

/// The arena of `concrete` among `arenas` that lists its rows, added where
/// the read has listed none yet.
fn arena_of(arenas: &mut Vec<PendingArena>, concrete: EntityId) -> u32 {
    let found = arenas
        .iter()
        .position(|arena| arena.entity == concrete && arena.whole_position.is_none());
    read_index(found.unwrap_or_else(|| {
        arenas.push(PendingArena {
            entity: concrete,
            whole_position: None,
            listed: Vec::new(),
        });
        arenas.len() - 1
    }))
}

/// The first of `observed`, the objects one logical row was decoded to so
/// far, that is an object of the arena `arena` whose row holds the stored
/// values the row at `fetched` holds.
fn equal(
    model: &DomainModel,
    position_rows: &[TreePositionRows],
    (arenas, observed): (&[PendingArena], &[ObjectLocation]),
    (arena, fetched): (u32, RowLocation),
) -> Result<Option<ObjectLocation>, Error> {
    for &location in observed.iter().filter(|location| location.arena == arena) {
        let held = arenas[arena as usize].listed[location.object as usize];
        if differing(model, position_rows, held, fetched)?.is_empty() {
            return Ok(Some(location));
        }
    }
    Ok(None)
}

/// What two fetched rows of one logical row disagree on: their concrete,
/// as the key that names it, or else each member whose stored values
/// differ, in member order.
fn differing<'m>(
    model: &'m DomainModel,
    position_rows: &[TreePositionRows],
    left: RowLocation,
    right: RowLocation,
) -> Result<Vec<&'m str>, Error> {
    let rows = |location: RowLocation| &position_rows[location.tree_position as usize];
    let concrete = |location: RowLocation| rows(location).concrete(location.row as usize).entity;
    let entity = model.entity_by_id(concrete(left));
    let unlike = (concrete(left) != concrete(right)).then_some(WIRE_TYPE_KEY);
    let compared = unlike.map_or(entity.attributes().count(), |_| 0);
    let value =
        |location: RowLocation, member| rows(location).value(model, location.row as usize, member);
    unlike
        .into_iter()
        .map(Ok)
        .chain((0..compared).map(MemberPosition::new).filter_map(|member| {
            match (value(left, member), value(right, member)) {
                (Ok(left), Ok(right)) => (left != right).then(|| Ok(entity.member(member).name())),
                (Err(error), _) | (_, Err(error)) => Some(Err(error)),
            }
        }))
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
                conflict
                    .objects
                    .iter()
                    .map(move |&location| (location, index))
            })
            .collect();
        for root in 0..self.position_entries[0].len() {
            let mut reached: Vec<Vec<ObjectLocation>> =
                conflicts.iter().map(|_| Vec::new()).collect();
            let mut pending = vec![(0, root)];
            while let Some((tree_position, entry)) = pending.pop() {
                let entries = &self.position_entries[tree_position as usize];
                let location = entries.location(entry);
                if let Some(&index) = grouped.get(&location) {
                    reached[index].push(location);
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
                    objects.sort_unstable_by_key(|object| ordinal(*object));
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
    /// to the objects `objects`, naming its family and key, what the two of
    /// them first in stored-value order disagree on and where each was
    /// fetched, and none of their values. Which two it names is independent
    /// of the order rows arrive in and of the order Include Paths are
    /// stated in.
    fn conflict(
        &self,
        conflict: &FetchedRowConflict,
        objects: &[ObjectLocation],
    ) -> Result<Error, Error> {
        let mut ordered = Vec::with_capacity(objects.len());
        for location in objects {
            let concrete_rows = &self.concrete_rows[location.arena as usize];
            let entity = self.model.entity_by_id(concrete_rows.entity);
            let fetched = concrete_rows.at(location.object);
            let rows = &self.position_rows[fetched.tree_position as usize];
            let stored = (0..entity.attributes().count())
                .map(|member| {
                    rows.value(
                        &self.model,
                        fetched.row as usize,
                        MemberPosition::new(member),
                    )
                })
                .collect::<Result<Vec<_>, _>>();
            ordered.push((
                format!("{} {:?}", entity.identity(), stored?),
                fetched.tree_position,
                fetched.row,
            ));
        }
        ordered.sort_unstable();
        let [left, right] = [&ordered[0], &ordered[1]].map(|(_, tree_position, row)| RowLocation {
            tree_position: *tree_position,
            row: *row,
        });
        let members = differing(&self.model, &self.position_rows, left, right)?.join(", ");
        let family = self
            .model
            .entity_by_id(self.concrete_rows[objects[0].arena as usize].entity)
            .family_root();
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
                family.identity(),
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

/// Where `location` falls in arena order, then object order.
fn ordinal(location: ObjectLocation) -> (u32, u32) {
    (location.arena, location.object)
}
