//! Read delivery: a planned read run on a connection, one depth of its
//! fetches at a time, each fetch locking where its entity's strategy under
//! the read's concurrency preference says, its cells read back as each
//! field's declared type, its rows grouped by concrete entity before they
//! are decoded, and each fetch's entries merged into its tree position's
//! by object and by the fetches that delivered it along one path, attached
//! to the entries of the position they relate to.

mod classification;
mod documents;
mod grouping;
mod rows;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use crate::concurrency::Concurrency;
use crate::database_binding::ResolvedBinding;
use crate::database_call::call_pipeline;
use crate::document_codec::{StoredValuePathStep, extracted_type};
use crate::error::{Error, ErrorKind};
use crate::execution_lifecycle::CallParent;
use crate::model::{DomainModel, EntityId, EntityIdentity, EntityMetadata, FieldPosition};
use crate::object_key::KeyValue;
use crate::port::{Bind, CellError, PortConnection, ResultSet, Statement};
use crate::provenance::ModelEdition;
use crate::read_planning::{Continuation, IncludeTree, ReadPlan};
use crate::row::FetchedCell;
use crate::sql::{
    MappedConcrete, ReadInputs, ReadLock, StatementCache, StatementShape, StatementTemplate,
    Window, binds,
};
use crate::value::{NeutralType, Value};
use classification::{Rejected, StoredDataIssueCode, UnresolvedFamilyRow};
use grouping::{ConcreteRows, GroupedRows, RowLocation, group_by_concrete};
use rows::{cell_refusal, stored_cell};

pub use classification::{ClassifiedRoot, InvalidRoot, ObjectKey, RejectedValue, RootOutcomes};
pub use rows::{FetchedConcreteRows, FetchedRow};

/// What a read fetched: each fetch's rows, those rows grouped by the
/// concrete entity whose objects they decode to, and the entries of each
/// tree position.
pub struct FetchedGraph {
    model: DomainModel,
    /// The edition of the selection the read ran under.
    edition: ModelEdition,
    includes: Arc<IncludeTree>,
    /// Each fetch's rows, by fetch.
    fetched_rows: Vec<FetchedRows>,
    /// One group per concrete entity the read reached, in the order it
    /// first reached it: the arena at an index is decoded from the group
    /// at that index.
    concrete_rows: Vec<ConcreteRows>,
    /// Each tree position's entries, by tree position.
    position_entries: Vec<TreePositionEntries>,
    /// Each root the read fetched to deliver whose own row's family tag
    /// classifies it, in result order. The root position has no entry for
    /// one.
    classified_roots: Box<[ClassifiedRoot]>,
    /// How many roots the delivery handed out before this page's.
    preceding: u64,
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
/// its rows may be and where each cell is, and its result set, which holds
/// the rows the read does not deliver too.
struct ReturnedResultSet {
    template: Arc<StatementTemplate>,
    result_set: Box<dyn ResultSet>,
}

impl ReturnedResultSet {
    fn len(&self) -> usize {
        self.result_set.len()
    }

