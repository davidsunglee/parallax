//! Read delivery: a planned read run on a connection, level by level, each
//! level's lock resolved from its entity's version source and the read's
//! origin, its cells read back as each member's declared type, and its rows
//! attached to the rows of the level they relate to.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use crate::concurrency::{ReadLock, read_lock};
use crate::database_binding::ResolvedBinding;
use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityId, EntityMetadata, MemberPosition};
use crate::port::{Bind, PortConnection, PortError, ResultSet, ResultSetRow, Statement};
use crate::provenance::Origin;
use crate::read_planning::{IncludeTree, ReadPlan};
use crate::sql::{StatementCache, StatementShape, StatementTemplate, Window};
use crate::value::{EntityRow, KeyValue, Value};
use crate::value_types::ConversionError;

/// What a read fetched: each level's rows, the table of each entity they
/// are rows of, and the rows and edges of each include position.
pub struct FetchedGraph {
    model: DomainModel,
    includes: Arc<IncludeTree>,
    /// Each level's rows, by the include position it reads.
    levels: Vec<FetchedLevel>,
    tables: Vec<TableLevels>,
    positions: Vec<PositionRows>,
}

/// One level's rows and the template that says where each member's cell
/// is; none where the level issued no statement.
struct FetchedLevel(Option<(Arc<StatementTemplate>, Box<dyn ResultSet>)>);

impl FetchedLevel {
    fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |(_, rows)| rows.len())
    }

    fn members<'f>(&'f self, entity: EntityMetadata<'f>, row: usize) -> MemberCells<'f> {
        let (template, rows) = self.0.as_ref().unwrap_or_else(|| unreachable!());
        MemberCells {
            row: rows.row(row),
            entity,
            cells: template.member_cells(),
            next: 0,
        }
    }

    /// The value of `member` in the row at `row`, read as its declared type.
    fn value(
        &self,
        entity: EntityMetadata<'_>,
        row: usize,
        member: MemberPosition,
    ) -> Result<Value, Error> {
        let (template, rows) = self.0.as_ref().unwrap_or_else(|| unreachable!());
        cell(rows.row(row), entity, template.member_cells(), member)
    }
}

/// One entity's table: the levels whose rows it holds, one after another.
struct TableLevels {
    entity: EntityId,
    levels: Vec<usize>,
}

/// The rows of one entity a read fetched, which one table holds.
#[derive(Clone, Copy)]
pub struct FetchedTable<'f> {
    graph: &'f FetchedGraph,
    table: &'f TableLevels,
}

impl<'f> FetchedTable<'f> {
    #[must_use]
    pub fn entity(&self) -> EntityId {
        self.table.entity
    }

