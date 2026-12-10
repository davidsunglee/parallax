//! Read delivery: a planned read run on a connection, level by level, each
//! level's lock resolved from its entity's version source and the read's
//! origin, its cells read back as each member's declared type, and its rows
//! attached to the rows of the position they relate to.

use std::collections::{HashMap, HashSet};
use std::future::poll_fn;
use std::ops::Range;
use std::sync::Arc;
use std::task::Poll;

use crate::concurrency::{ReadLock, read_lock};
use crate::database_binding::ResolvedBinding;
use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityId, EntityMetadata, MemberPosition};
use crate::port::{
    Bind, PortConnection, PortError, PortFuture, ResultSet, ResultSetRow, Statement,
};
use crate::provenance::Origin;
use crate::read_planning::{Continuation, IncludeTree, Level, ReadPlan, Source};
use crate::sql::{StatementCache, StatementShape, StatementTemplate, Window};
use crate::value::{EntityRow, KeyValue, ObjectKey, Value};
use crate::value_types::ConversionError;

/// What a read fetched: each level's rows, the table of each entity they
/// are rows of, and the rows and edges of each include position.
pub struct FetchedGraph {
    model: DomainModel,
    includes: Arc<IncludeTree>,
    /// Each level's rows, in the plan's level order.
    levels: Vec<FetchedLevel>,
    tables: Vec<TableRows>,
    positions: Vec<PositionRows>,
    /// Whether a root follows the page the read delivered.
    has_next: bool,
    /// Where a stream continues after the page the read delivered.
    next: StreamNext,
}

/// What follows a stream page's roots.
enum StreamNext {
    /// Nothing: the stream is exhausted, or the read is no stream page.
    End,
    /// The page after the root this continuation names.
    After(Continuation),
    /// The refusal of two roots tied in the Continuation Order, which the
    /// stream reports once it has delivered the roots before them.
    Refused(Error),
}

/// What a stream delivers after one page's roots.
#[derive(Debug)]
pub enum Following {
    /// The page this plan reads.
    Page(ReadPlan),
    /// Nothing more.
    End,
    /// This refusal, once.
    Refused(Error),
}

/// One level's rows and the template that says where each member's cell
/// is, and how many of its rows the read keeps; none where the level issued
/// no statement.
struct FetchedLevel(Option<(Arc<StatementTemplate>, Box<dyn ResultSet>, usize)>);

impl FetchedLevel {
    fn answered(template: Arc<StatementTemplate>, rows: Box<dyn ResultSet>) -> Self {
        let kept = rows.len();
        Self(Some((template, rows, kept)))
    }

    /// The rows the read keeps.
    fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |(_, _, kept)| *kept)
    }

    /// The level keeping only its first `kept` rows, so that no row past
    /// them is decoded, published or followed below.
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

/// A row one level fetched: the level, and the row's index among its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Observation {
    level: u32,
    row: u32,
}

/// One entity's table: an observation of each of its rows.
struct TableRows {
    entity: EntityId,
    rows: Observed,
}

enum Observed {
    /// Every row the level at this index fetched, in fetched order: the
    /// table of an entity one level alone reads.
    Level(usize),
    /// One observation of each logical row, or of each unequal observation
    /// of one, in the order the levels fetched them.
    Picked(Box<[Observation]>),
}

impl TableRows {
    fn len(&self, levels: &[FetchedLevel]) -> usize {
        match &self.rows {
            Observed::Level(level) => levels[*level].len(),
            Observed::Picked(rows) => rows.len(),
        }
    }

    /// The observation the table holds as its row at `row`.
    fn at(&self, row: u32) -> Observation {
        match &self.rows {
            Observed::Level(level) => Observation {
                level: row_index(*level),
                row,
            },
            Observed::Picked(rows) => rows[row as usize],
        }
    }
}

/// The rows of one entity a read fetched, which one table holds.
#[derive(Clone, Copy)]
pub struct FetchedTable<'f> {
    graph: &'f FetchedGraph,
    table: &'f TableRows,
}

