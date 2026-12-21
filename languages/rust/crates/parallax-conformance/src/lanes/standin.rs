//! A stand-in for the database behind the public port, for the commands
//! that execute nothing: `compile`, and the run of a rejected write or
//! query. The
//! shipped `Database` API plans and renders through it exactly as it does
//! through a real adapter.
//!
//! It holds the rows a case's `given` state and its earlier writes leave,
//! and answers a read only with the rows a lane asked it to, since nothing
//! here evaluates SQL. A statement's affected-row count is the number of
//! rows it carries over its array binds, or one. A write answering
//! rows is a grouped effect, which answers the ordinal of each row it
//! carries.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use parallax::{EntityMetadata, NeutralType, Value};
use parallax_yaml_json::to_json;

use super::fixtures;
use crate::wire::Cell;
use parallax_core::{
    AcquisitionFuture, Bind, CellError, ConnectionSource, DatabaseAdapter, DatabaseAuthorization,
    DatabasePort, DeclaredRoutes, Dialect, NativeCell, PendingRelease, PortConnection, PortError,
    PortFuture, ReadPolicy, ReleaseOutcome, ResultSet, ResultSetRow, Statement, TaskId,
    TemporalBound, TransactionEnd, TxnMode, acquire_routed,
};

/// One row a case states: each field's cell by its name.
pub(crate) type Row = Vec<(String, Cell)>;

/// What the stand-in holds: each entity's rows, and the result sets queued
/// for the reads to come.
#[derive(Debug, Default)]
pub(crate) struct Standin {
    tables: Mutex<BTreeMap<String, Vec<Row>>>,
    answers: Mutex<VecDeque<Vec<Vec<Cell>>>>,
}

impl Standin {
    /// Adds `rows` to `entity`'s rows.
    pub(crate) fn insert(&self, entity: &str, rows: impl IntoIterator<Item = Row>) {
        self.tables
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(entity.to_owned())
            .or_default()
            .extend(rows);
    }

    /// Assigns each of `rows`' values to the row of `entity` whose `key`
    /// it names.
    pub(crate) fn amend(&self, entity: &str, key: &str, rows: &[Row]) {
        let mut tables = self.tables.lock().unwrap_or_else(PoisonError::into_inner);
        let stored = tables.entry(entity.to_owned()).or_default();
        for row in rows {
            if let Some(target) = stored
                .iter_mut()
                .find(|stored| value(stored, key) == value(row, key))
            {
                for (name, assigned) in row {
                    match target.iter_mut().find(|(stored, _)| stored == name) {
                        Some((_, held)) => *held = assigned.clone(),
                        None => target.push((name.clone(), assigned.clone())),
                    }
                }
            }
        }
    }

    /// Removes the rows of `entity` whose `key` one of `rows` names.
    pub(crate) fn delete(&self, entity: &str, key: &str, rows: &[Row]) {
        self.tables
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(entity.to_owned())
            .or_default()
            .retain(|stored| !rows.iter().any(|row| value(row, key) == value(stored, key)));
    }

    /// Queues, as the next read's result, the rows of `entity` whose `key`
    /// is one of `keys`, each laid out as a find of the entity selects its
    /// stored columns.
    pub(crate) fn answer(&self, entity: EntityMetadata<'_>, key: &str, keys: &[Value]) {
        let name = entity.identity().to_string();
        let selected: Vec<_> = entity.concretes().collect();
        let rows = self
            .tables
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&name)
            .map_or_else(Vec::new, |stored| {
                stored
                    .iter()
                    .filter(|row| {
                        value(row, key).is_some_and(|held| match held {
                            Cell::Value(held) => keys.contains(held),
                            Cell::End(_) | Cell::Document(_) => false,
                        })
                    })
                    .map(|row| {
                        let stored = fixtures::columns(entity, row);
                        entity.read_cells(&selected, entity, |column| {
                            stored
                                .iter()
                                .find(|(held, _)| held.name() == column.name())
                                .map_or(Cell::Value(Value::Null), |(_, cell)| cell.clone())
                        })
                    })
                    .collect()
            });
        self.queue(rows);
    }

    /// Queues `rows` as the next read's result.
    pub(crate) fn queue(&self, rows: Vec<Vec<Cell>>) {
        self.answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(rows);
    }

    fn next_answer(&self) -> Vec<Vec<Cell>> {
        self.answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_default()
    }
}

fn value<'r>(row: &'r [(String, Cell)], name: &str) -> Option<&'r Cell> {
    row.iter()
        .find(|(held, _)| held == name)
        .map(|(_, value)| value)
}