    /// The coordinate the database evaluated for the row at `row`, one
    /// carrier for each field `ordered` names, read from the cells
    /// capturing them as each field's type reads, an axis end as a bound,
    /// and never admitted: a cell the provider cannot read so, undecoded.
    fn coordinate(
        &self,
        ordered: &[(EntityMetadata<'_>, FieldPosition)],
        row: usize,
    ) -> Result<Box<[FetchedCell]>, Error> {
        let row = self.result_set.row(row);
        ordered
            .iter()
            .zip(self.template.capture_cells())
            .map(|(&field, &cell)| {
                let captured = match captured_type(field) {
                    Some(neutral_type) => row.value(cell, neutral_type).map(FetchedCell::Value),
                    None => stored_cell(row, cell, field),
                };
                captured
                    .or_else(|refusal| row.native(cell).map(FetchedCell::Native).ok_or(refusal))
                    .map_err(cell_refusal)
            })
            .collect()
    }
}

/// The type a stream page captures `field` of `entity` in where a shared
/// document holds it, as its ordering evaluated it: the stored text for a
/// type compared as text, which a seek binds back unchanged, and otherwise
/// the type the text is cast to.
fn captured_type((entity, field): (EntityMetadata<'_>, FieldPosition)) -> Option<NeutralType> {
    entity
        .document_resident(field)
        .then(|| extracted_type(entity.field(field).neutral_type()))
}

/// The rows one fetch returned that the read delivers as a concrete's,
/// read by field: the statement's result set, and each such row's index in
/// it and concrete; none where the fetch ran no statement, as one at a back
/// reference never does and one whose parent entries hold no key to look up
/// does not. A row its family tag classifies is no row of the fetch: it is
/// decoded, grouped and followed nowhere.
struct FetchedRows(Option<FetchedResultSet>);

struct FetchedResultSet {
    returned: ReturnedResultSet,
    delivered: DeliveredRowIndices,
}

/// Which rows of a result set the read delivers objects of, in fetched
/// order: none a page leaves out, and none its family tag classifies.
enum DeliveredRowIndices {
    /// Its leading rows, each of the template's one concrete.
    Leading(usize),
    /// Each row's index in the result set and its concrete's index among
    /// the template's.
    Listed(Box<[(u32, u32)]>),
}

impl FetchedRows {
    /// The first `delivered` rows of `returned`, each filed under the
    /// concrete its variant cell names, and each whose tag names no concrete
    /// the read selects or cannot be read. No row past them is classified,
    /// decoded, published or followed below.
    fn of(
        model: &DomainModel,
        returned: ReturnedResultSet,
        delivered: usize,
    ) -> (Self, Vec<UnresolvedFamilyRow>) {
        let ReturnedResultSet {
            template,
            result_set,
        } = &returned;
        let delivered = delivered.min(returned.len());
        let (delivered, classified) = match template.variant_cell() {
            None => (DeliveredRowIndices::Leading(delivered), Vec::new()),
            Some(cell) => {
                let mut listed = Vec::with_capacity(delivered);
                let mut classified = Vec::new();
                for row in 0..delivered {
                    let tag = result_set.row(row).value(cell, NeutralType::String).ok();
                    match tag
                        .as_ref()
                        .and_then(|tag| template.concrete_named(model, tag))
                    {
                        Some(concrete) => listed.push((read_index(row), read_index(concrete))),
                        None => classified.push(UnresolvedFamilyRow {
                            row: read_index(row),
                            issue: StoredDataIssue::family_tag_unknown(model, template, tag),
                        }),
                    }
                }
                (DeliveredRowIndices::Listed(listed.into()), classified)
            }
        };
        let fetched = FetchedResultSet {
            returned,
            delivered,
        };
        (Self(Some(fetched)), classified)
    }

    /// The value of `field`, which the fetch's tree position's entity
    /// declares, in the fetched row at `fetched`, whichever concrete it is,
    /// as the provider read it.
    fn fetched_value(
        &self,
        model: &DomainModel,
        fetched: usize,
        field: FieldPosition,
    ) -> Result<Value, CellError> {
        self.unresolved_row(model, fetched).stored(field)
    }

    /// The row at `fetched` in the result set, whatever concrete it is,
    /// read as the fetch's first concrete: only a field the fetch's tree
    /// position's entity declares reads as it is.
    fn unresolved_row<'f>(&'f self, model: &'f DomainModel, fetched: usize) -> FetchedRow<'f> {
        let returned = &self.result_set().returned;
        let concrete = &returned.template.concretes()[0];
        FetchedRow::new(
            returned.result_set.row(fetched),
            model.entity_by_id(concrete.entity),
            concrete,
        )
    }

    fn result_set(&self) -> &FetchedResultSet {
        self.0.as_ref().unwrap_or_else(|| unreachable!())
    }

    /// How many rows the read delivers as a concrete's.
    fn len(&self) -> usize {
        self.0
            .as_ref()
            .map_or(0, |fetched| match &fetched.delivered {
                DeliveredRowIndices::Leading(delivered) => *delivered,
                DeliveredRowIndices::Listed(rows) => rows.len(),
            })
    }

    /// The concrete every row is, where the fetch's statement names one or
    /// ran none: then `position_entity`, the entity its tree position
    /// reads, where it is no abstract position.
    fn single_concrete(&self, position_entity: EntityMetadata<'_>) -> Option<EntityId> {
        match &self.0 {
            None => (!position_entity.is_abstract()).then(|| position_entity.id()),
            Some(fetched) => matches!(fetched.delivered, DeliveredRowIndices::Leading(_))
                .then(|| fetched.returned.template.concretes()[0].entity),
        }
    }

    /// The index in the result set of the row at `row`, and its concrete
    /// with each of its fields' cells.
    fn located(&self, row: usize) -> (usize, &MappedConcrete) {
        let FetchedResultSet {
            returned,
            delivered,
        } = self.result_set();
        let (fetched, concrete) = match delivered {
            DeliveredRowIndices::Leading(_) => (row, 0),
            DeliveredRowIndices::Listed(rows) => (rows[row].0 as usize, rows[row].1 as usize),
        };
        (fetched, &returned.template.concretes()[concrete])
    }

    /// The concrete the row at `row` is, and each of its fields' cells.
    fn concrete(&self, row: usize) -> &MappedConcrete {
        self.located(row).1
    }

    fn fetched_row<'f>(&'f self, model: &'f DomainModel, row: usize) -> FetchedRow<'f> {
        let (fetched, concrete) = self.located(row);
        FetchedRow::new(
            self.result_set().returned.result_set.row(fetched),
            model.entity_by_id(concrete.entity),
            concrete,
        )
    }

    /// The value of `field` in the row at `row`, read as its concrete
    /// declares it and validated no further. A field the fetch's tree
    /// position's entity declares has the same position in every concrete
    /// at or below it.
    fn stored(
        &self,
        model: &DomainModel,
        row: usize,
        field: FieldPosition,
    ) -> Result<Value, CellError> {
        self.fetched_row(model, row).stored(field)
    }

    /// What the row at `row` holds for each field, in field order, an axis
    /// end as a bound, read as its concrete declares it and validated no
    /// further.
    fn stored_values(
        &self,
        model: &DomainModel,
        row: usize,
    ) -> Result<Box<[FetchedCell]>, CellError> {
        self.fetched_row(model, row).stored_values()
    }
}

/// One diagnosis of stored data that contradicts the model: its code, the
/// entity it is reported at, the field, place and object it is about where
/// it has them, and the stored value it rejected where the provider could
/// read one. The rejected value is reached only by asking for it, and
/// `Debug` and `Display` leave it out.
#[derive(Clone, PartialEq)]
pub struct StoredDataIssue {
    code: StoredDataIssueCode,
    entity: EntityIdentity,
    field: Option<Arc<str>>,
    path: Arc<[StoredValuePathStep]>,
    key: Option<Arc<[Value]>>,
    rejected: Option<Rejected>,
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
    /// row failed to decode and why, taken root by root in result order up
    /// to the first root that reaches unequal observations of one logical
    /// row, which fails with their refusal. An object whose row holds a
    /// stored value its field does not admit classifies every root that
    /// reaches it, as an included row's family tag classifies each root
    /// reaching it. Any other undecoded object fails the first root that
    /// reaches it and no stored-data issue, with the first such object that
    /// root's walk meets. No root after the first that fails comes to
    /// anything. The root position keeps only the roots before it that
    /// nothing classifies, and the classifications of roots the root
    /// position never held merge with these by index. A read where
    /// nothing failed walks no root.
    pub fn resolve_roots(&mut self, undecoded: Vec<(ObjectLocation, Error)>) -> RootOutcomes {
        self.root_outcomes(undecoded)
    }

    /// The row the object at `location` is decoded from.
    fn object_row(&self, location: ObjectLocation) -> FetchedRow<'_> {
        let RowLocation { fetch, row } =
            self.concrete_rows[location.arena as usize].at(location.object);
        self.fetched_rows[fetch as usize].fetched_row(&self.model, row as usize)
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
/// fetch of the child position follows from it.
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

    /// Whether the relationship is loaded at the entry at `entry`: where no
    /// fetch of the child position follows from the entry, it is unloaded
    /// there, whatever it reaches from other entries.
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

/// An index among a read's rows, objects, entries, fetches or tree
/// positions, each counted below what a snapshot holds.
fn read_index(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

/// What a read's statements are rendered and executed with: the activity its
/// Database Calls run under, the connection, the model, the statements
/// rendered for it, the binding placing it, and the concurrency preference
/// of the writable attempt reading, if one is.
struct StatementExecutor<'r> {
    parent: CallParent<'r>,
    connection: &'r dyn PortConnection,
    model: &'r DomainModel,
    statements: &'r StatementCache,
    binding: &'r ResolvedBinding,
    preference: Option<Concurrency>,
    /// How many rows the read's statements fetched so far.
    fetched: usize,
}

impl StatementExecutor<'_> {
    fn template(&self, shape: &StatementShape) -> Arc<StatementTemplate> {
        self.statements.template(shape, self.model, self.binding)
    }

    /// Executes the statement of each entity's template with its binds, all of
    /// them in one pipeline in the order given, refusing rows past what a
    /// snapshot indexes, so that no arena of the read outgrows a `u32`.
    /// Without a request it makes no Database Call.
    async fn execute(
        &mut self,
        requests: Vec<(EntityId, Arc<StatementTemplate>, Vec<Bind>)>,
    ) -> Result<Vec<ReturnedResultSet>, Error> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let (sources, statements): (Vec<_>, Vec<_>) = requests
            .into_iter()
            .map(|(entity, template, binds)| {
                let statement = Statement::new(Arc::clone(template.sql()), binds);
                ((entity, template), statement)
            })
            .unzip();
        let model = self.model;
        let target = |index: usize| model.entity_by_id(sources[index].0).identity();
        let result_sets = call_pipeline(self.parent, self.connection, &statements, target).await?;
        sources
            .into_iter()
            .zip(result_sets)
            .map(|((_, template), result_set)| {
                self.fetched = self.fetched.saturating_add(result_set.len());
                if u32::try_from(self.fetched).is_err() {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "read-too-large",
                        "a read fetched more rows than a snapshot holds",
                    ));
                }
                Ok(ReturnedResultSet {
                    template,
                    result_set,
                })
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
    /// Each entry is the row at this index among the fetch's rows.
    FetchedRowIndices(IndexList),
    /// A back reference, which reads nothing: each entry is the entry at
    /// this index of its parent fetch's parent.
    GrandparentEntryIndices(IndexList),
}

impl EntrySources {
    /// The indices the entries are, into the fetch's rows or into its
    /// grandparent's entries.
    fn indices(&self) -> &IndexList {
        match self {
            Self::FetchedRowIndices(indices) | Self::GrandparentEntryIndices(indices) => indices,
        }
    }
}

/// Runs `plan` on `connection` under the selection of `edition`, its Database
/// Calls under `parent`, with the statements `statements` renders for `model`
/// placed by `binding`, each fetch locking where its entity's strategy under
/// `preference`, which only a writable attempt's read carries, is Locking: the
/// root's fetch, then the included fetches one depth at a time, the fetches of one depth in one pipeline. An included
/// fetch issues one statement over the distinct values its parent fetch's
/// entries join on, and none where they join on none; one at a back
/// reference issues none. A page drops its lookahead root before any fetch
/// below the root's, and a page the query's cap leaves empty issues no
/// statement. A stream page also drops every root from the first two its
/// coordinates tie, and keeps where the next page resumes.
pub(crate) async fn read(
    parent: CallParent<'_>,
    connection: &dyn PortConnection,
    plan: &ReadPlan,
    preference: Option<Concurrency>,
    (model, statements, binding, edition): (
        &DomainModel,
        &StatementCache,
        &ResolvedBinding,
        &ModelEdition,
    ),
) -> Result<FetchedGraph, Error> {
    let mut executor = StatementExecutor {
        parent,
        connection,
        model,
        statements,
        binding,
        preference,
        fetched: 0,
    };
    let tree = plan.includes();
    let returned = if plan.reads_roots() {
        let entity = tree.entity(0);
        let lock = executor.lock(entity);
        let shape = StatementShape::read(plan, lock);
        let template = executor.template(&shape);
        let inputs = ReadInputs {
            plan,
            parent_keys: &[],
        };
        let binds = binds(template.read_placeholders(), &inputs);
        let mut result_sets = executor.execute(vec![(entity, template, binds)]).await?;
        result_sets.pop()
    } else {
        None
    };
    let returned_rows = returned.as_ref().map_or(0, ReturnedResultSet::len);
    if plan.single() && returned_rows > 1 {
        return Err(Error::new(
            ErrorKind::TooManyResults,
            "too-many-results-found",
            "the query selected more than one row where it asked for one",
        ));
    }
    let preceding = plan.continuation().map_or(0, |after| after.delivered);
    let (delivered, after_page) = match &returned {
        Some(returned) if plan.streamed_delivery() => streamed(model, plan, returned, preceding),
        _ => (plan.within_page(returned_rows), StreamAfterPage::Exhausted),
    };
    let (root, unresolved) = match returned {
        Some(returned) => FetchedRows::of(model, returned, delivered),
        None => (FetchedRows(None), Vec::new()),
    };
    let classified_roots = unresolved
        .into_iter()
        .map(|UnresolvedFamilyRow { row, issue }| ClassifiedRoot {
            index: row,
            root: InvalidRoot::new(
                vec![issue],
                preceding.saturating_add(u64::from(row)),
                (None, root.unresolved_row(model, row as usize).revision()),
                edition.clone(),
            ),
        })
        .collect();
    let has_next = delivered < returned_rows;
    let root_entries = read_index(root.len());
    let mut builder = FetchedGraphBuilder {
        model,
        plan,
        entry_sources: vec![EntrySources::FetchedRowIndices(IndexList::First(
            root_entries,
        ))],
        fetched_rows: vec![root],
        arrivals: vec![None],
        roots: vec![(0..root_entries).collect()],
        invalidated: Vec::new(),
    };
    for depth in plan.fetch_depths() {
        builder.fetch_depth(&mut executor, depth).await?;
    }
    builder.finish(
        (has_next, after_page),
        (classified_roots, preceding),
        edition.clone(),
    )
}

/// How many of the roots a stream page's statement returned, `root`, the
/// page may deliver, and what follows them, `preceding` roots having been
/// delivered before it. Two adjacent roots at one coordinate end the
/// stream: the page may deliver the roots before the first of them, and the
/// stream is then refused. The scan reaches the lookahead root, so a tie
/// across a page boundary is found before a seek could pass over it. A
/// root within the page whose coordinate the adapter holds no form
/// of ends the stream too, after the roots before it, unless a tie ends it
/// first; a lookahead root's is read again as the next page's first root.
fn streamed(
    model: &DomainModel,
    plan: &ReadPlan,
    root: &ReturnedResultSet,
    preceding: u64,
) -> (usize, StreamAfterPage<Continuation>) {
    let ordered: Vec<(EntityMetadata<'_>, FieldPosition)> = plan
        .root_fetch()
        .sort_keys
        .iter()
        .map(|key| (model.entity_by_id(key.entity), key.field))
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
    let delivered_in_all =
        |delivered: usize| preceding.saturating_add(u64::try_from(delivered).unwrap_or(u64::MAX));
    if let Some(tied) = (1..coordinates.len()).find(|&row| coordinates[row] == coordinates[row - 1])
    {
        let delivered = tied - 1;
        let order = ordered
            .iter()
            .map(|(entity, field)| format!("{}.{}", entity.identity(), entity.field(*field).name()))
            .collect::<Vec<_>>()
            .join(", ");
        let refusal = Error::new(
            ErrorKind::InvalidData,
            "snapshot-stream-continuation-order-not-total",
            format!(
                "the stream cannot deliver past its first {} roots: the next two stand at one \
                 Continuation Order coordinate, {:?}, so ({order}) is not total over the stored \
                 data",
                delivered_in_all(delivered),
                coordinates[delivered],
            ),
        );
        return (delivered, StreamAfterPage::Fails(refusal));
    }
    let within_page = plan.within_page(root.len());
    if let Some(unreadable) = unreadable.filter(|_| coordinates.len() < within_page) {
        return (coordinates.len(), StreamAfterPage::Fails(unreadable));
    }
    let next = if within_page < root.len() {
        StreamAfterPage::Continues(Continuation {
            delivered: delivered_in_all(within_page),
            coordinate: coordinates[within_page - 1].clone(),
        })
    } else {
        StreamAfterPage::Exhausted
    };
    (within_page, next)
}

/// A read under way: each fetch's rows and entry sources so far, and the
/// runs of its entries each entry of its parent fetch reaches.
struct FetchedGraphBuilder<'p> {
    model: &'p DomainModel,
    plan: &'p ReadPlan,
    fetched_rows: Vec<FetchedRows>,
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
    /// attached: their statements in one pipeline, in fetch order.
    async fn fetch_depth(
        &mut self,
        executor: &mut StatementExecutor<'_>,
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
                let shape = StatementShape::fetch(request, Window::Whole, executor.lock(entity));
                let template = executor.template(&shape);
                let inputs = ReadInputs {
                    plan: self.plan,
                    parent_keys: keys,
                };
                let binds = binds(template.read_placeholders(), &inputs);
                (entity, template, binds)
            })
            .collect();
        let mut result_sets = executor.execute(requests).await?.into_iter();
        let mut gathered = gathered.into_iter();
        for fetch in depth {
            let planned = self.plan.fetch(fetch);
            let parent = planned.parent.unwrap_or_else(|| unreachable!());
            let (rows, sources, arrival) = if planned.request.is_some() {
                let navigation = tree.arrived_by(planned.tree_position);
                let navigation = navigation.unwrap_or_else(|| unreachable!());
                let (joined, keys) = gathered.next().unwrap_or_else(|| unreachable!());
                let (rows, unresolved) = if keys.is_empty() {
                    (FetchedRows(None), Vec::new())
                } else {
                    let returned = result_sets.next().unwrap_or_else(|| unreachable!());
                    let delivered = returned.len();
                    FetchedRows::of(self.model, returned, delivered)
                };
                self.invalidate(
                    parent,
                    &joined,
                    &rows,
                    navigation.target_field(),
                    unresolved,
                )?;
                let (picked, arrival) = attached(
                    &joined,
                    &rows,
                    (self.model, navigation.target_field()),
                    navigation.to_many(),
                )?;
                (rows, EntrySources::FetchedRowIndices(picked), arrival)
            } else {
                let (sources, arrival) = self.back_reference(fetch);
                (FetchedRows(None), sources, arrival)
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
            self.fetched_rows.push(rows);
            self.entry_sources.push(sources);
        }
        Ok(())
    }

    /// Gives the issue of each row of `rows` whose family tag is
    /// unresolved to every root whose entry of the parent fetch joins on
    /// that row's `target_field`.
    fn invalidate(
        &mut self,
        parent: u32,
        joined: &[Option<KeyValue>],
        rows: &FetchedRows,
        target_field: FieldPosition,
        unresolved: Vec<UnresolvedFamilyRow>,
    ) -> Result<(), Error> {
        for UnresolvedFamilyRow { row, issue } in unresolved {
            let key = rows
                .fetched_value(self.model, row as usize, target_field)
                .map_err(cell_refusal)?;
            let key = Some(KeyValue(key));
            for (entry, _) in joined.iter().enumerate().filter(|(_, held)| **held == key) {
                let root = self.roots[parent as usize][entry];
                self.invalidated.push((root, issue.clone()));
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
            matches!(sources, EntrySources::FetchedRowIndices(_)),
            "an Include Path ends at a back reference, so nothing is fetched below one"
        );
        let rows = sources.indices();
        let parent_rows = &self.fetched_rows[parent as usize];
        let joined: Vec<Option<KeyValue>> = rows
            .iter()
            .map(|row| {
                let concrete = parent_rows.concrete(row as usize).entity;
                if dormant || !planned.follows_from(concrete) {
                    return None;
                }
                parent_rows
                    .stored(self.model, row as usize, navigation.source_field())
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
        let grandparent_rows = &self.fetched_rows[grandparent as usize];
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
            EntrySources::GrandparentEntryIndices(IndexList::At(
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
    /// after it, `classified_roots` which of its roots no entry stands for,
    /// `preceding` how many roots its delivery handed out before them, and
    /// `edition` the selection it ran under.
    fn finish(
        mut self,
        (has_next, after_page): (bool, StreamAfterPage<Continuation>),
        (classified_roots, preceding): (Box<[ClassifiedRoot]>, u64),
        edition: ModelEdition,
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
        } = group_by_concrete(self.model, self.plan, &self.fetched_rows)?;
        let mut fetched_entries: Vec<FetchedEntries> = Vec::with_capacity(self.entry_sources.len());
        for (fetch, (sources, arrival)) in self
            .entry_sources
            .into_iter()
            .zip(self.arrivals)
            .enumerate()
        {
            let object_locations = match sources {
                EntrySources::FetchedRowIndices(rows) => {
                    let located = fetch_locations[fetch].as_ref();
                    located.unwrap_or_else(|| unreachable!()).picked(&rows)
                }
                EntrySources::GrandparentEntryIndices(entries) => {
                    let parent = self.plan.fetch(read_index(fetch)).parent;
                    let grandparent = parent.and_then(|parent| self.plan.fetch(parent).parent);
                    let grandparent = grandparent.unwrap_or_else(|| unreachable!());
                    fetched_entries[grandparent as usize]
                        .object_locations
                        .picked(&entries)
                }
            };
            fetched_entries.push(FetchedEntries {
                object_locations,
                arrival,
            });
        }
        let below = below(self.plan);
        let position_entries = merged(self.plan, &below, &concrete_rows, &fetched_entries);
        let mut graph = FetchedGraph {
            model: self.model.clone(),
            edition,
            includes: Arc::clone(self.plan.includes()),
            fetched_rows: self.fetched_rows,
            concrete_rows,
            position_entries,
            classified_roots,
            preceding,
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
struct FetchedEntries {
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
/// where each fetch's entry for it is: the paths an entry stands for differ
/// only where what they show cannot, since what an entry reaches and where
/// it is loaded follow from its object and those fetches alone. An entry reaches
/// every object a fetch below its fetches reached from it, each once, the
/// first fetch's in its order and then each later one's it lacks; and the
/// relationship is loaded at the entry where some such fetch follows from
/// it.
fn merged(
    plan: &ReadPlan,
    below: &[Vec<u32>],
    concrete_rows: &[ConcreteRows],
    fetches: &[FetchedEntries],
) -> Vec<TreePositionEntries> {
    let tree = plan.includes();
    let root = &fetches[0].object_locations;
    let mut object_locations = vec![root.clone()];
    let mut reached_by: Vec<Vec<Box<[EntryLocation]>>> = vec![
        (0..root.len())
            .map(|index| Box::from([EntryLocation { fetch: 0, index }]))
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
                    |&EntryLocation {
                         fetch: parent_fetch,
                         index: parent_entry,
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

/// Where one entry of a fetch is: the fetch, and the entry's index among
/// that fetch's entries.
#[derive(Debug, Clone, Copy)]
struct EntryLocation {
    fetch: u32,
    index: u32,
}

/// One tree position's entries while its fetches' entries are merged into
/// them: each entry's object and where the entry of each fetch that
/// delivered it is, and the targets of each parent entry merged so far.
#[derive(Default)]
struct MergedPosition {
    entries: Vec<ObjectLocation>,
    /// The entry of each object and set of fetches delivering it, the
    /// fetches in fetch order.
    entry_of: HashMap<(ObjectLocation, Box<[u32]>), u32>,
    reached_by: Vec<Box<[EntryLocation]>>,
    starts: Vec<u32>,
    targets: Vec<u32>,
    loaded: Vec<bool>,
}

impl MergedPosition {
    /// Attaches the next parent entry's targets: those each pair of
    /// `reading`, a fetch and the parent entry it follows from, reaches,
    /// each the entry of its object and the fetches that delivered it from
    /// there. `reading` names each fetch once, and a fetch reaches each
    /// object once from one parent entry. The relationship is loaded there
    /// where any fetch follows from it.
    fn attach(&mut self, fetches: &[FetchedEntries], reading: &[(u32, u32)]) {
        let deliveries = reading.iter().flat_map(|&(fetch, parent_entry)| {
            let held = &fetches[fetch as usize];
            let arrival = held.arrival.as_ref().unwrap_or_else(|| unreachable!());
            arrival.many(parent_entry).map(move |index| {
                let location = held.object_locations.location(index);
                (location, EntryLocation { fetch, index })
            })
        });
        let mut reached: Vec<(ObjectLocation, Vec<EntryLocation>)> = Vec::new();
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

    /// Each entry's object and where the entry of each fetch that delivered
    /// it is, and the related entries reaching them from the parent's.
    fn finished(
        self,
    ) -> (
        Vec<ObjectLocation>,
        Vec<Box<[EntryLocation]>>,
        RelatedEntries,
    ) {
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
/// each fetched row whose field `target` holds that value, in fetched
/// order, or the first of them where the relationship reaches one. The
/// fetch holds each parent entry's targets together.
fn attached(
    joined: &[Option<KeyValue>],
    rows: &FetchedRows,
    (model, target): (&DomainModel, FieldPosition),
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

/// Where `location` falls in arena order, then object order.
fn ordinal(location: ObjectLocation) -> (u32, u32) {
    (location.arena, location.object)
}
