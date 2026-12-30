//! The database port: the execution and lifetime interface the engine reaches
//! an adapter through. Only adapter crates implement it.

mod error;
mod pool_metrics;
mod release;
mod resource_report;
mod route_selection;

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::dialect::Dialect;
use crate::temporal_read::TemporalBound;
use crate::value::{NeutralType, Value};

pub use error::{
    AuthorizationError, CellError, ConfigurationError, ConnectionAcquisitionError,
    ConnectionAcquisitionReason, DatabaseStartupError, DatabaseStartupPhase, PortError,
    RouteFailure,
};
pub use pool_metrics::{PoolMetrics, PoolMetricsSource, PoolPurpose, PoolSample};
pub use release::{
    CleanupCode, CleanupIssue, CleanupPhase, ConnectionReleaseDisposition,
    ConnectionReleaseOutcome, ConnectionReleaseSettlement, EndedTransaction, EndingFuture,
    PendingConnectionRelease,
};
pub use resource_report::{CleanupOccasion, ResourceReport, ResourceReportSink};
pub use route_selection::{
    DeclaredRoutes, FallbackReason, ReadPolicy, Route, RouteCapabilities, RouteReadiness,
    RouteSelection, RouteStep, RoutedConnection, RoutedConnectionFailure, acquire_routed,
};

/// The future of a port call.
pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, PortError>> + Send + 'a>>;

/// The future of an acquisition from a [`ConnectionSource`].
pub type ConnectionAcquisitionFuture<'a> =
    Pin<Box<dyn Future<Output = Result<RoutedConnection, RoutedConnectionFailure>> + Send + 'a>>;

/// The future of an ordered write invocation, which reports every failure in
/// its result.
pub type OrderedWriteFuture<'a> = Pin<Box<dyn Future<Output = OrderedWriteResult> + Send + 'a>>;

/// An adapter's configuration: immutable, holding no resource, and opening an
/// independent runtime each time.
pub trait DatabaseAdapter: Send + Sync {
    /// The dialect every statement this adapter executes is spelled in,
    /// answered without a connection.
    fn dialect(&self) -> &'static Dialect;

    /// A runtime that has proved each route it declares can execute, the
    /// writer first and within one budget: it acquired a connection, read a
    /// value and its login back through it and released it, and the reader's
    /// login is the writer's. An open that fails publishes nothing and
    /// releases what it took on every route. Each connection keeps at most
    /// `prepared_statements` statements prepared on the server.
    ///
    /// The runtime reports to `sink` what a release meets that no caller is
    /// told of, and that a route's proof was deferred and then how it ended,
    /// each once. What releasing the connection of a failed readiness proof met
    /// is on the [`DatabaseStartupError`] alone, which the caller reports. A
    /// reader whose proof is deferred fails no open, so the runtime reports
    /// its.
    fn open(
        &self,
        prepared_statements: NonZeroUsize,
        sink: ResourceReportSink,
    ) -> PortFuture<'_, Box<dyn DatabasePort>>;
}