/// How many rows `statement` carries: one, or, where it spreads its rows
/// over arrays it unnests or matches with `any`, the length of its last
/// array bind. An array binding before them, such as the keys a document
/// merge removes, carries no row.
fn carried(statement: &Statement) -> usize {
    let spread = ["unnest(", "any("]
        .iter()
        .any(|form| statement.sql().contains(form));
    statement
        .binds()
        .iter()
        .rev()
        .filter(|_| spread)
        .find_map(|bind| match bind {
            Bind::Array(_, values) => Some(values.len()),
            Bind::TemporalBounds(bounds) => Some(bounds.len()),
            Bind::JsonArray(texts) => Some(texts.len()),
            Bind::Scalar(_) | Bind::TemporalBound(_) | Bind::Native(_) | Bind::Json(_) => None,
        })
        .unwrap_or(1)
}

/// The adapter whose connections answer from a [`Standin`].
pub(crate) struct StandinAdapter(pub(crate) Arc<Standin>);

impl DatabaseAdapter for StandinAdapter {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn open(&self, _: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>> {
        let port: Box<dyn DatabasePort> = Box::new(StandinPort(Arc::clone(&self.0)));
        Box::pin(async move { Ok(port) })
    }
}

struct StandinPort(Arc<Standin>);

impl DatabasePort for StandinPort {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        DeclaredRoutes { reader: None }
    }

    fn login_identity(&self) -> Arc<str> {
        "standin".into()
    }

    fn login_source(&self) -> Arc<dyn ConnectionSource> {
        Arc::new(StandinSource(Arc::clone(&self.0)))
    }

    fn principal_source(
        &self,
        _: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError> {
        Ok(self.login_source())
    }

    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        Box::pin(async { Ok(StandinConnection::over(&self.0)) })
    }

    fn current_task(&self) -> Option<TaskId> {
        tokio::task::try_id()
            .and_then(|id| id.to_string().parse().ok())
            .map(TaskId::new)
    }

    fn wait(&self, _: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }

    fn close(&self) {}
}

struct StandinSource(Arc<Standin>);

impl ConnectionSource for StandinSource {
    fn acquire(&self, policy: ReadPolicy, _: Option<TxnMode>) -> AcquisitionFuture<'_> {
        Box::pin(acquire_routed(policy, Duration::MAX, |_| async {
            Ok(StandinConnection::over(&self.0))
        }))
    }
}

struct StandinConnection(Arc<Standin>);

impl StandinConnection {
    fn over(standin: &Arc<Standin>) -> Box<dyn PortConnection> {
        Box::new(Self(Arc::clone(standin)))
    }
}

impl PortConnection for StandinConnection {
    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        let sql = statement.sql();
        let rows = if sql.starts_with("select") || sql.starts_with("with ") {
            self.0.next_answer()
        } else {
            (1..=carried(statement))
                .map(|ordinal| {
                    vec![Cell::Value(Value::Int64(
                        i64::try_from(ordinal).unwrap_or(i64::MAX),
                    ))]
                })
                .collect()
        };
        let rows: Box<dyn ResultSet> =
            Box::new(Answered(rows.into_iter().map(AnsweredRow::new).collect()));
        Box::pin(async move { Ok(rows) })
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        let carried = carried(statement);
        Box::pin(async move { Ok(u64::try_from(carried).unwrap_or(u64::MAX)) })
    }

    fn release(self: Box<Self>) -> PendingRelease {
        PendingRelease::settled(ReleaseOutcome::Returned)
    }

    fn finish(self: Box<Self>, _: TransactionEnd) -> PortFuture<'static, PendingRelease> {
        Box::pin(async { Ok(self.release()) })
    }
}

struct Answered(Vec<AnsweredRow>);

impl ResultSet for Answered {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn row(&self, index: usize) -> &dyn ResultSetRow {
        &self.0[index]
    }
}

/// A row's cells, with each stored document's JSON text beside it.
struct AnsweredRow(Vec<(Cell, Option<String>)>);

impl AnsweredRow {
    fn new(cells: Vec<Cell>) -> Self {
        Self(
            cells
                .into_iter()
                .map(|cell| {
                    let text = match &cell {
                        Cell::Document(document) => to_json(document)
                            .ok()
                            .map(|text| text.trim_end().to_owned()),
                        Cell::Value(_) | Cell::End(_) => None,
                    };
                    (cell, text)
                })
                .collect(),
        )
    }

