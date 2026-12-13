//! Read delivery: a planned read run on a connection, one depth of its
//! fetches at a time, each fetch locking where its entity's strategy under
//! the read's concurrency preference says, its cells read back as each
//! member's declared type, its rows grouped by concrete entity before they
//! are decoded, and each fetch's entries merged into its tree position's
//! by object and by the fetches that delivered it along one path, attached
//! to the entries of the position they relate to.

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
use crate::port::{Bind, CellError, PortConnection, PortError, ResultSet, ResultSetRow, Statement};
use crate::read_planning::{Continuation, IncludeTree, ReadPlan};
use crate::sql::{
    MappedConcrete, ReadInputs, ReadLock, StatementCache, StatementShape, StatementTemplate,
    Window, binds,
};
use crate::value::{EntityRow, KeyValue, ObjectKey, Value};
use crate::value_types::ConversionError;

/// What a read fetched: each fetch's rows, those rows grouped by the
/// concrete entity whose objects they decode to, and the entries of each
/// tree position.
pub struct FetchedGraph {
    model: DomainModel,
    includes: Arc<IncludeTree>,
    /// Each fetch's rows, by fetch.
    fetch_rows: Vec<FetchRows>,
    /// One group per concrete entity the read reached, in the order it
    /// first reached it: the arena at an index is decoded from the group
    /// at that index.
    concrete_rows: Vec<ConcreteRows>,
    /// Each tree position's entries, by tree position.
    position_entries: Vec<TreePositionEntries>,
    /// Each root the read kept whose own row's family tag classifies it, in
    /// result order. The root position has no entry for one.
    classified_roots: Box<[ClassifiedRoot]>,
    /// Each entry of the root position reaching an included row whose
    /// family tag classifies that row, in entry order, and what each such
    /// row was found to be.
    tagged_entries: Vec<(u32, Vec<StoredDataIssue>)>,
    /// The first entry of the root position, in result order, that reaches
    /// unequal observations of one logical row, and the refusal naming them.
    first_conflict: Option<(u32, Error)>,
    /// Whether a root follows the page the read delivered.
    has_next: bool,
    after_page: StreamAfterPage<Continuation>,
}

/// What a read's roots come to: each root its stored data classifies, in
/// result order, and the failure of the first root that fails otherwise,
/// by reaching unequal observations of one logical row or an object that
/// failed to decode for another reason, with only the roots before it
/// classified.
#[derive(Debug)]
pub struct RootOutcomes {
    pub classified: Box<[ClassifiedRoot]>,
    pub failure: Option<Error>,
}