    /// Each row's members, in table order.
    pub fn rows(&self) -> impl Iterator<Item = MemberCells<'f>> + use<'f> {
        let graph = self.graph;
        let entity = graph.model.entity_by_id(self.table.entity);
        self.table.levels.iter().flat_map(move |&level| {
            let fetched = &graph.levels[level];
            (0..fetched.len()).map(move |row| fetched.members(entity, row))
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
    /// Where the rows of the position's level start in its table.
    offset: u32,
    /// Each row of the position, as a row its level fetched.
    fetched: RowList,
    /// The edges of each relationship the position includes, in the order
    /// the include tree lists them.
    edges: Box<[Edges]>,
}

#[derive(Debug)]
enum RowList {
    /// Every row the level fetched, in fetched order.
    Whole(u32),
    /// The rows at these indices of those the level fetched.
    Picked(Box<[u32]>),
}

impl RowList {
    fn len(&self) -> u32 {
        match self {
            Self::Whole(rows) => *rows,
            Self::Picked(rows) => row_index(rows.len()),
        }
    }

    /// The row of its level that the list holds at `index`.
    fn at(&self, index: u32) -> u32 {
        match self {
            Self::Whole(_) => index,
            Self::Picked(rows) => rows[index as usize],
        }
    }

    /// The rows of its level the list holds, in its order.
    fn fetched(&self) -> impl Iterator<Item = u32> + '_ {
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
            offset: 0,
            fetched: RowList::Whole(rows),
            edges: Box::default(),
        }
    }

    /// How many rows the position holds.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.fetched.len()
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
        self.offset + self.fetched.at(index)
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
    /// Runs the statement of `shape` with `binds`, refusing rows past what
    /// a snapshot indexes, so that no table of the read outgrows a `u32`.
    async fn run(
        &mut self,
        shape: &StatementShape,
        binds: Vec<Bind>,
    ) -> Result<FetchedLevel, Error> {
        let template = self.statements.template(shape, self.model, self.binding);
        let statement = Statement::new(Arc::clone(template.sql()), binds);
        let rows = self.connection.execute_rows(&statement).await?;
        self.fetched = self.fetched.saturating_add(rows.len());
        if u32::try_from(self.fetched).is_err() {
            return Err(Error::new(
                ErrorKind::Usage,
                "read-too-large",
                "a read fetched more rows than a snapshot holds",
            ));
        }
        Ok(FetchedLevel(Some((template, rows))))
    }

    fn lock(&self, entity: EntityId) -> ReadLock {
        read_lock(self.locked, self.model.entity_by_id(entity))
    }
}

/// Runs `plan` on `connection` with the statements `statements` renders
/// for `model` placed by `binding`, each level locking as `origin` and its
/// entity's version source require: the root statement, then one statement
/// for each Include Path level over the distinct values its parent rows
/// join on, and none for a level whose parent rows join on none.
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
    let levels = plan.levels();
    let root_shape = StatementShape::read(plan, reading.lock(levels[0].entity));
    let root = reading.run(&root_shape, plan.binds()).await?;
    if plan.single() && root.len() > 1 {
        return Err(Error::new(
            ErrorKind::TooManyResults,
            "too-many-results-found",
            "the query selected more than one row where it asked for one",
        ));
    }
    let mut picked = vec![RowList::Whole(row_index(root.len()))];
    let mut fetched = vec![root];
    let mut edges: Vec<Vec<Edges>> = levels.iter().map(|_| Vec::new()).collect();
    for level in levels.iter().skip(1) {
        let parent = level.parent.unwrap_or_else(|| unreachable!());
        let parent_entity = model.entity_by_id(levels[parent.level].entity);
        let parent_rows = &fetched[parent.level];
        let joined: Vec<Option<KeyValue>> = picked[parent.level]
            .fetched()
            .map(|row| {
                parent_rows
                    .value(parent_entity, row as usize, parent.source)
                    .map(|value| (value != Value::Null).then_some(KeyValue(value)))
            })
            .collect::<Result<_, _>>()?;
        let mut seen = HashSet::new();
        let keys: Vec<Value> = joined
            .iter()
            .flatten()
            .filter(|key| seen.insert(*key))
            .map(|key| key.0.clone())
            .collect();
        let rows = if keys.is_empty() {
            FetchedLevel(None)
        } else {
            let shape = StatementShape::level(level, Window::Whole, reading.lock(level.entity));
            reading
                .run(&shape, vec![Bind::Array(parent.key_type, keys)])
                .await?
        };
        let (held, runs) = attached(
            &joined,
            &rows,
            (model.entity_by_id(level.entity), parent.target),
            parent.to_many,
        )?;
        edges[parent.level].push(runs);
        picked.push(held);
        fetched.push(rows);
    }
    let (tables, placed) = tabled(plan, &fetched);
    let positions = picked
        .into_iter()
        .zip(edges)
        .zip(placed)
        .map(
            |((fetched, edges), Placed { table, offset })| PositionRows {
                table,
                offset,
                fetched,
                edges: edges.into(),
            },
        )
        .collect();
    Ok(FetchedGraph {
        model: model.clone(),
        includes: Arc::clone(plan.includes()),
        levels: fetched,
        tables,
        positions,
    })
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

/// The table holding a level's rows, and where they start in it.
struct Placed {
    table: u32,
    offset: u32,
}

/// Each entity's table, and where each level's rows are placed.
fn tabled(plan: &ReadPlan, fetched: &[FetchedLevel]) -> (Vec<TableLevels>, Vec<Placed>) {
    let mut tables: Vec<TableLevels> = Vec::new();
    let mut lengths: Vec<usize> = Vec::new();
    let mut placed = Vec::with_capacity(fetched.len());
    for (index, level) in plan.levels().iter().enumerate() {
        let table = tables
            .iter()
            .position(|table| table.entity == level.entity)
            .unwrap_or_else(|| {
                tables.push(TableLevels {
                    entity: level.entity,
                    levels: Vec::new(),
                });
                lengths.push(0);
                tables.len() - 1
            });
        tables[table].levels.push(index);
        placed.push(Placed {
            table: row_index(table),
            offset: row_index(lengths[table]),
        });
        lengths[table] += fetched[index].len();
    }
    (tables, placed)
}

#[cfg(test)]
mod tests;