impl<'f> FetchedTable<'f> {
    #[must_use]
    pub fn entity(&self) -> EntityId {
        self.table.entity
    }

    /// Each row's members, in table order.
    pub fn rows(&self) -> impl Iterator<Item = MemberCells<'f>> + use<'f> {
        let graph = self.graph;
        let table = self.table;
        let entity = graph.model.entity_by_id(table.entity);
        (0..table.len(&graph.levels)).map(move |row| {
            let Observation { level, row } = table.at(row_index(row));
            graph.levels[level as usize].members(entity, row as usize)
        })
    }
}

impl FetchedGraph {
    /// Each entity's table, in the order the read first reached it.
    pub fn tables(&self) -> impl ExactSizeIterator<Item = FetchedTable<'_>> {
        self.tables
            .iter()
            .map(|table| FetchedTable { graph: self, table })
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

    /// What a stream delivers after the page this read fetched, whose plan
    /// was `plan`: the page after its last root, nothing, or the refusal of
    /// a tie it found. A read that is no stream page is followed by nothing.
    #[must_use]
    pub fn following(&self, plan: ReadPlan) -> Following {
        match &self.next {
            StreamNext::End => Following::End,
            StreamNext::After(continuation) => {
                Following::Page(plan.continued(continuation.clone()))
            }
            StreamNext::Refused(refusal) => Following::Refused(refusal.clone()),
        }
    }

    /// The rows and edges of each include position, by position.
    #[must_use]
    pub fn into_positions(self) -> Box<[PositionRows]> {
        self.positions.into()
    }
}

/// The rows an include position holds, as rows of its entity's table, and
/// the edges of each relationship the position includes.
#[derive(Debug)]
pub struct PositionRows {
    table: u32,
    rows: RowList,
    /// The edges of each relationship the position includes, in the order
    /// the include tree lists them.
    edges: Box<[Edges]>,
}

/// Rows of a table, or of a level while it is fetched.
#[derive(Debug)]
enum RowList {
    /// The first rows, in order.
    Whole(u32),
    /// The rows at these indices.
    Picked(Box<[u32]>),
}

impl RowList {
    fn len(&self) -> u32 {
        match self {
            Self::Whole(rows) => *rows,
            Self::Picked(rows) => row_index(rows.len()),
        }
    }

    /// The row the list holds at `index`.
    fn at(&self, index: u32) -> u32 {
        match self {
            Self::Whole(_) => index,
            Self::Picked(rows) => rows[index as usize],
        }
    }

    /// The rows the list holds, in its order.
    fn rows(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.len()).map(|index| self.at(index))
    }
}

impl PositionRows {
    /// The position of a read that includes nothing, holding the `rows`
    /// rows of the first table.
    #[must_use]
    pub fn flat(rows: u32) -> Self {
        Self {
            table: 0,
            rows: RowList::Whole(rows),
            edges: Box::default(),
        }
    }

    /// How many rows the position holds.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.rows.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The table that holds the position's rows, by its index among the
    /// read's tables.
    #[must_use]
    pub fn table(&self) -> usize {
        self.table as usize
    }

    /// The row of the table that the position's row at `index` is.
    #[must_use]
    pub fn row(&self, index: u32) -> u32 {
        self.rows.at(index)
    }

    /// The edges of the included relationship at `index`, in the order the
    /// include tree lists the position's.
    #[must_use]
    pub fn edges(&self, index: usize) -> &Edges {
        &self.edges[index]
    }
}

/// The edges of one included relationship, from each row of the position
/// that includes it to rows of the position it reaches. The child position
/// holds each row's targets together, so the edges are where each row's
/// run of targets starts, and where the last ends.
#[derive(Debug)]
pub struct Edges(Box<[u32]>);