/// A running adapter: the resource one database root owns.
pub trait DatabasePort: Send + Sync + 'static {
    fn dialect(&self) -> &'static Dialect;

    /// The routes the runtime serves, answered without I/O and never
    /// changing.
    fn declared_routes(&self) -> DeclaredRoutes;

    /// The source of each pool the runtime keeps, the same objects each time
    /// and answered without I/O, or none where it keeps no pool.
    fn pool_metrics_sources(&self) -> Vec<Arc<dyn PoolMetricsSource>>;

    /// The login the server authenticated the runtime's connections as, read
    /// back as the runtime opened and answered without I/O.
    fn login_identity(&self) -> Arc<str>;

    /// The source of connections for work running under
    /// [`DatabasePort::login_identity`]. Binding it performs no I/O.
    fn login_source(&self) -> Arc<dyn ConnectionSource>;

    /// The source of connections for work running under `authorization`.
    /// Binding it performs no I/O.
    ///
    /// # Errors
    ///
    /// [`PortError::Authorization`] for an authorization this adapter did not
    /// define.
    fn principal_source(
        &self,
        authorization: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError>;

    /// One single-use lease on the connection key reservations run on: one
    /// at a time, opened when first needed, apart from the connections a
    /// [`ConnectionSource`] leases, and under the deployment's login.
    /// It begins no transaction, so each statement commits on its own. One
    /// acquisition budget bounds the wait, the connection and every
    /// statement the lease runs: a statement that cannot answer within it
    /// fails as an acquisition timeout. Dropping the future gives up the
    /// caller's place and leaves nothing leased.
    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>>;

    /// The task of this adapter's async runtime being polled on the calling
    /// thread, or `None` for a poll outside any task it runs.
    fn current_task(&self) -> Option<TaskId>;

    /// Completes once `duration` has passed, on the adapter's own timer.
    /// Dropping the future stops the wait.
    fn wait(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;

    /// Stops admission, detaches the runtime's pool metrics sources and then
    /// releases what it holds idle, reporting what that meets as
    /// [`CleanupOccasion::Shutdown`]; a lease already handed out finishes its
    /// work. Closing twice changes nothing. A database root closes its port as
    /// it is dropped.
    fn close(&self);
}

/// What a principal may do at the database, in the terms of the adapter that
/// defines it. Nothing else reads it, and it never prints its content.
pub struct DatabaseAuthorization(Box<dyn Any + Send + Sync>);

impl DatabaseAuthorization {
    #[must_use]
    pub fn new<T: Any + Send + Sync>(authorization: T) -> Self {
        Self(Box::new(authorization))
    }

    /// The adapter's own value.
    ///
    /// # Errors
    ///
    /// The authorization unchanged, where it holds no `T`.
    pub fn downcast<T: Any>(self) -> Result<T, Self> {
        self.0
            .downcast()
            .map(|authorization| *authorization)
            .map_err(Self)
    }
}

impl fmt::Debug for DatabaseAuthorization {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DatabaseAuthorization(..)")
    }
}

/// The connections of one runtime, bound to the authority they run under. It
/// holds no connection, and acquires none once its runtime has closed.
pub trait ConnectionSource: Send + Sync {
    /// One single-use lease on a connection of a route `policy` requests,
    /// each of which the runtime declares, with a transaction open on it as
    /// `transaction` asks where one is asked for, which only
    /// [`PortConnection::finish`] ends. Applying its mode acquires no snapshot.
    /// [`acquire_routed`] says which route serves it.
    ///
    /// The source's authority holds from before the transaction opens until
    /// the lease is released. An acquisition under an authorization the server
    /// refuses fails as [`ConnectionAcquisitionReason::AuthorizationFailed`].
    ///
    /// The adapter's one acquisition budget bounds the wait, the connection,
    /// the authority's establishment and the transaction's opening, on every
    /// route tried. While a preferred reader is known to be unavailable, one
    /// acquisition at a time tries it and the others move on at once. An
    /// acquisition that fails, or whose future is dropped, leaves nothing
    /// leased, no transaction open and no authority behind; a failure reports
    /// its route and what releasing the connection it had taken established.
    fn acquire<'a>(
        &'a self,
        policy: ReadPolicy,
        transaction: Option<TransactionOpening<'a>>,
    ) -> ConnectionAcquisitionFuture<'a>;
}

/// One lease's execution access. Dropping it takes the same release path
/// [`PortConnection::release`] does.
///
/// Dropping an execution's future before the server answers leaves the lease
/// suspect, so its release disposes of the connection rather than reuse a
/// session whose statement may still run.
pub trait PortConnection: Send + Sync {
    /// Runs `statement`, whose answer is rows.
    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>>;

