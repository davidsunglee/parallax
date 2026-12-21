//! The database port: the execution and lifetime interface the engine reaches
//! an adapter through. Only adapter crates implement it.

mod error;

use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::dialect::Dialect;
use crate::temporal_read::TemporalBound;
use crate::value::{NeutralType, Value};

pub use error::{
    AcquisitionError, AcquisitionReason, CellError, ConfigurationError, PortError, StartupError,
    StartupPhase,
};

/// The future of a port call.
pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, PortError>> + Send + 'a>>;

/// An adapter's configuration: immutable, holding no resource, and opening an
/// independent runtime each time.
pub trait DatabaseAdapter: Send + Sync {
    /// The dialect every statement this adapter executes is spelled in,
    /// answered without a connection.
    fn dialect(&self) -> &'static Dialect;

    /// A runtime that has proved it can execute: it acquired a connection,
    /// read a value and its login back through it and released it. An open
    /// that fails publishes nothing and releases what it took. Each
    /// connection keeps at most `prepared_statements` statements prepared on
    /// the server.
    fn open(&self, prepared_statements: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>>;
}

/// A running adapter: the resource one database root owns.
pub trait DatabasePort: Send + Sync + 'static {
    fn dialect(&self) -> &'static Dialect;

    /// The login the server authenticated the runtime's connections as, read
    /// back as the runtime opened and answered without I/O.
    fn login_identity(&self) -> Arc<str>;

    /// The source of connections for work running under
    /// [`DatabasePort::login_identity`]. Binding it performs no I/O.
    fn login_source(&self) -> Arc<dyn ConnectionSource>;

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

    /// Stops admission and releases what the runtime holds idle; a lease
    /// already handed out finishes its work. Closing twice changes nothing.
    fn close(&self);
}

/// The connections of one runtime, bound to the authority they run under. It
/// holds no connection, and acquires none once its runtime has closed.
pub trait ConnectionSource: Send + Sync {
    /// One single-use lease on a connection, with a transaction open on it in
    /// `transaction`'s access mode and at its isolation level where one is
    /// asked for, which only [`PortConnection::finish`] ends. Applying the
    /// mode acquires no snapshot.
    ///
    /// The adapter's one acquisition budget bounds the wait, the connection
    /// and the transaction's opening. An acquisition that fails, or whose
    /// future is dropped, leaves nothing leased and no transaction open.
    fn acquire(&self, transaction: Option<TxnMode>) -> PortFuture<'_, Box<dyn PortConnection>>;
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

    /// Runs `statement`, whose answer is the affected-row count.
    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64>;

    /// Inspects the connection, disposes of it unless it can be reused, and
    /// hands it back, reporting what that established. A transaction still
    /// open leaves the connection suspect.
    fn release(self: Box<Self>) -> Release;

    /// Ends the open transaction as `end` asks, then releases the connection.
    /// The work starts before this returns and runs to completion whether or
    /// not the future is polled, and the future completes only once the
    /// connection is released. A connection with an abandoned statement is
    /// disposed of without a transaction command, and its commit fails. A
    /// failed transaction command disposes of the connection.
    fn finish(self: Box<Self>, end: TransactionEnd) -> PortFuture<'static, Release>;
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

/// An Isolation Level of core's portable vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IsolationLevel {
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

/// What a transaction begins in: its access mode and its isolation level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TxnMode {
    pub access: AccessMode,
    pub isolation: IsolationLevel,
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

/// What releasing a connection established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    /// The handoff completed. Whether the pool keeps the connection is its
    /// own concern.
    Returned,
    /// The connection was disposed of before it was handed back.
    Invalidated(Invalidation),
}

/// Why a released connection could not be reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalidation {
    /// The session had ended.
    Closed,
    /// Execution left it in a state nothing may reuse, such as a statement
    /// abandoned while it ran.
    Suspect,
}