impl Edges {
    /// The row of the child position that the row at `row` reaches through
    /// a to-one relationship; none where it reaches none.
    #[must_use]
    pub fn one(&self, row: u32) -> Option<u32> {
        let targets = self.many(row);
        (targets.start < targets.end).then_some(targets.start)
    }

    /// The rows of the child position that the row at `row` reaches, in
    /// the relationship's declared order.
    #[must_use]
    pub fn many(&self, row: u32) -> Range<u32> {
        self.0[row as usize]..self.0[row as usize + 1]
    }

    /// How many rows of the position that includes the relationship the
    /// edges start from.
    fn sources(&self) -> u32 {
        row_index(self.0.len() - 1)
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

/// A row's index, below the count a read admits.
fn row_index(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

/// What a read's statements are rendered and run with: the connection,
/// the model, the statements rendered for it, the binding placing it, and
/// whether the read locks as a writable attempt's does.
struct Reading<'r> {
    connection: &'r dyn PortConnection,
    model: &'r DomainModel,
    statements: &'r StatementCache,
    binding: &'r ResolvedBinding,
    locked: bool,
    /// How many rows the read's statements fetched so far.
    fetched: usize,
}

impl Reading<'_> {
    fn template(&self, shape: &StatementShape) -> Arc<StatementTemplate> {
        self.statements.template(shape, self.model, self.binding)
    }

    /// Runs the statement of each template with its binds, all of them polled
    /// together on the one connection and presented in the order given,
    /// refusing rows past what a snapshot indexes, so that no table of the
    /// read outgrows a `u32`. Each statement runs to its answer before the
    /// first failure among them is reported.
    async fn run(
        &mut self,
        requests: Vec<(Arc<StatementTemplate>, Vec<Bind>)>,
    ) -> Result<Vec<FetchedLevel>, Error> {
        let (templates, statements): (Vec<_>, Vec<_>) = requests
            .into_iter()
            .map(|(template, binds)| {
                let statement = Statement::new(Arc::clone(template.sql()), binds);
                (template, statement)
            })
            .unzip();
        let connection = self.connection;
        let answers = together(
            statements
                .iter()
                .map(|statement| connection.execute_rows(statement))
                .collect(),
        )
        .await;
        templates
            .into_iter()
            .zip(answers)
            .map(|(template, answer)| {
                let rows = answer?;
                self.fetched = self.fetched.saturating_add(rows.len());
                if u32::try_from(self.fetched).is_err() {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "read-too-large",
                        "a read fetched more rows than a snapshot holds",
                    ));
                }
                Ok(FetchedLevel::answered(template, rows))
            })
            .collect()
    }

    fn lock(&self, entity: EntityId) -> ReadLock {
        read_lock(self.locked, self.model.entity_by_id(entity))
    }
}