    /// Pipelines `statements`, one or more, each independent of the others and
    /// answering rows, and answers each one's rows in the order given.
    ///
    /// # Errors
    ///
    /// The first failure in that order, once every statement has run to its
    /// answer.
    fn execute_rows_pipeline<'a>(
        &'a self,
        statements: &'a [Statement],
    ) -> PortFuture<'a, Vec<Box<dyn ResultSet>>>;

    /// Runs `statement`, whose answer is the affected-row count.
    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64>;

    /// The connection's ordered write operation, or `None` where it holds
    /// none. The answer never changes while the connection is leased.
    fn ordered_write_transport(&self) -> Option<&dyn OrderedWriteTransport> {
        None
    }

    /// Inspects the connection, withdraws a principal's authorization while
    /// the connection can still be reused, disposes of it where it cannot or
    /// where the withdrawal fails, and hands it back. A connection whose
    /// transaction is still open is not idle, and is disposed of. The work
    /// starts before this returns and runs to its end whether or not the
    /// outcome is awaited.
    fn release(self: Box<Self>) -> PendingConnectionRelease;

    /// Ends the open transaction as `end` asks, then releases the connection
    /// as [`PortConnection::release`] does. The work starts before this
    /// returns and runs to completion whether or not the future is polled. The
    /// future answers once the transaction has ended, or could not be, and its
    /// release has started. A connection with an abandoned statement is
    /// disposed of without a transaction command, and its commit fails. A
    /// failed transaction command disposes of the connection.
    fn finish(self: Box<Self>, end: TransactionEnd) -> EndingFuture;
}

/// The operation of a connection that presents several writes to the database
/// in one invocation.
pub trait OrderedWriteTransport: Send + Sync {
    /// Presents `statements`, one or more, each answering the affected-row
    /// count, to the database in the order given, each fitting the dialect's
    /// bind limit on its own. No statement is ever presented twice.
    ///
    /// Dropping the future before it answers leaves the lease suspect, as
    /// dropping any other execution's does.
    fn execute_ordered_writes<'a>(&'a self, statements: &'a [Statement]) -> OrderedWriteFuture<'a>;
}

/// What an ordered write invocation established of the statements presented.
#[derive(Debug, Clone)]
pub enum OrderedWriteResult {
    /// The outcome of each statement, in the order presented. It says nothing
    /// of their success.
    Complete(Vec<StatementOutcome>),
    /// A transport failure ended the invocation early. The three parts divide
    /// the statements in the order presented.
    Interrupted {
        /// The outcome of each statement up to the first left unconfirmed.
        confirmed: Vec<StatementOutcome>,
        /// How many statements after those may or may not have run.
        unconfirmed_count: usize,
        /// How many statements after those the server was never sent.
        unsent_count: usize,
        /// The transport failure, which is no one statement's.
        error: PortError,
    },
}

impl OrderedWriteResult {
    /// The outcomes the result confirms, in the order presented.
    #[must_use]
    pub fn confirmed_outcomes(&self) -> &[StatementOutcome] {
        match self {
            Self::Complete(outcomes) => outcomes,
            Self::Interrupted { confirmed, .. } => confirmed,
        }
    }
}

/// What is confirmed of one statement of an ordered write invocation.
#[derive(Debug, Clone)]
pub enum StatementOutcome {
    /// It ran and affected this many rows.
    Affected(u64),
    /// It failed, with a failure of its own.
    Failed(PortError),
    /// It did not run, because an earlier statement of the invocation failed.
    NotExecuted,
}

impl StatementOutcome {
    /// The rows it affected, where it ran.
    pub(crate) fn affected(&self) -> Option<u64> {
        match self {
            Self::Affected(affected) => Some(*affected),
            Self::Failed(_) | Self::NotExecuted => None,
        }
    }
}

/// A task of an adapter's async runtime, distinct from every other task that
/// runtime runs at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskId(u64);

impl TaskId {
    #[must_use]
    pub const fn new(id: u64) -> Self {
        Self(id)
    }
}

/// Whether a transaction may write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessMode {
    ReadOnly,
    ReadWrite,
}

impl AccessMode {
    /// The mode as `m-db-port` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ReadWrite => "read-write",
        }
    }
}

/// An Isolation Level of core's portable vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IsolationLevel {
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

impl IsolationLevel {
    /// The level as `m-db-port` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ReadCommitted => "read-committed",
            Self::RepeatableRead => "repeatable-read",
            Self::Serializable => "serializable",
        }
    }
}

/// What a transaction begins in: its access mode and its isolation level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TransactionMode {
    pub access: AccessMode,
    pub isolation: IsolationLevel,
}

/// A transaction an acquisition opens on the connection it leases.
#[derive(Clone, Copy)]
pub struct TransactionOpening<'a> {
    pub mode: TransactionMode,
    /// Called on each route tried, once its connection is ready but for the
    /// transaction and before the transaction is asked for. It never blocks.
    pub checked_out: &'a (dyn Fn() + Sync),
}