/// What a stream does after one of its pages.
#[derive(Debug)]
pub enum StreamAfterPage<Next> {
    /// Nothing follows: the stream is exhausted, or the read is no stream
    /// page.
    Exhausted,
    /// The next page follows, from where this one ended.
    Continues(Next),
    /// The error the stream reports once, after the roots before the root
    /// it stops at.
    Fails(Error),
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

/// The rows one fetch returned that the read keeps and classified as a
/// concrete's: the statement's template and result set, and each such
/// row's place in it and concrete; none where the fetch ran no statement,
/// as one at a back reference never does and one whose parent entries hold
/// no key to look up does not. A kept row its family tag classifies is no
/// row of the fetch: it is decoded, grouped and followed nowhere.
struct FetchRows(Option<FetchedStatement>);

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

impl FetchRows {
    /// The first `kept` rows of `answer`, each filed under the concrete its
    /// variant cell names, and the classification of each whose tag names
    /// no concrete the read selects or cannot be read, by its index among
    /// the `kept`. No row past them is classified, decoded, published or
    /// followed below.
    fn answered(model: &DomainModel, answer: Answer, kept: usize) -> (Self, Vec<ClassifiedRoot>) {
        let Answer { template, rows } = answer;
        let kept = kept.min(rows.len());
        let (kept, classified) = match template.variant_cell() {
            None => (KeptRows::First(kept), Vec::new()),
            Some(cell) => {
                let mut tagged = Vec::with_capacity(kept);
                let mut classified = Vec::new();
                for row in 0..kept {
                    let tag = rows.row(row).value(cell, NeutralType::String).ok();
                    match tag
                        .as_ref()
                        .and_then(|tag| template.concrete_named(model, tag))
                    {
                        Some(concrete) => tagged.push((read_index(row), read_index(concrete))),
                        None => classified.push(ClassifiedRoot {
                            ordinal: read_index(row),
                            issues: Arc::new([StoredDataIssue::family_tag_unknown(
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
        (Self(Some(statement)), classified)
    }

    /// Every row of `answer`, an included position's fetch, and the
    /// classification of each whose tag names no concrete it selects, by
    /// its index in the result set.
    fn whole(model: &DomainModel, answer: Answer) -> (Self, Vec<ClassifiedRoot>) {
        let kept = answer.len();
        Self::answered(model, answer, kept)
    }

    /// The value of `member`, which the fetch's tree position's entity
    /// declares, in the fetched row at `fetched`, whichever concrete it is,
    /// as the provider read it.
    fn fetched_value(
        &self,
        model: &DomainModel,
        fetched: usize,
        member: MemberPosition,
    ) -> Result<Value, CellError> {
        let statement = self.statement();
        let concrete = &statement.template.concretes()[0];
        MemberCells {
            row: statement.rows.row(fetched),
            entity: model.entity_by_id(concrete.entity),
            cells: &concrete.member_cells,
        }
        .stored(member)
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

    /// The concrete every row is, where the fetch's statement names one or
    /// ran none: then `position_entity`, the entity its tree position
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
    /// declares it and validated no further. A member the fetch's tree
    /// position's entity declares has the same position in every concrete
    /// at or below it.
    fn stored(
        &self,
        model: &DomainModel,
        row: usize,
        member: MemberPosition,
    ) -> Result<Value, CellError> {
        self.members(model, row).stored(member)
    }
}

/// A root a read kept whose stored data contradicts the model, which no
/// object stands for: its index among the roots the read kept, and what
/// its stored data was found to be.
#[derive(Debug, Clone)]
pub struct ClassifiedRoot {
    pub ordinal: u32,
    pub issues: Arc<[StoredDataIssue]>,
}

/// One diagnosis of stored data that contradicts the model: its code, the
/// entity it is reported at, the field and object it is about where it has
/// them, and the stored value it rejected where the provider could read one.
/// The rejected value is reached only by asking for it, and `Debug` and
/// `Display` leave it out.
#[derive(Clone, PartialEq)]
pub struct StoredDataIssue {
    code: StoredDataIssueCode,
    entity: EntityIdentity,
    field: Option<Arc<str>>,
    key: Option<Arc<[Value]>>,
    rejected: Option<Value>,
}

/// Each of core's stored-data issue codes a Rust read reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoredDataIssueCode {
    AttributeNull,
    LeafUndecodable,
    FamilyTagUnknown,
    PrimaryKeyNull,
    PrimaryKeyUndecodable,
}

impl StoredDataIssueCode {
    fn as_str(self) -> &'static str {
        match self {
            Self::AttributeNull => "stored-data-attribute-null",
            Self::LeafUndecodable => "stored-data-leaf-undecodable",
            Self::FamilyTagUnknown => "stored-data-family-tag-unknown",
            Self::PrimaryKeyNull => "stored-data-primary-key-null",
            Self::PrimaryKeyUndecodable => "stored-data-primary-key-undecodable",
        }
    }

    /// What the stored row was found to hold, spelling no stored value.
    fn found(self) -> &'static str {
        match self {
            Self::AttributeNull => "holds a null, which it does not admit",
            Self::LeafUndecodable => "holds a value outside its declared type",
            Self::FamilyTagUnknown => "holds a tag that names no concrete subtype the read selects",
            Self::PrimaryKeyNull => "holds a null, which a primary key does not admit",
            Self::PrimaryKeyUndecodable => "holds a primary key outside its declared type",
        }
    }
}

impl StoredDataIssue {
    /// The issue of a row of `template`'s statement whose tag, `tag`, names
    /// no concrete the read selects, reported at its family's root; none
    /// where the provider could not read the tag.
    fn family_tag_unknown(
        model: &DomainModel,
        template: &StatementTemplate,
        tag: Option<Value>,
    ) -> Self {
        let family = model
            .entity_by_id(template.concretes()[0].entity)
            .family_root();
        Self {
            code: StoredDataIssueCode::FamilyTagUnknown,
            entity: family.identity().clone(),
            field: None,
            key: None,
            rejected: tag,
        }
    }

    /// The issue's code, one of core's stored-data issue codes.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code.as_str()
    }

    /// The entity the issue is reported at: the affected object's concrete,
    /// or for a family tag its family's root.
    #[must_use]
    pub fn entity(&self) -> &EntityIdentity {
        &self.entity
    }

    /// The field whose stored value the issue is about; none for a family
    /// tag.
    #[must_use]
    pub fn field(&self) -> Option<&str> {
        self.field.as_deref()
    }

    /// The key values of the object the issue is about, in key order: an
    /// included object where a relationship reached it from the root. None
    /// for a family tag, or where the object's key is what the issue is
    /// about.
    #[must_use]
    pub fn key(&self) -> Option<&[Value]> {
        self.key.as_deref()
    }

    /// The stored value the issue rejected, which is diagnosis only; none
    /// where the provider could not read the cell as its declared type.
    #[must_use]
    pub fn rejected_value(&self) -> Option<&Value> {
        self.rejected.as_ref()
    }

    /// The [`ErrorKind::InvalidData`] error a read refusing the issue's
    /// object fails with, coded as the issue is.
    fn refusal(&self) -> Error {
        Error::new(ErrorKind::InvalidData, self.code(), self.to_string())
    }
}

/// What the issue found, spelling no stored value.
impl std::fmt::Display for StoredDataIssue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let found = self.code.found();
        match (&self.field, &self.key) {
            (None, _) => write!(formatter, "a row of the {} family {found}", self.entity),
            (Some(field), Some(key)) => write!(
                formatter,
                "{} {:?}: the field {field} {found}",
                self.entity, key
            ),
            (Some(field), None) => write!(
                formatter,
                "a row of {}: the field {field} {found}",
                self.entity
            ),
        }
    }
}

impl std::fmt::Debug for StoredDataIssue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredDataIssue")
            .field("code", &self.code.as_str())
            .field("entity", &self.entity)
            .field("field", &self.field)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// Why a stored cell is no value of the field reading it: a null where
/// the field is not nullable, a float that is not finite, or a cell the
/// provider could not read as the field's declared type.
enum InvalidCell {
    Null,
    NotFinite(Value),
    Unreadable(CellError),
}

impl InvalidCell {
    /// The stored value the cell was found to hold, where one was read.
    fn rejected(&self) -> Option<Value> {
        match self {
            Self::Null => Some(Value::Null),
            Self::NotFinite(value) => Some(value.clone()),
            Self::Unreadable(_) => None,
        }
    }
}

/// Where a fetched row is before it is decoded: the fetch that returned
/// it, and its index among that fetch's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowLocation {
    fetch: u32,
    row: u32,
}

/// The rows of one concrete entity a read fetched, each logical row once:
/// the rows its arena's objects are decoded from, in object order.
struct ConcreteRows {
    entity: EntityId,
    rows: RowLocations,
}

enum RowLocations {
    /// Every row the fetch at this index returned, in fetched order: the
    /// rows of a concrete one fetch alone reads.
    WholeFetch(u32),
    /// One location of each logical row, or of each unequal observation of
    /// one, in the order the fetches returned them.
    Deduplicated(Box<[RowLocation]>),
}

impl ConcreteRows {
    fn len(&self, fetch_rows: &[FetchRows]) -> usize {
        match &self.rows {
            RowLocations::WholeFetch(fetch) => fetch_rows[*fetch as usize].len(),
            RowLocations::Deduplicated(rows) => rows.len(),
        }
    }

    /// Where the row the object at `object` is decoded from was fetched.
    fn at(&self, object: u32) -> RowLocation {
        match &self.rows {
            RowLocations::WholeFetch(fetch) => RowLocation {
                fetch: *fetch,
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
        (0..concrete_rows.len(&graph.fetch_rows)).map(move |object| {
            let RowLocation { fetch, row } = concrete_rows.at(read_index(object));
            graph.fetch_rows[fetch as usize].members(&graph.model, row as usize)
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
    /// it is exhausted, or it fails with the error it stopped at. A read
    /// that is no stream page is followed by nothing.
    #[must_use]
    pub fn after_page(&self, plan: ReadPlan) -> StreamAfterPage<ReadPlan> {
        match &self.after_page {
            StreamAfterPage::Exhausted => StreamAfterPage::Exhausted,
            StreamAfterPage::Continues(continuation) => {
                StreamAfterPage::Continues(plan.continued(continuation.clone()))
            }
            StreamAfterPage::Fails(failure) => StreamAfterPage::Fails(failure.clone()),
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
/// object is held once in its concrete's arena, and a tree position has one
/// entry for it for each set of its fetches that delivered it along one
/// path, however many entries of its parent reach it so.
#[derive(Debug)]
pub struct TreePositionEntries {
    object_locations: ObjectLocations,
    /// The related entries of each relationship the position includes, in
    /// the order the include tree lists them.
    related_entries: Box<[RelatedEntries]>,
}

/// Where each entry of a tree position or a fetch has its object.
#[derive(Debug, Clone)]
enum ObjectLocations {
    /// Every entry's object is in one concrete's arena, at these indices.
    SingleConcrete { arena: u32, objects: IndexList },
    /// The entries' objects are in several concretes' arenas, each where
    /// its location says.
    ManyConcretes(Box<[ObjectLocation]>),
}

impl ObjectLocations {
    /// The compact form of `locations`, each entry's in order, where they
    /// share one arena: `arena`, for a position or fetch of no entries.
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
    /// The position holding only the entries `kept` names, in its order,
    /// each reaching what it reached.
    fn picked(&self, kept: &[u32]) -> Self {
        Self {
            object_locations: self.object_locations.picked(&IndexList::At(kept.into())),
            related_entries: self
                .related_entries
                .iter()
                .map(|related| related.picked(kept))
                .collect(),
        }
    }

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
/// reaches, and whether the relationship is loaded at each: whether some
/// fetch of the child position read keys from it.
#[derive(Debug)]
pub struct RelatedEntries {
    /// Where each source entry's targets start among `targets`, and where
    /// the last ends.
    starts: Box<[u32]>,
    targets: Box<[u32]>,
    loaded: Box<[bool]>,
}

impl RelatedEntries {
    /// The related entries of only the source entries `kept` names, in its
    /// order.
    fn picked(&self, kept: &[u32]) -> Self {
        let targets: Box<[u32]> = kept
            .iter()
            .flat_map(|&entry| self.many(entry).iter().copied())
            .collect();
        let starts = std::iter::once(0)
            .chain(kept.iter().scan(0, |held, &entry| {
                *held += read_index(self.many(entry).len());
                Some(*held)
            }))
            .collect();
        Self {
            starts,
            targets,
            loaded: kept.iter().map(|&entry| self.loaded(entry)).collect(),
        }
    }

    /// Whether the relationship is loaded at the entry at `entry`: a
    /// relationship no fetch read for it is unloaded there, whatever it
    /// reaches from other entries.
    #[must_use]
    pub fn loaded(&self, entry: u32) -> bool {
        self.loaded[entry as usize]
    }

    /// The entry of the child position that the entry at `entry` reaches
    /// through a to-one relationship; none where it reaches none.
    #[must_use]
    pub fn one(&self, entry: u32) -> Option<u32> {
        self.many(entry).first().copied()
    }

    /// The entries of the child position that the entry at `entry`
    /// reaches, in the relationship's declared order.
    #[must_use]
    pub fn many(&self, entry: u32) -> &[u32] {
        let span = self.span(entry);
        &self.targets[span.start as usize..span.end as usize]
    }

    /// Where the targets of the entry at `entry` are among every source
    /// entry's, each of which [`target`](Self::target) answers.
    #[must_use]
    pub fn span(&self, entry: u32) -> Range<u32> {
        self.starts[entry as usize]..self.starts[entry as usize + 1]
    }

    /// The entry of the child position at `index` among every source
    /// entry's targets.
    #[must_use]
    pub fn target(&self, index: u32) -> u32 {
        self.targets[index as usize]
    }
}

/// The entries of one fetch that each entry of its parent fetch reaches.
/// The fetch holds each parent entry's targets together, so this is where
/// each parent entry's run of targets starts, and where the last ends.
#[derive(Debug)]
struct EntryRuns(Box<[u32]>);

impl EntryRuns {
    fn many(&self, entry: u32) -> Range<u32> {
        self.0[entry as usize]..self.0[entry as usize + 1]
    }

    /// How many entries of the parent fetch these start from.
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
    /// An [`ErrorKind::InvalidData`] error coded as the stored-data issue
    /// the stored value raises: a null in a member that is not nullable, a
    /// float that is not finite, or a cell the provider cannot read as the
    /// member's declared type.
    pub fn value(&self, member: MemberPosition) -> Result<Value, Error> {
        self.validated(member).map_err(|invalid| {
            let refusal = self.issue(member, &invalid).refusal();
            match invalid {
                InvalidCell::Unreadable(cell) => refusal.caused_by(cell),
                InvalidCell::Null | InvalidCell::NotFinite(_) => refusal,
            }
        })
    }

    /// The row with every member present.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::InvalidData`] error coded as the stored-data issue
    /// the first stored value its member does not admit raises.
    pub fn entity_row(self) -> Result<EntityRow, Error> {
        (0..self.cells.len())
            .map(|member| self.value(MemberPosition::new(member)).map(Some))
            .collect()
    }

    /// The value of `member`, decoded by `decode`, which answers the
    /// conversion's failure for a value its type cannot hold. The provider
    /// reads each cell as its member's declared type, which the field's
    /// type declares, so `decode` meets no value of another type.
    ///
    /// # Errors
    ///
    /// The error [`value`](Self::value) gives for a stored value the member
    /// does not admit, and an [`ErrorKind::Usage`] error when `decode`'s
    /// type cannot hold the member's value.
    pub fn decoded<T>(
        &self,
        member: MemberPosition,
        decode: impl FnOnce(Value) -> Result<T, ConversionError>,
    ) -> Result<T, Error> {
        decode(self.value(member)?).map_err(|failure| {
            let name = self.entity.member(member).name();
            Error::new(
                ErrorKind::Usage,
                "field-value-out-of-range",
                format!("the member {name} holds a value its field's type cannot hold: {failure}"),
            )
        })
    }

    /// The value of `member` as the provider read it as its declared type,
    /// validated no further: what a fetch joins, keys and compares rows by,
    /// which leaves validating the member to the decoding of its object.
    fn stored(&self, member: MemberPosition) -> Result<Value, CellError> {
        let neutral_type = self.entity.member(member).neutral_type();
        self.row.value(self.cells[member.index()], neutral_type)
    }

    /// The value of `member`, where it is one of the member's declared
    /// type: the stored value's type is the column's to keep, and a null or
    /// a float that is not finite is all a column of that type can hold
    /// that the member does not admit.
    fn validated(&self, member: MemberPosition) -> Result<Value, InvalidCell> {
        match self.stored(member).map_err(InvalidCell::Unreadable)? {
            Value::Null if self.entity.member(member).nullable() => Ok(Value::Null),
            Value::Null => Err(InvalidCell::Null),
            float @ (Value::Float32(_) | Value::Float64(_)) => float
                .clone()
                .admitted()
                .ok_or(InvalidCell::NotFinite(float)),
            value => Ok(value),
        }
    }

    /// The issue each member's stored value raises where the member does
    /// not admit it, in member order.
    fn stored_data_issues(&self) -> Vec<StoredDataIssue> {
        (0..self.cells.len())
            .map(MemberPosition::new)
            .filter_map(|member| {
                let invalid = self.validated(member).err()?;
                Some(self.issue(member, &invalid))
            })
            .collect()
    }

    /// The issue of `member`, whose stored value `invalid` says the member
    /// does not admit.
    fn issue(&self, member: MemberPosition, invalid: &InvalidCell) -> StoredDataIssue {
        let attribute = self.entity.member(member);
        let code = match (invalid, attribute.is_primary_key()) {
            (InvalidCell::Null, false) => StoredDataIssueCode::AttributeNull,
            (InvalidCell::Null, true) => StoredDataIssueCode::PrimaryKeyNull,
            (_, false) => StoredDataIssueCode::LeafUndecodable,
            (_, true) => StoredDataIssueCode::PrimaryKeyUndecodable,
        };
        StoredDataIssue {
            code,
            entity: self.entity.identity().clone(),
            field: Some(Arc::from(attribute.name())),
            key: self.key(),
            rejected: invalid.rejected(),
        }
    }

    /// The row's key values in key order, where each is one a key holds:
    /// none where the provider cannot read one or a null stands in one.
    fn key(&self) -> Option<Arc<[Value]>> {
        self.entity
            .key_members()
            .map(|member| {
                self.stored(member)
                    .ok()
                    .filter(|value| *value != Value::Null)
            })
            .collect()
    }

    /// Whether the provider reads every member's stored value, so that the
    /// row compares with another observation of its logical row.
    fn readable(&self) -> bool {
        (0..self.cells.len()).all(|member| self.stored(MemberPosition::new(member)).is_ok())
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

/// An index among a read's rows, objects, entries, fetches or tree
/// positions, each counted below what a snapshot holds.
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

/// What a fetch's entries are while its read runs, before the rows are
/// grouped and each object's location is known.
enum EntrySources {
    /// Each entry is the row at this index of the fetch's own statement.
    FetchedRows(IndexList),
    /// A back reference, which reads nothing: each entry is the entry at
    /// this index of its parent fetch's parent.
    GrandparentEntries(IndexList),
}

impl EntrySources {
    /// The indices the entries are, into the fetch's own statement or into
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
/// carries, is Locking: the root's fetch, then the included fetches one
/// depth at a time, the fetches of one depth polled together. An included
/// fetch issues one statement over the distinct values its parent fetch's
/// entries join on, and none where they join on none; one at a back
/// reference issues none. A page drops its lookahead root before any fetch
/// below the root's, and a page the query's cap leaves empty issues no
/// statement. A stream page also drops every root from the first two its
/// coordinates tie, and keeps where the next page resumes.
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
            streamed(model, plan, answer, preceding)
        }
        _ => (plan.kept(returned), StreamAfterPage::Exhausted),
    };
    let (root, classified_roots) = match answer {
        Some(answer) => FetchRows::answered(model, answer, kept),
        None => (FetchRows(None), Vec::new()),
    };
    let has_next = kept < returned;
    let root_entries = read_index(root.len());
    let mut builder = FetchedGraphBuilder {
        model,
        plan,
        entry_sources: vec![EntrySources::FetchedRows(IndexList::First(root_entries))],
        fetch_rows: vec![root],
        arrivals: vec![None],
        roots: vec![(0..root_entries).collect()],
        invalidated: Vec::new(),
    };
    for depth in plan.fetch_depths() {
        builder.fetch_depth(&mut reading, depth).await?;
    }
    builder.finish(has_next, after_page, classified_roots.into())
}

/// How many of the roots a stream page's statement returned, `root`, the
/// page keeps, and what follows them, `preceding` roots having been
/// delivered before it. Two adjacent roots at one coordinate end the
/// stream: the page keeps the roots before the first of them, and the
/// stream is then refused. The scan reaches the lookahead root, so a tie
/// across a page boundary is found before a seek could pass over it. A
/// kept root whose coordinate the provider cannot read ends the stream
/// too, after the roots before it, unless a tie ends it first; a lookahead
/// root's is read again as the next page's first root.
fn streamed(
    model: &DomainModel,
    plan: &ReadPlan,
    root: &Answer,
    preceding: u64,
) -> (usize, StreamAfterPage<Continuation>) {
    let ordered: Vec<AttributeMetadata<'_>> = plan
        .root_fetch()
        .sort_keys
        .iter()
        .map(|key| model.entity_by_id(key.entity).member(key.member))
        .collect();
    let mut coordinates = Vec::with_capacity(root.len());
    let mut unreadable = None;
    for row in 0..root.len() {
        match root.coordinate(&ordered, row) {
            Ok(coordinate) => coordinates.push(coordinate),
            Err(failure) => {
                unreadable = Some(failure);
                break;
            }
        }
    }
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
        return (kept, StreamAfterPage::Fails(refusal));
    }
    let kept = plan.kept(root.len());
    if let Some(unreadable) = unreadable.filter(|_| coordinates.len() < kept) {
        return (coordinates.len(), StreamAfterPage::Fails(unreadable));
    }
    let next = if kept < root.len() {
        StreamAfterPage::Continues(Continuation {
            delivered: delivered(kept),
            coordinate: coordinates[kept - 1].clone(),
        })
    } else {
        StreamAfterPage::Exhausted
    };
    (kept, next)
}

/// A read under way: each fetch's rows and entry sources so far, and the
/// runs of its entries each entry of its parent fetch reaches.
struct FetchedGraphBuilder<'p> {
    model: &'p DomainModel,
    plan: &'p ReadPlan,
    fetch_rows: Vec<FetchRows>,
    entry_sources: Vec<EntrySources>,
    /// By fetch; none for the root's.
    arrivals: Vec<Option<EntryRuns>>,
    /// Each fetch's entries' root entries, by fetch.
    roots: Vec<Vec<u32>>,
    /// Each root entry an included row its family tag classifies is
    /// reached from, and what that row was found to be.
    invalidated: Vec<(u32, StoredDataIssue)>,
}

impl FetchedGraphBuilder<'_> {
    /// Runs and attaches the fetches `depth` spans, whose parents are
    /// attached: their statements polled together, in fetch order.
    async fn fetch_depth(
        &mut self,
        reading: &mut Reading<'_>,
        depth: Range<u32>,
    ) -> Result<(), Error> {
        let tree = self.plan.includes();
        let fetching: Vec<u32> = depth
            .clone()
            .filter(|&fetch| self.plan.fetch(fetch).request.is_some())
            .collect();
        // A fetch of a position selecting no concrete issues no statement.
        let gathered: Vec<_> = fetching.iter().map(|&fetch| self.gather(fetch)).collect();
        let requests = fetching
            .iter()
            .zip(&gathered)
            .filter(|(_, (_, keys))| !keys.is_empty())
            .map(|(&fetch, (_, keys))| {
                let planned = self.plan.fetch(fetch);
                let entity = tree.entity(planned.tree_position);
                let request = planned.request.as_ref().unwrap_or_else(|| unreachable!());
                let shape = StatementShape::fetch(request, Window::Whole, reading.lock(entity));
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
        for fetch in depth {
            let planned = self.plan.fetch(fetch);
            let parent = planned.parent.unwrap_or_else(|| unreachable!());
            let (rows, sources, arrival) = if planned.request.is_some() {
                let navigation = tree.arrived_by(planned.tree_position);
                let navigation = navigation.unwrap_or_else(|| unreachable!());
                let (joined, keys) = gathered.next().unwrap_or_else(|| unreachable!());
                let (rows, classified) = if keys.is_empty() {
                    (FetchRows(None), Vec::new())
                } else {
                    let answer = answers.next().unwrap_or_else(|| unreachable!());
                    FetchRows::whole(self.model, answer)
                };
                self.invalidate(
                    parent,
                    &joined,
                    &rows,
                    navigation.target_member(),
                    classified,
                )?;
                let (picked, arrival) = attached(
                    &joined,
                    &rows,
                    (self.model, navigation.target_member()),
                    navigation.to_many(),
                )?;
                (rows, EntrySources::FetchedRows(picked), arrival)
            } else {
                let (sources, arrival) = self.back_reference(fetch);
                (FetchRows(None), sources, arrival)
            };
            let parent_roots = &self.roots[parent as usize];
            let roots = (0..arrival.sources())
                .flat_map(|entry| {
                    arrival
                        .many(entry)
                        .map(move |_| parent_roots[entry as usize])
                })
                .collect();
            self.roots.push(roots);
            self.arrivals.push(Some(arrival));
            self.fetch_rows.push(rows);
            self.entry_sources.push(sources);
        }
        Ok(())
    }

    /// Charges the issues of each row `rows` classified to every root whose
    /// entry of the parent fetch joins on that row's `target_member`.
    fn invalidate(
        &mut self,
        parent: u32,
        joined: &[Option<KeyValue>],
        rows: &FetchRows,
        target_member: MemberPosition,
        classified: Vec<ClassifiedRoot>,
    ) -> Result<(), Error> {
        for row in classified {
            let key = rows
                .fetched_value(self.model, row.ordinal as usize, target_member)
                .map_err(cell_refusal)?;
            let key = Some(KeyValue(key));
            for (entry, _) in joined.iter().enumerate().filter(|(_, held)| **held == key) {
                let root = self.roots[parent as usize][entry];
                self.invalidated
                    .extend(row.issues.iter().map(|issue| (root, issue.clone())));
            }
        }
        Ok(())
    }

    /// The value each entry of `fetch`'s parent fetch joins on, none where
    /// it holds a null, the provider cannot read it or it is of a concrete
    /// the fetch is not followed from, and the distinct values among them
    /// in first-seen order: none for a position selecting no concrete. An
    /// entry whose join value cannot be read reaches nothing, and decoding
    /// its object classifies it.
    fn gather(&self, fetch: u32) -> (Vec<Option<KeyValue>>, Vec<Value>) {
        let tree = self.plan.includes();
        let planned = self.plan.fetch(fetch);
        let parent = planned.parent.unwrap_or_else(|| unreachable!());
        let dormant = tree.selection(planned.tree_position).concretes.is_empty();
        let navigation = tree.arrived_by(planned.tree_position);
        let navigation = navigation.unwrap_or_else(|| unreachable!());
        let sources = &self.entry_sources[parent as usize];
        debug_assert!(
            matches!(sources, EntrySources::FetchedRows(_)),
            "an Include Path ends at a back reference, so nothing is fetched below one"
        );
        let rows = sources.indices();
        let parent_rows = &self.fetch_rows[parent as usize];
        let joined: Vec<Option<KeyValue>> = rows
            .iter()
            .map(|row| {
                let concrete = parent_rows.concrete(row as usize).entity;
                if dormant || !planned.follows_from(concrete) {
                    return None;
                }
                parent_rows
                    .stored(self.model, row as usize, navigation.source_member())
                    .ok()
                    .filter(|value| *value != Value::Null)
                    .map(KeyValue)
            })
            .collect();
        let mut seen = HashSet::new();
        let keys = joined
            .iter()
            .flatten()
            .filter(|key| seen.insert(*key))
            .map(|key| key.0.clone())
            .collect();
        (joined, keys)
    }

    /// What the entries of `fetch`, at a back reference, are, and the runs
    /// of them its parent fetch's entries reach: for each entry of the
    /// parent fetch, the entry of the parent's own parent that reached it,
    /// where the back reference's view selects that entry's concrete.
    fn back_reference(&self, fetch: u32) -> (EntrySources, EntryRuns) {
        let tree = self.plan.includes();
        let planned = self.plan.fetch(fetch);
        let parent = planned.parent.unwrap_or_else(|| unreachable!());
        let grandparent = self.plan.fetch(parent).parent;
        let grandparent = grandparent.unwrap_or_else(|| unreachable!());
        let arrived = self.arrivals[parent as usize].as_ref();
        let arrived = arrived.unwrap_or_else(|| unreachable!());
        let selection = tree.selection(planned.tree_position);
        let grandparent_rows = &self.fetch_rows[grandparent as usize];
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
            EntryRuns(starts),
        )
    }

    /// The graph the read fetched, each fetch's entries located in its
    /// concrete's arena and merged into its tree position's by object and
    /// by the fetches that delivered it along one path, recording the first
    /// root that reaches unequal observations of one logical row and each
    /// root an included row's family tag classifies; `has_next` says
    /// whether a root follows its page, `after_page` what a stream does
    /// after it, and `classified_roots` which of its roots no entry stands
    /// for.
    fn finish(
        mut self,
        has_next: bool,
        after_page: StreamAfterPage<Continuation>,
        classified_roots: Box<[ClassifiedRoot]>,
    ) -> Result<FetchedGraph, Error> {
        self.invalidated.sort_by_key(|(root, _)| *root);
        let tagged_entries: Vec<(u32, Vec<StoredDataIssue>)> =
            self.invalidated
                .into_iter()
                .fold(Vec::new(), |mut grouped, (root, issue)| {
                    match grouped.last_mut() {
                        Some((held, issues)) if *held == root => issues.push(issue),
                        _ => grouped.push((root, vec![issue])),
                    }
                    grouped
                });
        let GroupedRows {
            concrete_rows,
            fetch_locations,
            conflicts,
        } = group_by_concrete(self.model, self.plan, &self.fetch_rows)?;
        let mut fetch_entries: Vec<FetchEntries> = Vec::with_capacity(self.entry_sources.len());
        for (fetch, (sources, arrival)) in self
            .entry_sources
            .into_iter()
            .zip(self.arrivals)
            .enumerate()
        {
            let object_locations = match sources {
                EntrySources::FetchedRows(rows) => {
                    let located = fetch_locations[fetch].as_ref();
                    located.unwrap_or_else(|| unreachable!()).picked(&rows)
                }
                EntrySources::GrandparentEntries(entries) => {
                    let parent = self.plan.fetch(read_index(fetch)).parent;
                    let grandparent = parent.and_then(|parent| self.plan.fetch(parent).parent);
                    let grandparent = grandparent.unwrap_or_else(|| unreachable!());
                    fetch_entries[grandparent as usize]
                        .object_locations
                        .picked(&entries)
                }
            };
            fetch_entries.push(FetchEntries {
                object_locations,
                arrival,
            });
        }
        let below = below(self.plan);
        let position_entries = merged(self.plan, &below, &concrete_rows, &fetch_entries);
        let mut graph = FetchedGraph {
            model: self.model.clone(),
            includes: Arc::clone(self.plan.includes()),
            fetch_rows: self.fetch_rows,
            concrete_rows,
            position_entries,
            classified_roots,
            tagged_entries,
            first_conflict: None,
            has_next,
            after_page,
        };
        graph.first_conflict = graph.conflicting_root(&conflicts)?;
        Ok(graph)
    }
}

/// What one fetch holds once its rows are located: where each of its
/// entries' objects is, and the runs of them its parent fetch's entries
/// reach; none for the root's.
struct FetchEntries {
    object_locations: ObjectLocations,
    arrival: Option<EntryRuns>,
}

/// The fetches directly below each of `plan`'s, by fetch.
fn below(plan: &ReadPlan) -> Vec<Vec<u32>> {
    let mut below = vec![Vec::new(); plan.fetches().len()];
    for (fetch, planned) in plan.fetches().iter().enumerate() {
        if let Some(parent) = planned.parent {
            below[parent as usize].push(read_index(fetch));
        }
    }
    below
}

/// Each tree position's entries, merged from the entries of its fetches,
/// which `fetches` holds. A position has one entry for each object and set
/// of its fetches that delivered that object along one path, which records
/// the fetch entry of each: the paths an entry stands for differ only where
/// what they show cannot, since what an entry reaches and where it is
/// loaded follow from its object and those fetches alone. An entry reaches
/// every object a fetch below its fetches reached from it, each once, the
/// first fetch's in its order and then each later one's it lacks; and the
/// relationship is loaded at the entry where some such fetch read keys from
/// it.
fn merged(
    plan: &ReadPlan,
    below: &[Vec<u32>],
    concrete_rows: &[ConcreteRows],
    fetches: &[FetchEntries],
) -> Vec<TreePositionEntries> {
    let tree = plan.includes();
    let root = &fetches[0].object_locations;
    let mut object_locations = vec![root.clone()];
    let mut reached_by: Vec<Vec<Box<[FetchEntry]>>> = vec![
        (0..root.len())
            .map(|entry| Box::from([FetchEntry { fetch: 0, entry }]))
            .collect(),
    ];
    let mut related: Vec<Vec<Option<RelatedEntries>>> = (0..tree.len())
        .map(|tree_position| tree.included(tree_position).map(|_| None).collect())
        .collect();
    for tree_position in 1..tree.len() {
        let (parent, included) = tree.parent(tree_position).unwrap_or_else(|| unreachable!());
        let mut merging = MergedPosition::default();
        for sources in &reached_by[parent as usize] {
            let reading: Vec<(u32, u32)> = sources
                .iter()
                .flat_map(
                    |&FetchEntry {
                         fetch: parent_fetch,
                         entry: parent_entry,
                     }| {
                        let parent_entries = &fetches[parent_fetch as usize].object_locations;
                        let concrete = move || {
                            let location = parent_entries.location(parent_entry);
                            concrete_rows[location.arena as usize].entity
                        };
                        below[parent_fetch as usize]
                            .iter()
                            .copied()
                            .filter(move |&fetch| {
                                let planned = plan.fetch(fetch);
                                planned.tree_position == tree_position
                                    && (planned.guard.is_none() || planned.follows_from(concrete()))
                            })
                            .map(move |fetch| (fetch, parent_entry))
                    },
                )
                .collect();
            merging.attach(fetches, &reading);
        }
        let (entries, delivered, merged_related) = merging.finished();
        related[parent as usize][included] = Some(merged_related);
        object_locations.push(ObjectLocations::of(entries, None));
        reached_by.push(delivered);
    }
    object_locations
        .into_iter()
        .zip(related)
        .map(|(object_locations, related)| TreePositionEntries {
            object_locations,
            related_entries: related
                .into_iter()
                .map(|related| related.unwrap_or_else(|| unreachable!()))
                .collect(),
        })
        .collect()
}

/// One entry of a fetch: the fetch, and the entry's index among its
/// entries.
#[derive(Debug, Clone, Copy)]
struct FetchEntry {
    fetch: u32,
    entry: u32,
}

/// One tree position's entries while its fetches' entries are merged into
/// them: each entry's object and the fetch entry of each fetch that
/// delivered it, and the targets of each parent entry merged so far.
#[derive(Default)]
struct MergedPosition {
    entries: Vec<ObjectLocation>,
    /// The entry of each object and set of fetches delivering it, the
    /// fetches in fetch order.
    entry_of: HashMap<(ObjectLocation, Box<[u32]>), u32>,
    reached_by: Vec<Box<[FetchEntry]>>,
    starts: Vec<u32>,
    targets: Vec<u32>,
    loaded: Vec<bool>,
}

impl MergedPosition {
    /// Attaches the next parent entry's targets: those each fetch entry of
    /// `reading`, a fetch and the parent entry it read keys from, reaches,
    /// each the entry of its object and the fetches that delivered it from
    /// there. `reading` names each fetch once, and a fetch reaches each
    /// object once from one parent entry. The relationship is loaded there
    /// where any fetch read it.
    fn attach(&mut self, fetches: &[FetchEntries], reading: &[(u32, u32)]) {
        let deliveries = reading.iter().flat_map(|&(fetch, parent_entry)| {
            let held = &fetches[fetch as usize];
            let arrival = held.arrival.as_ref().unwrap_or_else(|| unreachable!());
            arrival.many(parent_entry).map(move |entry| {
                let location = held.object_locations.location(entry);
                (location, FetchEntry { fetch, entry })
            })
        });
        let mut reached: Vec<(ObjectLocation, Vec<FetchEntry>)> = Vec::new();
        let mut reached_at: HashMap<ObjectLocation, usize> = HashMap::new();
        for (location, delivering) in deliveries {
            let at = *reached_at.entry(location).or_insert_with(|| {
                reached.push((location, Vec::new()));
                reached.len() - 1
            });
            reached[at].1.push(delivering);
        }
        for (location, mut delivered) in reached {
            delivered.sort_unstable_by_key(|held| held.fetch);
            let key = (location, delivered.iter().map(|held| held.fetch).collect());
            let entry = *self.entry_of.entry(key).or_insert_with(|| {
                self.entries.push(location);
                self.reached_by.push(delivered.into());
                read_index(self.entries.len() - 1)
            });
            self.targets.push(entry);
        }
        self.loaded.push(!reading.is_empty());
        self.starts.push(read_index(self.targets.len()));
    }

    /// Each entry's object and the fetch entries that delivered it, and the
    /// related entries reaching them from the parent's.
    fn finished(self) -> (Vec<ObjectLocation>, Vec<Box<[FetchEntry]>>, RelatedEntries) {
        let starts = std::iter::once(0).chain(self.starts).collect();
        let related = RelatedEntries {
            starts,
            targets: self.targets.into(),
            loaded: self.loaded.into(),
        };
        (self.entries, self.reached_by, related)
    }
}

/// The rows of a fetch that its entries are, and the runs of them each
/// parent entry reaches, which joins on the value `joined` holds for it:
/// each fetched row whose member `target` holds that value, in fetched
/// order, or the first of them where the relationship reaches one. The
/// fetch holds each parent entry's targets together.
fn attached(
    joined: &[Option<KeyValue>],
    rows: &FetchRows,
    (model, target): (&DomainModel, MemberPosition),
    to_many: bool,
) -> Result<(IndexList, EntryRuns), Error> {
    let mut children: HashMap<KeyValue, Vec<u32>> = HashMap::new();
    for row in 0..rows.len() {
        let key = rows.stored(model, row, target).map_err(cell_refusal)?;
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
    Ok((IndexList::At(held.into()), EntryRuns(starts)))
}

/// One logical row the read observed with unequal stored values: its key,
/// and the object each unequal observation of it is decoded to.
struct FetchedRowConflict {
    key: ObjectKey,
    objects: Vec<ObjectLocation>,
}

/// Each concrete entity's rows, in the order the read first reached it,
/// where each fetch's rows are as objects, and the logical rows observed
/// unequally.
struct GroupedRows {
    concrete_rows: Vec<ConcreteRows>,
    /// By fetch: where each of its rows will be as an object; none for one
    /// at a back reference, which reads nothing.
    fetch_locations: Vec<Option<ObjectLocations>>,
    conflicts: Vec<FetchedRowConflict>,
}

/// One concrete's rows while they are grouped: every row of one fetch, or
/// the rows listed.
struct PendingArena {
    entity: EntityId,
    whole_fetch: Option<u32>,
    listed: Vec<RowLocation>,
}

/// The rows `fetch_rows` holds, a fetch each of `plan`'s, grouped by
/// concrete entity. A family one fetch reads, every row of one concrete,
/// groups as that fetch's rows; the rows of any other family are filed
/// under each row's own concrete. Where several fetches read a family, its
/// rows are its logical rows, keyed as its root's key members are: equal
/// stored values of one concrete are one object, every unequal observation
/// of one row is an object of its own concrete, and each such row is a
/// possible conflict.
fn group_by_concrete(
    model: &DomainModel,
    plan: &ReadPlan,
    fetch_rows: &[FetchRows],
) -> Result<GroupedRows, Error> {
    let tree = plan.includes();
    let position_entity = |fetch: u32| tree.entity(plan.fetch(fetch).tree_position);
    let mut families: Vec<(EntityId, Vec<u32>)> = Vec::new();
    for fetch in
        (0..read_index(fetch_rows.len())).filter(|&fetch| plan.fetch(fetch).request.is_some())
    {
        let family = model
            .entity_by_id(position_entity(fetch))
            .family_root()
            .id();
        match families.iter_mut().find(|(root, _)| *root == family) {
            Some((_, fetches)) => fetches.push(fetch),
            None => families.push((family, vec![fetch])),
        }
    }
    let mut fetch_locations: Vec<Option<ObjectLocations>> =
        fetch_rows.iter().map(|_| None).collect();
    let mut arenas: Vec<PendingArena> = Vec::new();
    let mut conflicts = Vec::new();
    for (family, fetches) in families {
        let single = |fetch: u32| {
            fetch_rows[fetch as usize].single_concrete(model.entity_by_id(position_entity(fetch)))
        };
        if let [fetch] = fetches[..]
            && let Some(entity) = single(fetch)
        {
            fetch_locations[fetch as usize] = Some(ObjectLocations::SingleConcrete {
                arena: read_index(arenas.len()),
                objects: IndexList::First(read_index(fetch_rows[fetch as usize].len())),
            });
            arenas.push(PendingArena {
                entity,
                whole_fetch: Some(fetch),
                listed: Vec::new(),
            });
            continue;
        }
        let root = model.entity_by_id(family);
        let keyed_rows = fetches.len() > 1;
        let mut keyed: HashMap<ObjectKey, Vec<ObjectLocation>> = HashMap::new();
        for fetch in fetches {
            let rows = &fetch_rows[fetch as usize];
            let declared = single(fetch).map(|concrete| arena_of(&mut arenas, concrete));
            let mut locations = Vec::with_capacity(rows.len());
            for row in 0..rows.len() {
                let fetched = RowLocation {
                    fetch,
                    row: read_index(row),
                };
                let observed = keyed_rows
                    .then(|| compared_key(model, root, rows, row))
                    .flatten()
                    .map(|key| keyed.entry(key).or_default());
                locations.push(filed(model, fetch_rows, &mut arenas, observed, fetched)?);
            }
            fetch_locations[fetch as usize] = Some(ObjectLocations::of(locations, declared));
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
            rows: arena.whole_fetch.map_or_else(
                || RowLocations::Deduplicated(arena.listed.into()),
                RowLocations::WholeFetch,
            ),
        })
        .collect();
    Ok(GroupedRows {
        concrete_rows,
        fetch_locations,
        conflicts,
    })
}

/// The key of the row at `row` among `rows`, keyed as its family's root,
/// `root`, keys it, where the row is compared with the other observations
/// of its logical row: none for a row whose key holds a null or one of
/// whose members the provider cannot read. Such a row is an object of its
/// own, and decoding it finds what its stored data holds.
fn compared_key(
    model: &DomainModel,
    root: EntityMetadata<'_>,
    rows: &FetchRows,
    row: usize,
) -> Option<ObjectKey> {
    let members = rows.members(model, row);
    let key = ObjectKey::read(root, |member| members.stored(member)).ok()?;
    (!key.values().contains(&Value::Null) && members.readable()).then_some(key)
}

/// Where the row at `fetched` is as an object: an object of its concrete
/// whose row holds its stored values among `observed`, the objects its
/// logical row was decoded to so far, where the read compares its rows, or
/// else a new object of its concrete, which joins `observed`.
fn filed(
    model: &DomainModel,
    fetch_rows: &[FetchRows],
    arenas: &mut Vec<PendingArena>,
    observed: Option<&mut Vec<ObjectLocation>>,
    fetched: RowLocation,
) -> Result<ObjectLocation, Error> {
    let concrete = fetch_rows[fetched.fetch as usize].concrete(fetched.row as usize);
    let arena = arena_of(arenas, concrete.entity);
    let held = observed.as_deref().map_or(Ok(None), |observed| {
        equal(model, fetch_rows, (arenas, observed), (arena, fetched))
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
        .position(|arena| arena.entity == concrete && arena.whole_fetch.is_none());
    read_index(found.unwrap_or_else(|| {
        arenas.push(PendingArena {
            entity: concrete,
            whole_fetch: None,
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
    fetch_rows: &[FetchRows],
    (arenas, observed): (&[PendingArena], &[ObjectLocation]),
    (arena, fetched): (u32, RowLocation),
) -> Result<Option<ObjectLocation>, Error> {
    for &location in observed.iter().filter(|location| location.arena == arena) {
        let held = arenas[arena as usize].listed[location.object as usize];
        if differing(model, fetch_rows, held, fetched)?.is_empty() {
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
    fetch_rows: &[FetchRows],
    left: RowLocation,
    right: RowLocation,
) -> Result<Vec<&'m str>, Error> {
    let rows = |location: RowLocation| &fetch_rows[location.fetch as usize];
    let concrete = |location: RowLocation| rows(location).concrete(location.row as usize).entity;
    let entity = model.entity_by_id(concrete(left));
    let unlike = (concrete(left) != concrete(right)).then_some(WIRE_TYPE_KEY);
    let compared = unlike.map_or(entity.attributes().count(), |_| 0);
    let value = |location: RowLocation, member| {
        rows(location)
            .stored(model, location.row as usize, member)
            .map_err(cell_refusal)
    };
    unlike
        .into_iter()
        .map(Ok)
        .chain((0..compared).map(MemberPosition::new).filter_map(|member| {
            match (value(left, member), value(right, member)) {
                (Ok(left), Ok(right)) => {
                    (!same_stored(&left, &right)).then(|| Ok(entity.member(member).name()))
                }
                (Err(error), _) | (_, Err(error)) => Some(Err(error)),
            }
        }))
        .collect()
}

impl FetchedGraph {
    /// The first root that reaches unequal observations of one logical row,
    /// and the refusal of its first such row. Unequal observations that
    /// only separate roots reach stand, each in its own root's graph.
    fn conflicting_root(
        &self,
        conflicts: &[FetchedRowConflict],
    ) -> Result<Option<(u32, Error)>, Error> {
        if conflicts.is_empty() {
            return Ok(None);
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
            self.reached(root, |location| {
                if let Some(&index) = grouped.get(&location) {
                    reached[index].push(location);
                }
            });
            let conflicting = reached
                .into_iter()
                .enumerate()
                .find_map(|(index, mut objects)| {
                    objects.sort_unstable_by_key(|object| ordinal(*object));
                    objects.dedup();
                    (objects.len() > 1).then_some((index, objects))
                });
            if let Some((index, objects)) = conflicting {
                return Ok(Some((root, self.conflict(&conflicts[index], &objects)?)));
            }
        }
        Ok(None)
    }

    /// Visits the object of every entry the root position's entry at `root`
    /// reaches: its own, then each included relationship's targets, in the
    /// order the include tree lists them and the relationship holds them,
    /// depth first.
    fn reached(&self, root: u32, mut visit: impl FnMut(ObjectLocation)) {
        let mut pending = vec![(0, root)];
        while let Some((tree_position, entry)) = pending.pop() {
            let entries = &self.position_entries[tree_position as usize];
            visit(entries.location(entry));
            let included: Vec<_> = self.includes.included(tree_position).enumerate().collect();
            for (index, included) in included.into_iter().rev() {
                pending.extend(
                    entries
                        .related_entries(index)
                        .many(entry)
                        .iter()
                        .rev()
                        .map(|&target| (included.tree_position, target)),
                );
            }
        }
    }

    /// What the read's roots come to, `undecoded` being each object whose
    /// row failed to decode and why, judged root by root in result order up
    /// to the first root that reaches unequal observations of one logical
    /// row, which fails with their refusal. An object whose row holds a
    /// stored value its member does not admit classifies every root that
    /// reaches it, as an included row's family tag classifies each root
    /// reaching it. Any other undecoded object fails the first root that
    /// reaches it and no stored-data issue, with the first such object that
    /// root's walk meets. No root after the first that fails comes to
    /// anything. The root position keeps only the roots before it that
    /// nothing classifies, and the classifications of roots the root
    /// position never held merge with these by ordinal. A read where
    /// nothing failed walks no root.
    pub fn charge_to_roots(&mut self, undecoded: Vec<(ObjectLocation, Error)>) -> RootOutcomes {
        let fetched = std::mem::take(&mut self.classified_roots);
        let tagged = std::mem::take(&mut self.tagged_entries);
        let conflict = self.first_conflict.take();
        if undecoded.is_empty() && tagged.is_empty() && conflict.is_none() {
            return RootOutcomes {
                classified: fetched,
                failure: None,
            };
        }
        let charged: HashMap<ObjectLocation, Result<Vec<StoredDataIssue>, Error>> = undecoded
            .into_iter()
            .map(|(location, error)| {
                let issues = self.object_row(location).stored_data_issues();
                (
                    location,
                    Some(issues)
                        .filter(|issues| !issues.is_empty())
                        .ok_or(error),
                )
            })
            .collect();
        let roots = self.position_entries[0].len();
        let judged = conflict.as_ref().map_or(roots, |(root, _)| *root);
        let mut tagged = tagged.into_iter().peekable();
        let mut kept = Vec::new();
        let mut classified = Vec::new();
        let mut failure = None;
        for root in 0..judged {
            let mut issues = tagged
                .next_if(|(entry, _)| *entry == root)
                .map_or_default(|(_, issues)| issues);
            let mut failed = None;
            if !charged.is_empty() {
                let mut seen = HashSet::new();
                self.reached(root, |location| match charged.get(&location) {
                    Some(Ok(found)) if seen.insert(location) => {
                        issues.extend(found.iter().cloned());
                    }
                    Some(Err(error)) if failed.is_none() => failed = Some(error),
                    _ => {}
                });
            }
            match (issues.is_empty(), failed) {
                (false, _) => classified.push((root, issues)),
                (true, Some(error)) => {
                    failure = Some((root, error.clone()));
                    break;
                }
                (true, None) => kept.push(root),
            }
        }
        let failure = failure.or(conflict);
        if read_index(kept.len()) < roots {
            self.position_entries[0] = self.position_entries[0].picked(&kept);
        }
        let ordinals: Vec<u32> = entry_ordinals(&fetched).take(roots as usize).collect();
        let failing = failure
            .as_ref()
            .map_or(u32::MAX, |(root, _)| ordinals[*root as usize]);
        let mut classified: Vec<ClassifiedRoot> = fetched
            .into_vec()
            .into_iter()
            .filter(|root| root.ordinal < failing)
            .chain(classified.into_iter().map(|(root, issues)| ClassifiedRoot {
                ordinal: ordinals[root as usize],
                issues: issues.into(),
            }))
            .collect();
        classified.sort_unstable_by_key(|root| root.ordinal);
        RootOutcomes {
            classified: classified.into(),
            failure: failure.map(|(_, error)| error),
        }
    }

    /// The row the object at `location` is decoded from.
    fn object_row(&self, location: ObjectLocation) -> MemberCells<'_> {
        let RowLocation { fetch, row } =
            self.concrete_rows[location.arena as usize].at(location.object);
        self.fetch_rows[fetch as usize].members(&self.model, row as usize)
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
            let rows = &self.fetch_rows[fetched.fetch as usize];
            let stored = (0..entity.attributes().count())
                .map(|member| {
                    rows.stored(
                        &self.model,
                        fetched.row as usize,
                        MemberPosition::new(member),
                    )
                    .map_err(cell_refusal)
                })
                .collect::<Result<Vec<_>, _>>();
            ordered.push((
                format!("{} {:?}", entity.identity(), stored?),
                fetched.fetch,
                fetched.row,
            ));
        }
        ordered.sort_unstable();
        let [left, right] = [&ordered[0], &ordered[1]].map(|(_, fetch, row)| RowLocation {
            fetch: *fetch,
            row: *row,
        });
        let members = differing(&self.model, &self.fetch_rows, left, right)?.join(", ");
        let family = self
            .model
            .entity_by_id(self.concrete_rows[objects[0].arena as usize].entity)
            .family_root();
        let mut fetched = [(left.fetch, left.row), (right.fetch, right.row)];
        fetched.sort_unstable();
        let [(left_fetch, left_row), (right_fetch, right_row)] = fetched;
        Ok(Error::new(
            ErrorKind::InvalidData,
            "snapshot-fetched-row-conflict",
            format!(
                "{} {}: the rows fetched at ({}, {}) and ({}, {}), each a fetch and its row's \
                 ordinal there, hold unequal stored values for {members}",
                family.identity(),
                conflict.key,
                left_fetch,
                left_row,
                right_fetch,
                right_row,
            ),
        ))
    }
}

/// Whether two stored values of one member are the same stored value: a
/// float that is not a number is the same as another such float.
fn same_stored(left: &Value, right: &Value) -> bool {
    let not_a_number = |value: &Value| {
        matches!(value, Value::Float32(float) if float.is_nan())
            || matches!(value, Value::Float64(float) if float.is_nan())
    };
    left == right || (not_a_number(left) && not_a_number(right))
}

/// The error a fetch fails with for a cell the provider cannot read that
/// no object's decoding is charged with.
fn cell_refusal(cell: CellError) -> Error {
    Error::from(PortError::Cell(cell))
}

/// The ordinal of each entry of a root position, in entry order: each
/// ordinal among the roots a read kept that `classified`, the roots its
/// fetches classified in result order, does not hold.
fn entry_ordinals(classified: &[ClassifiedRoot]) -> impl Iterator<Item = u32> + '_ {
    let mut skipped = classified.iter().map(|root| root.ordinal).peekable();
    (0..u32::MAX).filter(move |ordinal| skipped.next_if_eq(ordinal).is_none())
}

/// Where `location` falls in arena order, then object order.
fn ordinal(location: ObjectLocation) -> (u32, u32) {
    (location.arena, location.object)
}