    fn cell(&self, column: usize, neutral_type: NeutralType) -> Result<&Cell, CellError> {
        self.0.get(column).map(|(cell, _)| cell).ok_or_else(|| {
            CellError::new(column, neutral_type, "the stand-in answered no such column")
        })
    }
}

impl ResultSetRow for AnsweredRow {
    fn width(&self) -> usize {
        self.0.len()
    }

    /// The cell's value, a finite axis end's instant included; an open end
    /// is no ordinary value, as no server's codec reads one as an instant.
    fn value(&self, column: usize, neutral_type: NeutralType) -> Result<Value, CellError> {
        match self.cell(column, neutral_type)? {
            Cell::Value(value) => Ok(value.clone()),
            Cell::End(TemporalBound::At(instant)) => Ok(Value::Timestamp(*instant)),
            Cell::End(TemporalBound::Infinity) => Err(CellError::new(
                column,
                neutral_type,
                "the stand-in holds an open axis end, which is no instant",
            )),
            Cell::Document(_) => Err(CellError::new(
                column,
                neutral_type,
                "the stand-in holds a document, which is no scalar",
            )),
        }
    }

    fn temporal_bound(&self, column: usize) -> Result<Option<TemporalBound>, CellError> {
        match self.cell(column, NeutralType::Timestamp)? {
            Cell::End(end) => Ok(Some(*end)),
            Cell::Value(Value::Timestamp(instant)) => Ok(Some(TemporalBound::At(*instant))),
            Cell::Value(Value::Null) => Ok(None),
            Cell::Value(_) | Cell::Document(_) => Err(CellError::new(
                column,
                NeutralType::Timestamp,
                "the stand-in answered no axis end",
            )),
        }
    }

    fn json(&self, column: usize) -> Result<Option<&str>, CellError> {
        match self.0.get(column) {
            Some((Cell::Value(Value::Null), _)) => Ok(None),
            Some((Cell::Document(_), Some(text))) => Ok(Some(text)),
            _ => Err(CellError::new(
                column,
                NeutralType::String,
                "the stand-in answered no document here",
            )),
        }
    }

    fn native(&self, _: usize) -> Option<NativeCell> {
        None
    }
}

/// An adapter whose connections fail every statement, for a run that must
/// end before any SQL. A transaction begins and ends on them, so a write
/// meets every judgment it would meet before its first statement.
pub(crate) struct Refusing;

impl DatabaseAdapter for Refusing {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn open(&self, _: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>> {
        Box::pin(async { Ok(Box::new(RefusingPort) as Box<dyn DatabasePort>) })
    }
}

struct RefusingPort;

impl DatabasePort for RefusingPort {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        DeclaredRoutes { reader: None }
    }

    fn login_identity(&self) -> Arc<str> {
        "refusing".into()
    }

    fn login_source(&self) -> Arc<dyn ConnectionSource> {
        Arc::new(RefusingSource)
    }

    fn principal_source(
        &self,
        _: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError> {
        Ok(self.login_source())
    }

    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        Box::pin(async { Ok(Box::new(RefusingConnection) as Box<dyn PortConnection>) })
    }

    fn current_task(&self) -> Option<TaskId> {
        None
    }

    fn wait(&self, _: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }

    fn close(&self) {}
}

struct RefusingSource;

impl ConnectionSource for RefusingSource {
    fn acquire(&self, policy: ReadPolicy, _: Option<TxnMode>) -> AcquisitionFuture<'_> {
        Box::pin(acquire_routed(policy, Duration::MAX, |_| async {
            Ok(Box::new(RefusingConnection) as Box<dyn PortConnection>)
        }))
    }
}

struct RefusingConnection;

impl RefusingConnection {
    fn refused() -> PortError {
        PortError::Cell(CellError::new(
            0,
            NeutralType::Boolean,
            "a run that ends before any SQL presented a statement",
        ))
    }
}

impl PortConnection for RefusingConnection {
    fn execute_rows<'a>(&'a self, _: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        Box::pin(async { Err(Self::refused()) })
    }

    fn execute_count<'a>(&'a self, _: &'a Statement) -> PortFuture<'a, u64> {
        Box::pin(async { Err(Self::refused()) })
    }

    fn release(self: Box<Self>) -> PendingRelease {
        PendingRelease::settled(ReleaseOutcome::Returned)
    }

    fn finish(self: Box<Self>, _: TransactionEnd) -> PortFuture<'static, PendingRelease> {
        Box::pin(async { Ok(self.release()) })
    }
}