impl From<TransactionMode> for TransactionOpening<'_> {
    /// The opening of a transaction in `mode` that tells nobody when its
    /// connection was checked out.
    fn from(mode: TransactionMode) -> Self {
        Self {
            mode,
            checked_out: &|| {},
        }
    }
}

/// How a transaction ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionEnd {
    Commit,
    Rollback,
}

/// The rows a statement answered, in its select-list order.
pub trait ResultSet: Send {
    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The row at `index`, which is below [`ResultSet::len`].
    fn row(&self, index: usize) -> &dyn ResultSetRow;
}

/// One row of a statement's result, converted one cell at a time as it is
/// asked.
pub trait ResultSetRow: Send + Sync {
    /// How many cells the row holds.
    fn width(&self) -> usize;

    /// The cell at `column`, read as `neutral_type`.
    ///
    /// # Errors
    ///
    /// When the cell cannot be read as `neutral_type`.
    fn value(&self, column: usize, neutral_type: NeutralType) -> Result<Value, CellError>;

    /// The cell at `column`, an As-Of Axis's end: an instant, the dialect's
    /// open end, or none for a null.
    ///
    /// # Errors
    ///
    /// When the cell is no timestamp, or is an end no milestone holds, such
    /// as the dialect's negative infinity.
    fn temporal_bound(&self, column: usize) -> Result<Option<TemporalBound>, CellError>;

    /// The cell at `column`, a structured column, as its JSON text: none for
    /// SQL NULL and for a whole JSON null alike, which hold no document.
    ///
    /// # Errors
    ///
    /// When the cell is no JSON document.
    fn json(&self, column: usize) -> Result<Option<&str>, CellError>;

    /// The cell at `column` as the adapter fetched it, undecoded; none for a
    /// null, or where the adapter keeps no undecoded form.
    fn native(&self, column: usize) -> Option<NativeCell>;
}

/// A cell as the adapter that fetched it holds it, undecoded: a coordinate
/// the provider cannot read as its field's type, bound back unchanged as
/// [`Bind::Native`]. Only that adapter interprets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCell {
    type_id: u32,
    bytes: Arc<[u8]>,
}

impl NativeCell {
    /// The cell of the adapter's type `type_id` whose encoding is `bytes`.
    #[must_use]
    pub fn new(type_id: u32, bytes: impl Into<Arc<[u8]>>) -> Self {
        Self {
            type_id,
            bytes: bytes.into(),
        }
    }

    #[must_use]
    pub fn type_id(&self) -> u32 {
        self.type_id
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Canonical SQL, with the dialect's `?` placeholders, and its binds in
/// placeholder order.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    sql: Arc<str>,
    binds: Vec<Bind>,
}

impl Statement {
    #[must_use]
    pub fn new(sql: impl Into<Arc<str>>, binds: Vec<Bind>) -> Self {
        Self {
            sql: sql.into(),
            binds,
        }
    }

    #[must_use]
    pub fn sql(&self) -> &Arc<str> {
        &self.sql
    }

    #[must_use]
    pub fn binds(&self) -> &[Bind] {
        &self.binds
    }
}

/// One placeholder's value.
#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    Scalar(Value),
    /// Values of one Neutral Type in order, a null among them binding SQL
    /// NULL, which the adapter binds as one array of that type's elements.
    Array(NeutralType, Vec<Value>),
    /// An As-Of Axis endpoint, compared with an end column or written to a
    /// start or end column: a start always an instant, an end an instant or
    /// the open end, which the adapter binds as its dialect stores it.
    TemporalBound(TemporalBound),
    /// As-Of Axis endpoints in order, one for each row a statement carries,
    /// which the adapter binds as one array of its dialect's timestamps,
    /// each open end as that dialect stores it.
    TemporalBounds(Vec<TemporalBound>),
    /// A continuation's coordinate the provider could not read as its
    /// field's type, which the adapter that fetched it binds back as it
    /// fetched it.
    Native(NativeCell),
    /// One structured column's document as JSON text, none for SQL NULL.
    Json(Option<String>),
    /// Documents in order, one for each row a statement carries, each as
    /// JSON text or none for SQL NULL, which the adapter binds as one array
    /// of its dialect's documents.
    JsonArray(Vec<Option<String>>),
}