/// The answers of `futures`, each polled in turn until all have answered,
/// so that a connection receiving them pipelines them in their order.
async fn together<T>(futures: Vec<PortFuture<'_, T>>) -> Vec<Result<T, PortError>> {
    let mut pending: Vec<Option<PortFuture<'_, T>>> = futures.into_iter().map(Some).collect();
    let mut answers: Vec<Option<Result<T, PortError>>> = pending.iter().map(|_| None).collect();
    poll_fn(|context| {
        let mut waiting = false;
        for (future, answer) in pending.iter_mut().zip(answers.iter_mut()) {
            if let Some(polled) = future {
                match polled.as_mut().poll(context) {
                    Poll::Ready(answered) => {
                        *answer = Some(answered);
                        *future = None;
                    }
                    Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    answers
        .into_iter()
        .map(|answer| answer.unwrap_or_else(|| unreachable!()))
        .collect()
}

/// What a position holds while its read runs: rows of the level at
/// `level`, by their index among its rows, or for a back reference, which
/// no level reads, rows of its parent's parent position, by their index
/// among that position's rows.
struct Held {
    level: Option<usize>,
    rows: RowList,
}

/// Runs `plan` on `connection` with the statements `statements` renders
/// for `model` placed by `binding`, each level locking as `origin` and its
/// entity's version source require: the root statement, then the include
/// levels one depth at a time, those of one depth polled together. A level
/// issues one statement over the distinct values its parent rows join on,
/// and none where they join on none; a back reference issues none. A page
/// drops its lookahead root before any level below the root, and a page
/// the query's cap leaves empty issues no statement. A stream page also
/// drops every root from the first two its coordinates tie, and keeps
/// where the next page resumes.
pub(crate) async fn read(
    connection: &dyn PortConnection,
    plan: &ReadPlan,
    origin: Origin,
    (model, statements, binding): (&DomainModel, &StatementCache, &ResolvedBinding),
) -> Result<FetchedGraph, Error> {
    let mut reading = Reading {
        connection,
        model,
        statements,
        binding,
        locked: matches!(origin, Origin::TxnAttempt(_)),
        fetched: 0,
    };
    refuse_locking_delivery(plan, model, origin)?;
    let tree = plan.includes();
    let root = if plan.reads_roots() {
        let shape = StatementShape::read(plan, reading.lock(plan.levels()[0].entity));
        let template = reading.template(&shape);
        let binds = plan.binds(template.read_binds());
        let mut answers = reading.run(vec![(template, binds)]).await?;
        answers.pop().unwrap_or_else(|| unreachable!())
    } else {
        FetchedLevel(None)
    };
    if plan.single() && root.len() > 1 {
        return Err(Error::new(
            ErrorKind::TooManyResults,
            "too-many-results-found",
            "the query selected more than one row where it asked for one",
        ));
    }
    let returned = root.len();
    let (kept, next) = if plan.streamed_delivery() {
        let preceding = plan.continuation().map_or(0, |after| after.delivered);
        streamed(model, plan, &root, preceding)?
    } else {
        (plan.kept(returned), StreamNext::End)
    };
    let root = root.keep(kept);
    let has_next = root.len() < returned;
    let mut fetch = Fetch {
        model,
        plan,
        held: vec![Held {
            level: Some(0),
            rows: RowList::Whole(row_index(root.len())),
        }],
        fetched: vec![root],
        edges: (0..tree.len())
            .map(|position| tree.included(position).map(|_| None).collect())
            .collect(),
    };
    for depth in tree.depths() {
        fetch.depth(&mut reading, depth).await?;
    }
    fetch.graph(has_next, next)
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
    root: &FetchedLevel,
    preceding: u64,
) -> Result<(usize, StreamNext), Error> {
    let level = &plan.levels()[0];
    let entity = model.entity_by_id(level.entity);
    let ordered: Vec<MemberPosition> = level.order.iter().map(|term| term.member).collect();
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
        return Ok((kept, StreamNext::Refused(refusal)));
    }
    let kept = plan.kept(coordinates.len());
    let next = if kept < coordinates.len() {
        StreamNext::After(Continuation {
            delivered: delivered(kept),
            coordinate: coordinates[kept - 1].clone(),
        })
    } else {
        StreamNext::End
    };
    Ok((kept, next))
}

/// Refuses a page or a stream that a writable attempt would read under a
/// shared lock, before the read issues anything: a locking page needs a
/// statement form of its own, which Parallax does not build yet.
///
/// # Errors
///
/// A [`ErrorKind::Usage`] error for such a delivery.
pub(crate) fn refuse_locking_delivery(
    plan: &ReadPlan,
    model: &DomainModel,
    origin: Origin,
) -> Result<(), Error> {
    let entity = model.entity_by_id(plan.levels()[0].entity);
    let locked = matches!(origin, Origin::TxnAttempt(_));
    let delivery = if plan.paged_delivery() {
        "a page"
    } else if plan.streamed_delivery() {
        "a stream"
    } else {
        return Ok(());
    };
    if read_lock(locked, entity) == ReadLock::Shared {
        return Err(Error::new(
            ErrorKind::Usage,
            "query-feature-unsupported",
            format!(
                "{delivery} of {}, which a writable transaction reads under a shared lock, is \
                 not built yet: read it in a read-only transaction or outside one",
                entity.identity()
            ),
        ));
    }
    Ok(())
}

/// A read under way: each level's rows so far, what each position holds,
/// and the edges of each relationship it includes, once attached.
struct Fetch<'p> {
    model: &'p DomainModel,
    plan: &'p ReadPlan,
    fetched: Vec<FetchedLevel>,
    held: Vec<Held>,
    edges: Vec<Vec<Option<Edges>>>,
}

impl Fetch<'_> {
    /// Fetches and attaches the positions `depth` spans, whose parents are
    /// attached: the statements of their levels polled together, in
    /// position order.
    async fn depth(&mut self, reading: &mut Reading<'_>, depth: Range<u32>) -> Result<(), Error> {
        let tree = self.plan.includes();
        let levels = self.plan.levels();
        let read: Vec<&Level> = depth
            .clone()
            .filter_map(|position| match tree.source(position) {
                Source::Level(index) => Some(&levels[index]),
                Source::BackReference => None,
            })
            .collect();
        let gathered = read
            .iter()
            .map(|level| gather(self.model, tree, level, (&self.held, &self.fetched)))
            .collect::<Result<Vec<_>, _>>()?;
        let requests = read
            .iter()
            .zip(&gathered)
            .filter(|(_, (_, keys))| !keys.is_empty())
            .map(|(level, (_, keys))| {
                let parent = level.parent.unwrap_or_else(|| unreachable!());
                let shape = StatementShape::level(level, Window::Whole, reading.lock(level.entity));
                (
                    reading.template(&shape),
                    vec![Bind::Array(parent.key_type, keys.clone())],
                )
            })
            .collect();
        let mut answers = reading.run(requests).await?.into_iter();
        let mut gathered = gathered.into_iter();
        for position in depth {
            let (parent, included) = tree.parent(position).unwrap_or_else(|| unreachable!());
            let (held, runs) = match tree.source(position) {
                Source::Level(index) => {
                    let level = &levels[index];
                    let join = level.parent.unwrap_or_else(|| unreachable!());
                    let (joined, keys) = gathered.next().unwrap_or_else(|| unreachable!());
                    let rows = if keys.is_empty() {
                        FetchedLevel(None)
                    } else {
                        answers.next().unwrap_or_else(|| unreachable!())
                    };
                    let (picked, runs) = attached(
                        &joined,
                        &rows,
                        (self.model.entity_by_id(level.entity), join.target),
                        join.to_many,
                    )?;
                    self.fetched.push(rows);
                    let held = Held {
                        level: Some(index),
                        rows: picked,
                    };
                    (held, runs)
                }
                Source::BackReference => self.back_reference(parent),
            };
            self.edges[parent as usize][included] = Some(runs);
            self.held.push(held);
        }
        Ok(())
    }

    /// What a back reference below `parent` holds, and its edges from
    /// `parent`: for each row of `parent`, the row of `parent`'s own parent
    /// that reached it.
    fn back_reference(&self, parent: u32) -> (Held, Edges) {
        let tree = self.plan.includes();
        let (grandparent, through) = tree.parent(parent).unwrap_or_else(|| unreachable!());
        let arrived = &self.edges[grandparent as usize][through];
        let arrived = arrived.as_ref().unwrap_or_else(|| unreachable!());
        let reached: Box<[u32]> = (0..arrived.sources())
            .flat_map(|row| arrived.many(row).map(move |_| row))
            .collect();
        let runs = Edges((0..=row_index(reached.len())).collect());
        let held = Held {
            level: None,
            rows: RowList::Picked(reached),
        };
        (held, runs)
    }

    /// The graph the read fetched, each position's rows placed in its
    /// entity's table, refused where one root reaches unequal observations
    /// of one row; `has_next` says whether a root follows its page, and
    /// `next` what a stream delivers after it.
    fn graph(self, has_next: bool, next: StreamNext) -> Result<FetchedGraph, Error> {
        let Tabled {
            tables,
            placed,
            conflicts,
        } = tabled(self.model, self.plan, &self.fetched)?;
        let tree = self.plan.includes();
        let mut positions: Vec<PositionRows> = Vec::with_capacity(self.held.len());
        for (position, (Held { level, rows }, edges)) in
            self.held.into_iter().zip(self.edges).enumerate()
        {
            let (table, rows) = if let Some(level) = level {
                let Placed { table, map } = &placed[level];
                let rows = match map {
                    None => rows,
                    Some(map) => {
                        RowList::Picked(rows.rows().map(|row| map[row as usize]).collect())
                    }
                };
                (*table, rows)
            } else {
                let parent = tree.parent(row_index(position));
                let of = parent.and_then(|(parent, _)| tree.parent(parent));
                let of = &positions[of.unwrap_or_else(|| unreachable!()).0 as usize];
                let rows = rows.rows().map(|row| of.row(row)).collect();
                (of.table, RowList::Picked(rows))
            };
            positions.push(PositionRows {
                table,
                rows,
                edges: edges
                    .into_iter()
                    .map(|edges| edges.unwrap_or_else(|| unreachable!()))
                    .collect(),
            });
        }
        let graph = FetchedGraph {
            model: self.model.clone(),
            includes: Arc::clone(self.plan.includes()),
            levels: self.fetched,
            tables,
            positions,
            has_next,
            next,
        };
        graph.refuse_conflicts(&conflicts)?;
        Ok(graph)
    }
}

/// The value each row of `level`'s parent position joins on, none where it
/// holds a null, and the distinct values among them in first-seen order.
fn gather(
    model: &DomainModel,
    tree: &IncludeTree,
    level: &Level,
    (held, fetched): (&[Held], &[FetchedLevel]),
) -> Result<(Vec<Option<KeyValue>>, Vec<Value>), Error> {
    let join = level.parent.unwrap_or_else(|| unreachable!());
    // An Include Path ends at a back reference, so no level reads below one.
    let Held { level, rows } = &held[join.position as usize];
    let parent = level.unwrap_or_else(|| unreachable!());
    let entity = model.entity_by_id(tree.entity(join.position));
    let joined: Vec<Option<KeyValue>> = rows
        .rows()
        .map(|row| {
            fetched[parent]
                .value(entity, row as usize, join.source)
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

/// The rows of a level that its position holds, and the edges reaching
/// them from each parent row, which joins on the value `joined` holds for
/// it: each level row whose member `target` holds that value, in fetched
/// order, or the first of them where the relationship reaches one. The
/// position holds each parent row's targets together.
fn attached(
    joined: &[Option<KeyValue>],
    rows: &FetchedLevel,
    (entity, target): (EntityMetadata<'_>, MemberPosition),
    to_many: bool,
) -> Result<(RowList, Edges), Error> {
    let mut children: HashMap<KeyValue, Vec<u32>> = HashMap::new();
    for row in 0..rows.len() {
        let key = rows.value(entity, row, target)?;
        children
            .entry(KeyValue(key))
            .or_default()
            .push(row_index(row));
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
            row_index(held.len())
        }))
        .collect();
    Ok((RowList::Picked(held.into()), Edges(starts)))
}

/// The table holding a level's rows, and the table row each of them is;
/// none where the table is the level's rows in order.
struct Placed {
    table: u32,
    map: Option<Box<[u32]>>,
}

/// One logical row of a table that the read observed with unequal stored
/// values: its key, and the table row of each unequal observation.
struct Conflict {
    table: u32,
    key: ObjectKey,
    rows: Vec<u32>,
}

/// Each entity's table, in the order the read first reached it, where each
/// level's rows are placed in it, and the logical rows observed unequally.
struct Tabled {
    tables: Vec<TableRows>,
    placed: Vec<Placed>,
    conflicts: Vec<Conflict>,
}

/// The tables of the rows `fetched` holds, a level each of `plan`'s. A
/// table one level fills holds that level's rows; a table several levels
/// fill holds each logical row once, keyed as the entity's key members
/// are, except that unequal observations of one row are each held, and
/// each such row is a possible conflict.
fn tabled(model: &DomainModel, plan: &ReadPlan, fetched: &[FetchedLevel]) -> Result<Tabled, Error> {
    let mut entities: Vec<(EntityId, Vec<usize>)> = Vec::new();
    for (index, level) in plan.levels().iter().enumerate() {
        match entities
            .iter_mut()
            .find(|(entity, _)| *entity == level.entity)
        {
            Some((_, levels)) => levels.push(index),
            None => entities.push((level.entity, vec![index])),
        }
    }
    let mut placed: Vec<Option<Placed>> = fetched.iter().map(|_| None).collect();
    let mut conflicts = Vec::new();
    let mut tables = Vec::with_capacity(entities.len());
    for (table, (entity, levels)) in entities.into_iter().enumerate() {
        let table = row_index(table);
        if let [level] = levels[..] {
            placed[level] = Some(Placed { table, map: None });
            tables.push(TableRows {
                entity,
                rows: Observed::Level(level),
            });
            continue;
        }
        let (observations, maps, unequal) =
            deduplicated(fetched, model.entity_by_id(entity), &levels)?;
        for (level, map) in levels.into_iter().zip(maps) {
            placed[level] = Some(Placed {
                table,
                map: Some(map),
            });
        }
        conflicts.extend(
            unequal
                .into_iter()
                .map(|(key, rows)| Conflict { table, key, rows }),
        );
        tables.push(TableRows {
            entity,
            rows: Observed::Picked(observations),
        });
    }
    conflicts.sort_by_key(|conflict| (conflict.table, conflict.rows[0]));
    Ok(Tabled {
        tables,
        placed: placed
            .into_iter()
            .map(|placed| placed.unwrap_or_else(|| unreachable!()))
            .collect(),
        conflicts,
    })
}

/// One observation of each logical row of `entity` that `levels` fetched,
/// or of each unequal observation of one, the table row each fetched row
/// of each level is, and the key and table rows of each logical row
/// observed unequally.
type Deduplicated = (
    Box<[Observation]>,
    Vec<Box<[u32]>>,
    Vec<(ObjectKey, Vec<u32>)>,
);

fn deduplicated(
    fetched: &[FetchedLevel],
    entity: EntityMetadata<'_>,
    levels: &[usize],
) -> Result<Deduplicated, Error> {
    let mut observations: Vec<Observation> = Vec::new();
    let mut keyed: HashMap<ObjectKey, Vec<u32>> = HashMap::new();
    let mut maps = Vec::with_capacity(levels.len());
    for &level in levels {
        let rows = &fetched[level];
        let mut map = Vec::with_capacity(rows.len());
        for row in 0..rows.len() {
            let key = ObjectKey::read(entity, |member| rows.value(entity, row, member))?;
            let observation = Observation {
                level: row_index(level),
                row: row_index(row),
            };
            let classes = keyed.entry(key).or_default();
            let class = equal(fetched, entity, &observations, classes, observation)?
                .unwrap_or_else(|| {
                    let class = row_index(observations.len());
                    observations.push(observation);
                    classes.push(class);
                    class
                });
            map.push(class);
        }
        maps.push(map.into());
    }
    let unequal = keyed
        .into_iter()
        .filter(|(_, rows)| rows.len() > 1)
        .collect();
    Ok((observations.into(), maps, unequal))
}

/// The first of `classes`, rows of `observations`, holding the stored
/// values `observation` holds.
fn equal(
    fetched: &[FetchedLevel],
    entity: EntityMetadata<'_>,
    observations: &[Observation],
    classes: &[u32],
    observation: Observation,
) -> Result<Option<u32>, Error> {
    for &class in classes {
        if differing(fetched, entity, observations[class as usize], observation)?.is_empty() {
            return Ok(Some(class));
        }
    }
    Ok(None)
}

/// The members whose stored values two observations of `entity` disagree
/// on, in member order.
fn differing(
    fetched: &[FetchedLevel],
    entity: EntityMetadata<'_>,
    left: Observation,
    right: Observation,
) -> Result<Vec<MemberPosition>, Error> {
    let value = |observation: Observation, member| {
        fetched[observation.level as usize].value(entity, observation.row as usize, member)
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
    fn refuse_conflicts(&self, conflicts: &[Conflict]) -> Result<(), Error> {
        if conflicts.is_empty() {
            return Ok(());
        }
        let grouped: HashMap<(u32, u32), usize> = conflicts
            .iter()
            .enumerate()
            .flat_map(|(group, conflict)| {
                conflict
                    .rows
                    .iter()
                    .map(move |&row| ((conflict.table, row), group))
            })
            .collect();
        for root in 0..self.positions[0].len() {
            let mut reached: Vec<Vec<u32>> = conflicts.iter().map(|_| Vec::new()).collect();
            let mut pending = vec![(0, root)];
            while let Some((position, row)) = pending.pop() {
                let rows = &self.positions[position as usize];
                if let Some(&group) = grouped.get(&(rows.table, rows.row(row))) {
                    reached[group].push(rows.row(row));
                }
                for (index, included) in self.includes.included(position).enumerate() {
                    pending.extend(
                        rows.edges(index)
                            .many(row)
                            .map(|target| (included.position, target)),
                    );
                }
            }
            let conflicting = reached
                .into_iter()
                .enumerate()
                .find_map(|(group, mut rows)| {
                    rows.sort_unstable();
                    rows.dedup();
                    (rows.len() > 1).then_some((group, rows))
                });
            if let Some((group, rows)) = conflicting {
                return Err(self.conflict(&conflicts[group], &rows)?);
            }
        }
        Ok(())
    }

    /// The refusal of a logical row whose unequal observations are the
    /// table rows `rows`, naming its key, the members the two of them first
    /// in stored-value order disagree on and where each was fetched, and
    /// none of their values. Which two it names is independent of the order
    /// rows arrive in and of the order Include Paths are stated in.
    fn conflict(&self, conflict: &Conflict, rows: &[u32]) -> Result<Error, Error> {
        let table = &self.tables[conflict.table as usize];
        let entity = self.model.entity_by_id(table.entity);
        let stored = |observation: Observation| {
            let level = &self.levels[observation.level as usize];
            (0..entity.attributes().count())
                .map(|member| {
                    level.value(
                        entity,
                        observation.row as usize,
                        MemberPosition::new(member),
                    )
                })
                .collect::<Result<Vec<_>, _>>()
        };
        let mut ordered = Vec::with_capacity(rows.len());
        for observation in rows.iter().map(|&row| table.at(row)) {
            let stored = stored(observation);
            ordered.push((format!("{:?}", stored?), observation.level, observation.row));
        }
        ordered.sort_unstable();
        let [left, right] = [&ordered[0], &ordered[1]].map(|(_, level, row)| Observation {
            level: *level,
            row: *row,
        });
        let members = differing(&self.levels, entity, left, right)?
            .into_iter()
            .map(|member| entity.member(member).name())
            .collect::<Vec<_>>()
            .join(", ");
        let mut fetched = [(left.level, left.row), (right.level, right.row)];
        fetched.sort_unstable();
        let [(left_level, left_row), (right_level, right_row)] = fetched;
        Ok(Error::new(
            ErrorKind::InvalidData,
            "snapshot-fetched-row-conflict",
            format!(
                "{} {}: the rows fetched at ({}, {}) and ({}, {}), each a level and its \
                 ordinal, hold unequal stored values for {members}",
                entity.identity(),
                conflict.key,
                left_level,
                left_row,
                right_level,
                right_row,
            ),
        ))
    }
}

#[cfg(test)]
mod tests;
