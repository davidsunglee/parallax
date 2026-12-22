//! Execution: the runtime a database root owns, the selection each of its
//! operations adopts, the attempts a transaction runs in, and one attempt's
//! connection, from its begin to its end.

mod key_allocation;
mod leased_connection;
mod operation_routing;
mod selection;
mod serving_model;
mod standalone_read;

use std::future::{Future, poll_fn};
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::Poll;
use std::time::Duration;

use crate::auto_retry::{Attempted, Failure, RetryPolicy, run_with_retry};
use crate::concurrency::Concurrency;
use crate::database_binding::TemporalConstraintNames;
use crate::database_call::{call, call_run, integrity_violation};
use crate::error::{Error, ErrorKind};
use crate::execution_authority::ExecutionAuthority;
use crate::model::{EntityMetadata, SequencedKey, Temporality};
use crate::planned_step::{PlannedStep, StatementSpan};
use crate::port::{
    AccessMode, DatabaseAdapter, DatabaseAuthorization, DatabasePort, DeclaredRoutes,
    IsolationLevel, NativeCell, OrderedWriteTransport, PortConnection, ReadPolicy, ResultSet,
    Statement, StatementOutcome, TaskId, TransactionEnd, TxnMode,
};
use crate::provenance::{AttemptId, Edition, Origin, ReadEvidence, RootId};
use crate::read_delivery::{self, FetchedGraph};
use crate::read_planning::ReadPlan;
use crate::row::EntityRow;
use crate::sql::{InputSupplier, StatementShape, WriteInput, binds};
use crate::temporal_read::TemporalBound;
use crate::unit_work::{
    AcquisitionSpan, AuthoredPayload, Buffered, Opening, PlanEntry, StoredRow, UnitOfWork,
    WriteEvidence, WriteGroup, WriteIntent, WritePlan, enforce,
};
use crate::value::{NeutralType, Timestamp, Value};
use crate::write_payload::{field_bound, field_document, field_value, shared_document, starting};
use key_allocation::{Allocation, KeyAllocator};
use leased_connection::LeasedConnection;
use operation_routing::OperationRouting;

pub use selection::{AdoptedSelection, ModelSelection};
pub use serving_model::ServingModel;
pub use standalone_read::StandaloneRead;

/// The clock a database root reads Transaction Instants from.
///
/// Parallax calls `now` at most once per transaction attempt: when the first
/// temporal write that survives coalescing settles, as its flush plans it or
/// once that flush has read the coverage the write reaches beyond the rows
/// it holds; never for an attempt that only reads or writes non-temporal
/// entities. Every milestone the attempt opens or closes takes that one
/// instant, across a flush a read forces and the commit's alike, and a
/// replay reads the clock afresh.
///
/// A clock that answers one instant twice makes the second attempt's
/// write to the same object a Temporal Conflict, since a milestone closes
/// only at an instant after it opened. A test's clock steps:
///
/// ```
/// use std::sync::atomic::{AtomicI64, Ordering};
///
/// use parallax_core::{Clock, Timestamp};
///
/// let next = AtomicI64::new(1_704_067_200_000_000);
/// let clock = move || {
///     let micros = next.fetch_add(1_000_000, Ordering::Relaxed);
///     Timestamp::from_unix_microseconds(micros).unwrap()
/// };
/// assert!(clock.now() < clock.now());
/// ```
pub trait Clock: Send + Sync + 'static {
    /// The current instant.
    fn now(&self) -> Timestamp;
}

impl<F: Fn() -> Timestamp + Send + Sync + 'static> Clock for F {
    fn now(&self) -> Timestamp {
        self()
    }
}

/// What a database root owns: the open port, the Serving Model whose
/// current selection it serves, the selection its operations last adopted
/// with the statements rendered for it, the keys it reserved from its key
/// sequences, and the clock its attempts read their Transaction Instants
/// from. `X` is what the lifecycle extension attaches to each selection.
pub struct Runtime<X> {
    id: RootId,
    port: Box<dyn DatabasePort>,
    serving_model: Arc<ServingModel<X>>,
    statement_cache_capacity: NonZeroUsize,
    adopted: Mutex<Option<Arc<AdoptedSelection<X>>>>,
    keys: KeyAllocator,
    clock: Box<dyn Clock>,
}

impl<X> std::fmt::Debug for Runtime<X> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Runtime")
            .field("dialect", &self.port.dialect().name())
            .field("serving", self.serving_model.current().edition())
            .finish_non_exhaustive()
    }
}

impl<X> Runtime<X> {
    /// Runs `plan` on `connection` under `adopted`, each fetch locking where
    /// its entity's strategy under `preference` is Locking. Only a writable
    /// attempt's read carries a preference.
    async fn read(
        &self,
        connection: &dyn PortConnection,
        plan: &ReadPlan,
        preference: Option<Concurrency>,
        adopted: &AdoptedSelection<X>,
    ) -> Result<FetchedGraph, Error> {
        read_delivery::read(
            connection,
            plan,
            preference,
            (
                adopted.model(),
                adopted.statements(),
                adopted.binding(),
                adopted.edition(),
            ),
        )
        .await
    }

    /// Opens `adapter` to serve the selections `serving_model` holds,
    /// reading Transaction Instants from `clock`. Each selection an
    /// operation adopts keeps at most `statement_cache_capacity` rendered
    /// statements. Nothing is opened for a capacity of zero or where the
    /// current selection's binding is for another backend than the
    /// adapter's.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error coded `statement-cache-capacity-invalid`
    /// for a zero capacity, then `connect-backend-mismatch` for a binding of
    /// another backend, and the adapter's failure to open.
    pub async fn open(
        adapter: &dyn DatabaseAdapter,
        serving_model: Arc<ServingModel<X>>,
        statement_cache_capacity: usize,
        clock: Box<dyn Clock>,
    ) -> Result<Self, Error> {
        let capacity = NonZeroUsize::new(statement_cache_capacity).ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                "statement-cache-capacity-invalid",
                "the statement cache holds at least one statement",
            )
        })?;
        let current = serving_model.current();
        let (backend, dialect) = (current.binding().dialect(), adapter.dialect());
        if backend.name() != dialect.name() {
            return Err(Error::new(
                ErrorKind::Usage,
                "connect-backend-mismatch",
                format!(
                    "the binding places the model for {}, and the adapter speaks {}",
                    backend.name(),
                    dialect.name()
                ),
            ));
        }
        let port = adapter.open(capacity).await?;
        Ok(Self {
            id: RootId::next(),
            port,
            serving_model,
            statement_cache_capacity: capacity,
            adopted: Mutex::new(None),
            keys: KeyAllocator::default(),
            clock,
        })
    }

    /// The root this runtime serves: the managed source whose published
    /// values its writes accept.
    #[must_use]
    pub fn id(&self) -> RootId {
        self.id
    }

    /// The selection the Serving Model holds now, with the statements this
    /// root rendered for it: the pair the root last adopted where that
    /// selection's publication is still current, and otherwise the current
    /// selection with an empty cache, which the root keeps for the
    /// operations after. Every successful publication starts the root cold,
    /// one that puts back a selection it served before included. The
    /// Serving Model is read under the root's lock, so an operation adopting
    /// late never puts back a pair another already replaced.
    #[must_use]
    pub fn adopt(&self) -> Arc<AdoptedSelection<X>> {
        let mut adopted = self.adopted.lock().unwrap_or_else(PoisonError::into_inner);
        let current = self.serving_model.publication();
        match &*adopted {
            Some(held) if held.adopted_from(&current) => Arc::clone(held),
            _ => {
                let fresh = Arc::new(AdoptedSelection::new(
                    current,
                    self.statement_cache_capacity,
                ));
                *adopted = Some(Arc::clone(&fresh));
                fresh
            }
        }
    }

    /// The routes the adapter serves, which a read policy is judged against.
    #[must_use]
    pub fn declared_routes(&self) -> DeclaredRoutes {
        self.port.declared_routes()
    }

    /// The authority of work that runs as the deployment's own login,
    /// captured without acquiring a connection.
    #[must_use]
    pub fn database_login_authority(&self) -> ExecutionAuthority {
        ExecutionAuthority::for_database_login(self.port.as_ref())
    }

    /// The authority of work that runs for `subject` under `authorization`,
    /// captured without acquiring a connection.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error coded `principal-invalid` for an empty
    /// subject, one that starts `db-login:`, and an authorization the adapter
    /// did not define.
    pub fn principal_authority(
        &self,
        subject: &str,
        authorization: DatabaseAuthorization,
    ) -> Result<ExecutionAuthority, Error> {
        ExecutionAuthority::for_principal(self.port.as_ref(), subject, authorization)
    }

    /// The connection key reservations run on, under the deployment's login
    /// whatever authority the work needing a key runs under.
    async fn acquire_for_reservation(&self) -> Result<LeasedConnection, Error> {
        Ok(LeasedConnection::new(
            self.port.acquire_for_reservation().await?,
        ))
    }

    /// The task being polled on the calling thread, as the adapter names it.
    #[must_use]
    pub fn current_task(&self) -> Option<TaskId> {
        self.port.current_task()
    }

    fn wait(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.port.wait(duration)
    }

    /// Runs `body` in attempts of a transaction in `access` mode at
    /// `options`, each adopting the current selection and running on a
    /// fresh connection of `authority` and a fresh transaction, until one
    /// finishes or the retry policy's bound is spent. The route is settled
    /// once for every attempt: a writable transaction's is the writer, and a
    /// read-only one's is what `read_policy` requests. `body` takes the attempt, runs the
    /// application's closure over it and hands it back with what the
    /// closure returned. An attempt commits when the closure returns `Ok`
    /// and nothing doomed it, and rolls back otherwise. An eligible conflict
    /// can replay the closure after rollback and release unless the closure
    /// returned a different error (see [`TransactionError`]).
    ///
    /// # Errors
    ///
    /// The last attempt's failure: the closure's own error when it returned
    /// one, and otherwise the failure that ended the attempt, a failure to
    /// acquire a connection or begin included, reporting the edition the
    /// attempt adopted. A spent bound's failure of Parallax's own notes how
    /// many attempts ran. Before any attempt, a [`ErrorKind::Usage`] error
    /// coded `reader-isolation-unsupported` where `read_policy` requests a
    /// reader that begins no read-only transaction at the options' isolation.
    pub async fn run_txn<T, E: TransactionError, B>(
        &self,
        authority: &ExecutionAuthority,
        access: AccessMode,
        read_policy: ReadPolicy,
        options: &TxnOptions,
        body: impl Fn(TxnAttempt<X>) -> B,
    ) -> Result<T, E>
    where
        B: Future<Output = (TxnAttempt<X>, Result<T, E>)>,
    {
        let policy =
            self.declared_routes()
                .transaction_policy(access, read_policy, options.isolation())?;
        let routing = OperationRouting::new(authority, policy);
        run_with_retry(
            &options.retry_policy,
            |delay| self.wait(delay),
            || self.run_attempt(&routing, access, options, &body),
        )
        .await
    }

    /// One attempt, from its adoption to its end: the one place an
    /// attempt's outcome is made.
    async fn run_attempt<T, E: TransactionError, B>(
        &self,
        routing: &OperationRouting,
        access: AccessMode,
        options: &TxnOptions,
        body: &impl Fn(TxnAttempt<X>) -> B,
    ) -> Attempted<T, E>
    where
        B: Future<Output = (TxnAttempt<X>, Result<T, E>)>,
    {
        let attempt = match TxnAttempt::begin(routing, self.adopt(), access, options).await {
            Err(failure) => return Attempted::Finished(Err(failure.into())),
            Ok(attempt) => attempt,
        };
        let (attempt, returned) = body(attempt).await;
        attempt.end(self, returned).await
    }
}

/// The error a transaction closure returns. A business error ends the
/// invocation even when an earlier conflict has already forced rollback.
pub trait TransactionError: From<Error> {
    /// Return the original error (or its clone) when propagating a Parallax
    /// failure. Return `None` for an application decision, even if it keeps
    /// the failure as a source. Only the failure that doomed this attempt
    /// can authorize a retry.
    fn parallax_error(&self) -> Option<&Error>;
}

impl TransactionError for Error {
    fn parallax_error(&self) -> Option<&Error> {
        Some(self)
    }
}

/// The transaction options a root or a scope carries: the record a
/// transaction resolves once and every attempt of it observes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxnOptions {
    isolation: IsolationLevel,
    concurrency_preference: Concurrency,
    retry_policy: RetryPolicy,
}

impl Default for TxnOptions {
    /// Core's built-in record.
    fn default() -> Self {
        Self {
            isolation: IsolationLevel::ReadCommitted,
            concurrency_preference: Concurrency::Optimistic,
            retry_policy: RetryPolicy::default(),
        }
    }
}

impl TxnOptions {
    #[must_use]
    pub fn isolation(&self) -> IsolationLevel {
        self.isolation
    }

    /// The strategy a writable transaction prefers, which each entity
    /// takes where its version source allows.
    #[must_use]
    pub fn concurrency_preference(&self) -> Concurrency {
        self.concurrency_preference
    }

    #[must_use]
    pub fn retry_policy(&self) -> RetryPolicy {
        self.retry_policy
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_isolation(self, isolation: IsolationLevel) -> Self {
        Self { isolation, ..self }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_concurrency_preference(self, concurrency_preference: Concurrency) -> Self {
        Self {
            concurrency_preference,
            ..self
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_retry_policy(self, retry_policy: RetryPolicy) -> Self {
        Self {
            retry_policy,
            ..self
        }
    }
}

/// One attempt: the selection it adopted, with its statements, a
/// connection inside a transaction it began, the options it began with, its
/// Transaction Instant once a flush read it, and what doomed the attempt, if
/// anything has. Everything the attempt reads, plans, locks, allocates or
/// writes runs under that one selection, and every failure it hands out
/// reports the selection's edition. Dropping it before it ends rolls the
/// transaction back in the background.
pub struct TxnAttempt<X> {
    adopted: Arc<AdoptedSelection<X>>,
    connection: Option<LeasedConnection>,
    access: Access,
    options: TxnOptions,
    instant: OnceLock<Timestamp>,
    doomed: Mutex<Option<Error>>,
}

/// What an attempt's access mode gives it: a writable attempt's identity
/// and unit of work, which a read-only attempt has none of.
enum Access {
    ReadOnly,
    ReadWrite(AttemptId, Box<Mutex<UnitOfWork>>),
}

fn abandoned() -> Error {
    Error::new(
        ErrorKind::Usage,
        "attempt-rollback-only",
        "an operation of this transaction was abandoned, so it can only roll back",
    )
}

impl<X> TxnAttempt<X> {
    /// Acquires a connection from `routing` inside a transaction in `access`
    /// mode, at the isolation level of `options`, under `adopted`.
    ///
    /// # Errors
    ///
    /// When no connection could be acquired or the transaction could not
    /// begin, reporting `adopted`'s edition; the connection is released.
    async fn begin(
        routing: &OperationRouting,
        adopted: Arc<AdoptedSelection<X>>,
        access: AccessMode,
        options: &TxnOptions,
    ) -> Result<Self, Error> {
        let mode = TxnMode {
            access,
            isolation: options.isolation(),
        };
        let connection = routing
            .acquire(Some(mode))
            .await
            .map_err(|failure| adopted.stamped(failure))?;
        let access = match access {
            AccessMode::ReadOnly => Access::ReadOnly,
            AccessMode::ReadWrite => {
                let attempt = AttemptId::next();
                let write_order = Arc::clone(adopted.selection().write_order());
                let unit = UnitOfWork::new(attempt, write_order);
                Access::ReadWrite(attempt, Box::new(Mutex::new(unit)))
            }
        };
        Ok(Self {
            adopted,
            connection: Some(connection),
            access,
            options: options.clone(),
            instant: OnceLock::new(),
            doomed: Mutex::new(None),
        })
    }

    /// The options the attempt's transaction resolved.
    #[must_use]
    pub fn options(&self) -> &TxnOptions {
        &self.options
    }

    /// The selection the attempt adopted, with its statements.
    #[must_use]
    pub fn adopted_selection(&self) -> &Arc<AdoptedSelection<X>> {
        &self.adopted
    }

    /// The edition of the selection the attempt adopted.
    #[must_use]
    pub fn edition(&self) -> &Edition {
        self.adopted.edition()
    }

    /// `failure` reporting the attempt's edition, unless it already reports
    /// one. A failure is stamped before the attempt keeps it as what doomed
    /// it, so the failure a closure propagates stays the one that doomed.
    fn stamped(&self, failure: Error) -> Error {
        self.adopted.stamped(failure)
    }

    /// The concurrency preference the attempt's reads and writes take,
    /// which only a writable attempt carries.
    fn preference(&self) -> Option<Concurrency> {
        match self.access {
            Access::ReadOnly => None,
            Access::ReadWrite(..) => Some(self.options.concurrency_preference),
        }
    }

    fn state(&self) -> MutexGuard<'_, Option<Error>> {
        self.doomed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keep the first failure and wake whatever waits on the flush in flight.
    fn doom(&self, failure: Error) {
        self.state().get_or_insert(self.stamped(failure));
        if let Some(mut unit) = self.unit_of_work() {
            unit.wake();
        }
    }

    fn doomed(&self) -> Option<Error> {
        self.state().clone()
    }

    /// Runs `operation` under the in-flight guard: dropping it before it
    /// completes dooms the attempt, and so does a failure `dooms` names.
    async fn in_flight<T>(
        &self,
        operation: impl Future<Output = Result<T, Error>>,
        dooms: impl FnOnce(&Error) -> bool,
    ) -> Result<T, Error> {
        let guard = InFlight {
            attempt: self,
            armed: true,
        };
        let outcome = operation.await.map_err(|failure| self.stamped(failure));
        guard.completed();
        if let Err(failure) = &outcome
            && dooms(failure)
        {
            self.doom(failure.clone());
        }
        outcome
    }

    /// The attempt's unit of work, which only a writable attempt has.
    fn unit_of_work(&self) -> Option<MutexGuard<'_, UnitOfWork>> {
        match &self.access {
            Access::ReadOnly => None,
            Access::ReadWrite(_, unit) => Some(unit.lock().unwrap_or_else(PoisonError::into_inner)),
        }
    }

    /// The unit of work of a writable attempt, the only kind whose context
    /// has a write verb or buffers a write to flush.
    fn written(&self) -> MutexGuard<'_, UnitOfWork> {
        self.unit_of_work().unwrap_or_else(|| unreachable!())
    }

    /// The unit of work of a writable attempt that may still commit. Doom is
    /// judged under the unit's lock, which [`Self::doom`] takes after
    /// dooming, so a write waiting under that lock is refused or woken.
    fn healthy_unit_of_work(&self) -> Result<MutexGuard<'_, UnitOfWork>, Error> {
        let unit = self.written();
        match self.doomed() {
            Some(doomed) => Err(doomed),
            None => Ok(unit),
        }
    }

    /// Runs `plan` on the attempt's connection, once every write buffered
    /// before it is flushed, and answers the origin its rows carry. A doomed
    /// attempt refuses it. A statement failure dooms the attempt, since it
    /// aborts the database transaction; a refusal of the read's own, such as
    /// a second row where one was asked for, does not.
    ///
    /// # Errors
    ///
    /// The flush's or the read's failure, or why the attempt is doomed.
    pub async fn read(
        &self,
        runtime: &Runtime<X>,
        plan: &ReadPlan,
    ) -> Result<(FetchedGraph, Origin), Error> {
        self.flush(runtime).await?;
        let origin = match &self.access {
            Access::ReadOnly => Origin::ReadOnlyTxn,
            Access::ReadWrite(attempt, _) => Origin::TxnAttempt(ReadEvidence::now(*attempt)),
        };
        let fetched = self
            .in_flight(
                runtime.read(self.connection(), plan, self.preference(), &self.adopted),
                |failure| failure.kind() == ErrorKind::Database,
            )
            .await?;
        Ok((fetched, origin))
    }

    /// Judges an insertion of `payload` into `entity` over the Valid-Time
    /// window `[valid_from, until)`, open where `until` is absent: its
    /// target, then the window, then every field it states. A key its key
    /// sequence allocates may be absent. `payload` is built only once
    /// `entity` is admitted as a target, since a shape Parallax does not
    /// support may have no encoding.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for an insertion the attempt does not
    /// admit, a window its entity's temporality does not admit or that is
    /// not ordered, and a payload holding a value Parallax cannot store, or
    /// why the attempt is doomed.
    pub fn open(
        &self,
        entity: EntityMetadata<'_>,
        (valid_from, until): (Option<Timestamp>, Option<Timestamp>),
        payload: impl FnOnce() -> AuthoredPayload,
    ) -> Result<Opening, Error> {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        UnitOfWork::open(entity, (valid_from, until), payload)
            .map_err(|failure| self.stamped(failure))
    }

    /// Buffers the insertion `opening` judged, answering the row it opens
    /// and the origin of the value it answers. A key the opening omits is
    /// first allocated from its key sequence, so a refused row spends no
    /// key and a failed allocation buffers nothing.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for an object this attempt already
    /// inserted, the allocation's failure, or why the attempt is doomed.
    pub async fn insert(
        &self,
        runtime: &Runtime<X>,
        entity: EntityMetadata<'_>,
        opening: Opening,
    ) -> Result<(EntityRow, Origin), Error> {
        let opening = match opening.omitted_key(entity) {
            None => opening,
            Some(key) => {
                let allocated = self.allocate(runtime, key).await?;
                opening.keyed(key.field(), allocated)
            }
        };
        self.healthy_unit_of_work()?
            .insert(entity, opening)
            .map(|(row, authority)| (row, Origin::Inserted(authority)))
            .map_err(|failure| self.stamped(failure))
    }

    /// A value for `key` from the sequence it declares, handed out ahead of
    /// the insert that states it and inserting nothing, as
    /// [`Self::insert`] allocates one for a key its opening omits.
    ///
    /// # Errors
    ///
    /// As an insert's allocation, or why the attempt is doomed.
    pub async fn next_key(
        &self,
        runtime: &Runtime<X>,
        key: SequencedKey<'_>,
    ) -> Result<Value, Error> {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        self.allocate(runtime, key).await
    }

    /// A value for `key` from the sequence it declares, under the in-flight
    /// guard: the next one the root's reservation holds, or the first of a
    /// block refilled for it. A refill runs its one statement
    /// on the reservation connection, outside the attempt's transaction, and
    /// publishes the block only once it is judged. Callers needing a refill
    /// queue for that one connection, and one finding the reservation
    /// refilled meanwhile takes its key from there.
    ///
    /// # Errors
    ///
    /// `key-sequence-missing`, `key-sequence-mismatch` or
    /// `key-sequence-exhausted`, or the reservation's own failure. None hands
    /// out a key, and none dooms the attempt.
    async fn allocate(&self, runtime: &Runtime<X>, key: SequencedKey<'_>) -> Result<Value, Error> {
        let allocation = Allocation::of(key, self.adopted.binding());
        let refill = async {
            if let Some(key) = runtime.keys.take(&allocation) {
                return Ok(key);
            }
            let connection = runtime.acquire_for_reservation().await?;
            if let Some(key) = runtime.keys.take(&allocation) {
                connection.release();
                return Ok(key);
            }
            let dialect = runtime.port.dialect();
            let statement = allocation.statement(dialect);
            let answered: Box<dyn ResultSet> = call(connection.connection(), &statement)
                .await
                .map_err(|failure| allocation.failed(failure, dialect))?;
            let block = allocation.block(answered.as_ref())?;
            let key = runtime.keys.publish(&allocation, block);
            connection.release();
            Ok(key)
        };
        self.in_flight(refill, |_| false).await
    }

    /// Admits and buffers a write of an existing object, licensed by
    /// `evidence`, that does what `intent` says over the Valid-Time window
    /// `[valid_from, until)` its author stated: a source's write starts
    /// where its source stands, so it states no `valid_from`, and a window
    /// open where `until` is absent. A source is admitted and
    /// buffered only while no change a flush took is still to complete, so
    /// its write starts from the state those changes leave. A stated target
    /// under the Locking strategy first participates in its object's stored
    /// state: unless a pending write of that state stands in, the row is
    /// read under the shared lock, with nothing flushed and nothing
    /// published.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for a write the attempt does not admit
    /// or whose payload holds a value Parallax cannot store, a
    /// [`ErrorKind::Precondition`] error for a Locking stated target whose
    /// row does not stand at the version its caller states, the read's
    /// failure, or why the attempt is doomed.
    pub async fn write(
        &self,
        runtime: &Runtime<X>,
        evidence: WriteEvidence<'_>,
        window: (Option<Timestamp>, Option<Timestamp>),
        intent: WriteIntent<'_>,
    ) -> Result<(), Error> {
        self.admitted(runtime, evidence, window, intent)
            .await
            .map_err(|failure| self.stamped(failure))
    }

    /// Admits and buffers the write [`Self::write`] describes.
    async fn admitted(
        &self,
        runtime: &Runtime<X>,
        evidence: WriteEvidence<'_>,
        window: (Option<Timestamp>, Option<Timestamp>),
        intent: WriteIntent<'_>,
    ) -> Result<(), Error> {
        let source = matches!(evidence, WriteEvidence::Source(_));
        let mut write = Some((evidence, intent));
        let admitted = poll_fn(|context| {
            let mut unit = self.healthy_unit_of_work()?;
            if source && unit.poll_settled(context.waker()).is_pending() {
                return Poll::Pending;
            }
            let (evidence, intent) = write.take().unwrap_or_else(|| unreachable!());
            let prepared = unit.prepare(
                runtime.id(),
                self.options.concurrency_preference,
                evidence,
                window,
                intent,
            )?;
            Poll::Ready(prepared.map(|prepared| unit.buffer(prepared)).transpose())
        });
        let Some(mut buffered) = self.in_flight(admitted, |_| false).await? else {
            return Ok(());
        };
        loop {
            let acquisition = match buffered {
                Buffered::Joined => return Ok(()),
                Buffered::Unproven(acquisition) => *acquisition,
            };
            let stored = self
                .acquire_target(
                    runtime,
                    acquisition.entity(),
                    acquisition.key(),
                    acquisition.valid_from(),
                )
                .await?;
            buffered = self
                .healthy_unit_of_work()?
                .buffer(UnitOfWork::proved(acquisition, stored)?)?;
        }
    }

    /// The stored row of `entity` keyed `key`, read whole under the shared
    /// lock on the attempt's connection, or none where no row stands: a
    /// temporal entity's current milestone, the one holding `valid_from`
    /// where the entity has Valid Time. How many rows the read found is
    /// judged before any of them, and only a unique row's Attributes; a
    /// temporal entity's whole row is kept for its write to judge where
    /// it reuses the row.
    async fn acquire_target(
        &self,
        runtime: &Runtime<X>,
        entity: EntityMetadata<'_>,
        key: &[Value],
        valid_from: Option<Timestamp>,
    ) -> Result<Option<StoredRow>, Error> {
        let plan = ReadPlan::addressed(entity, key, valid_from)?;
        let fetched = self
            .in_flight(
                runtime.read(self.connection(), &plan, self.preference(), &self.adopted),
                |failure| failure.kind() == ErrorKind::Database,
            )
            .await?;
        let mut rows = fetched
            .concrete_rows()
            .next()
            .into_iter()
            .flat_map(|concrete_rows| concrete_rows.rows());
        let Some(row) = rows.next() else {
            return Ok(None);
        };
        let more = rows.count();
        if more > 0 {
            return Err(Error::new(
                ErrorKind::Internal,
                "cardinality-corruption",
                format!(
                    "{} rows of the {} hold the one key {:?}",
                    more + 1,
                    entity.identity(),
                    key
                ),
            ));
        }
        let (attributes, completed) = if entity.temporality() == Temporality::Nontemporal {
            (row.attributes()?, None)
        } else {
            let (attributes, whole) = row.pending()?;
            (attributes, Some(whole))
        };
        Ok(Some(StoredRow {
            attributes,
            completed,
        }))
    }

    /// Runs every buffered write as the Write Plan its unit of work makes,
    /// entry by entry, completing each Write Group's writes once every one
    /// of its steps met its count and before anything later runs. One flush
    /// of the attempt runs at a time: a flush that meets another waits for
    /// it to end, then runs whatever is buffered by then. Any failure
    /// planning or running a stage dooms the attempt, and so does abandoned
    /// execution, the wait, a coverage read's and a deferred write's binding
    /// included.
    async fn flush(&self, runtime: &Runtime<X>) -> Result<(), Error> {
        // Held outside the guard of the stages it covers, so an abandoned
        // flush dooms the attempt before it wakes what waits on it.
        let Some(_turn) = self.in_flight(self.flush_turn(), |_| false).await? else {
            return Ok(());
        };
        if self.written().is_empty() {
            return Ok(());
        }
        self.in_flight(self.staged(runtime), |_| true).await
    }

    /// The turn of a flush of this attempt, once no other flush is in
    /// flight, or none for a read-only attempt, which has nothing to flush.
    async fn flush_turn(&self) -> Result<Option<FlushTurn<'_, X>>, Error> {
        if let Access::ReadOnly = self.access {
            return self.doomed().map_or(Ok(None), Err);
        }
        poll_fn(|context| {
            self.healthy_unit_of_work()?
                .poll_begin_flush(context.waker())
                .map(|()| Ok(Some(FlushTurn { attempt: self })))
        })
        .await
    }

    /// Plans what is buffered and runs its first stage, then settles and
    /// runs each later stage once every earlier one completed.
    async fn staged(&self, runtime: &Runtime<X>) -> Result<(), Error> {
        let instant = || *self.instant.get_or_init(|| runtime.clock.now());
        let model = self.adopted.model();
        let mut plan = Some(self.written().plan(model, instant)?);
        while let Some(stage) = plan {
            self.run(runtime, stage).await?;
            plan = self.written().next_stage(model, &instant)?;
        }
        Ok(())
    }

    async fn run(&self, runtime: &Runtime<X>, plan: WritePlan) -> Result<(), Error> {
        for entry in plan.into_entries() {
            match entry {
                PlanEntry::Group(group) => self.execute(&group).await?,
                PlanEntry::Span(span) => self.cover(runtime, span).await?,
            }
        }
        Ok(())
    }

    /// Submits every span of `group` and completes its writes. Each run of
    /// single-row effects goes in one invocation where the connection holds
    /// ordered write transport, and every statement alone where it does not.
    async fn execute(&self, group: &WriteGroup) -> Result<(), Error> {
        let transport = self.connection().ordered_write_transport();
        for spans in group.chunked_spans() {
            match (transport, spans) {
                (Some(transport), [_, _, ..]) => self.submit_run(transport, group, spans).await?,
                _ => {
                    for span in spans {
                        self.submit(group.steps(span), span.is_collapsed()).await?;
                    }
                }
            }
        }
        self.written().completed(group);
        Ok(())
    }

    /// Runs `span`'s deferred writes at its turn: whenever its leading
    /// writes' coverage is read, they bind as one Write Group under the
    /// unit's ownership as it then stands, which runs and completes before
    /// the next coverage read, each read with every part its statement
    /// names. The unit's lock is never held across a statement.
    async fn cover(&self, runtime: &Runtime<X>, span: AcquisitionSpan) -> Result<(), Error> {
        let model = self.adopted.model();
        let instant = || *self.instant.get_or_init(|| runtime.clock.now());
        let mut acquiring = self.written().begin(span)?;
        loop {
            let ready = self.written().bound(model, &mut acquiring, &instant)?;
            if let Some(group) = ready {
                self.execute(&group).await?;
                continue;
            }
            let Some((read, terms)) = acquiring.next_read() else {
                return Ok(());
            };
            let entity = model.entity_by_id(read.entity);
            let plan = ReadPlan::coverage(entity, &terms)?;
            let concurrency = if read.locked {
                Concurrency::Locking
            } else {
                Concurrency::Optimistic
            };
            let fetched = runtime
                .read(self.connection(), &plan, Some(concurrency), &self.adopted)
                .await?;
            let rows = fetched
                .concrete_rows()
                .flat_map(|concrete| concrete.rows())
                .map(read_delivery::FetchedRow::entity_row)
                .collect::<Result<Vec<_>, Error>>()?;
            acquiring.received(entity, rows);
        }
    }

    /// The entity whose rows `steps`, a span of one Write Group, write.
    fn written_entity(&self, steps: &[PlannedStep]) -> EntityMetadata<'_> {
        self.adopted.model().entity_by_id(steps[0].entity())
    }

    /// The one statement that submits `steps`, a span of one Write Group, and
    /// whether it answers source ordinals in place of a count.
    fn lowered(&self, steps: &[PlannedStep], collapsed: bool) -> (Statement, bool) {
        let adopted = &self.adopted;
        let shape = StatementShape::of(steps, collapsed);
        let template = adopted
            .statements()
            .template(&shape, adopted.model(), adopted.binding());
        let inputs = StepInputs {
            entity: self.written_entity(steps),
            steps,
        };
        let statement = Statement::new(
            Arc::clone(template.sql()),
            binds(template.write_placeholders(), &inputs),
        );
        (statement, shape.returns_ordinals())
    }

    /// Submits `steps`, a span of one Write Group, as one statement, and
    /// holds each step to the rows it must affect, in step order, before
    /// anything later is lowered. A statement answering a count holds the
    /// span's steps to it together: a step alone, a multi-row insert, or a
    /// `collapsed` unit. A grouped effect answers the source ordinal of each row
    /// it changed or removed, and each step's count is how often its own
    /// ordinal came back.
    async fn submit(&self, steps: &[PlannedStep], collapsed: bool) -> Result<(), Error> {
        let entity = self.written_entity(steps);
        let (statement, returns_ordinals) = self.lowered(steps, collapsed);
        let overlap = |failure| recognized(failure, &self.adopted, entity);
        if !returns_ordinals {
            let affected: u64 = call(self.connection(), &statement).await.map_err(overlap)?;
            return enforce(entity, steps, affected);
        }
        let returned: Box<dyn ResultSet> =
            call(self.connection(), &statement).await.map_err(overlap)?;
        ordinal_counts(returned.as_ref(), steps.len())?
            .into_iter()
            .zip(steps)
            .try_for_each(|(affected, step)| enforce(entity, std::slice::from_ref(step), affected))
    }

    /// Submits `spans`, a run of single-row effects of `group`, in one
    /// invocation of `transport`, and holds each confirmed outcome to its own
    /// step in the order presented before anything later is lowered. An
    /// earlier shortfall therefore outranks a later statement's failure, and
    /// each outranks an interruption.
    async fn submit_run(
        &self,
        transport: &dyn OrderedWriteTransport,
        group: &WriteGroup,
        spans: &[StatementSpan],
    ) -> Result<(), Error> {
        let statements: Vec<Statement> = spans
            .iter()
            .map(|span| self.lowered(group.steps(span), span.is_collapsed()).0)
            .collect();
        let result = call_run(transport, &statements).await?;
        for (outcome, span) in result.confirmed_outcomes().iter().zip(spans) {
            let steps = group.steps(span);
            let entity = self.written_entity(steps);
            if let StatementOutcome::Failed(error) = outcome {
                return Err(recognized(error.clone().into(), &self.adopted, entity));
            }
            // One not executed follows only a failure, which has returned.
            let affected = outcome.affected().unwrap_or_else(|| unreachable!());
            enforce(entity, steps, affected)?;
        }
        result
            .interruption_error()
            .map_or(Ok(()), |error| Err(error.clone().into()))
    }

    /// Finish and release the connection before inspecting a returned error.
    /// Once commit starts it runs to completion even if this future is dropped.
    async fn end<T, E: TransactionError>(
        mut self,
        runtime: &Runtime<X>,
        returned: Result<T, E>,
    ) -> Attempted<T, E> {
        let failure = match returned {
            Err(error) => Failure::Returned(error),
            Ok(_) => match self.flush(runtime).await {
                Err(error) => Failure::Ended(error),
                Ok(()) => {
                    return match self.finish(TransactionEnd::Commit).await {
                        Ok(()) => Attempted::Finished(returned),
                        Err(error) => self.failed(Failure::Ended(self.stamped(error)), true),
                    };
                }
            },
        };
        let rolled_back = self.finish(TransactionEnd::Rollback).await.is_ok();
        self.failed(failure, rolled_back)
    }

    /// The failure decides eligibility. Failed rollback always stops replay.
    fn failed<T, E: TransactionError>(
        &self,
        failure: Failure<E>,
        rolled_back: bool,
    ) -> Attempted<T, E> {
        let trigger = match &failure {
            Failure::Ended(error) => Some(error),
            Failure::Returned(error) => error.parallax_error().filter(|returned| {
                self.state()
                    .as_ref()
                    .is_some_and(|first| first.same_failure(returned))
            }),
        };
        let eligible = trigger.is_some_and(|error| self.options.retry_policy.retry_eligible(error));
        if eligible && rolled_back {
            Attempted::RetryCandidate(failure)
        } else {
            Attempted::Finished(Err(failure.into_error()))
        }
    }

    /// The attempt's connection, which only ending the attempt takes away.
    fn connection(&self) -> &dyn PortConnection {
        let leased = self.connection.as_ref().unwrap_or_else(|| unreachable!());
        leased.connection()
    }

    async fn finish(&mut self, end: TransactionEnd) -> Result<(), Error> {
        let connection = self.connection.take().unwrap_or_else(|| unreachable!());
        connection.finish(end).await
    }
}

/// `failure`, a statement writing `entity`'s rows failed with, marked as a
/// temporal overlap where the database reports it as the dialect's
/// exclusion violation of the exclusion the binding names on the very
/// table the statement wrote, and unchanged otherwise.
fn recognized<X>(
    failure: Error,
    adopted: &AdoptedSelection<X>,
    entity: EntityMetadata<'_>,
) -> Error {
    let binding = adopted.binding();
    let table = entity.mapping().and_then(|mapping| {
        binding.table(
            adopted
                .model()
                .entity_by_id(mapping.table().mapping_owner()),
        )
    });
    let overlap = failure
        .as_database_error()
        .zip(table)
        .is_some_and(|(database, table)| {
            let exclusion = table
                .temporal_constraint_names()
                .map(TemporalConstraintNames::exclusion);
            let same_table = database.constraint_table().is_some_and(|physical| {
                physical.name() == table.name()
                    && table
                        .qualifier()
                        .last()
                        .is_none_or(|schema| schema == physical.schema())
            });
            database
                .native_code()
                .is_some_and(|code| binding.dialect().reports_exclusion_violation(code))
                && exclusion.is_some_and(|exclusion| database.constraint() == Some(exclusion))
                && same_table
        });
    if overlap {
        failure.temporal_overlap()
    } else {
        failure
    }
}

/// How many rows each of the `presented` effects of a grouped effect
/// changed or removed, from the source ordinals `returned` holds in any
/// order: a missing ordinal counts zero, and a repeated one each time it
/// returns. Every row is judged before any count is read.
///
/// # Errors
///
/// `write-result-integrity-violated` of kind [`ErrorKind::Internal`] where a
/// row holds anything but one integer ordinal naming one of the effects.
fn ordinal_counts(returned: &dyn ResultSet, presented: usize) -> Result<Vec<u64>, Error> {
    let integrity =
        |problem: String| integrity_violation(&format!("a grouped effect's result {problem}"));
    let ordinals = (0..returned.len())
        .map(|index| {
            let row = returned.row(index);
            let width = row.width();
            if width != 1 {
                return Err(integrity(format!(
                    "answers {width} cells in row {index}, not one ordinal"
                )));
            }
            let Ok(Value::Int64(ordinal)) = row.value(0, NeutralType::Int64) else {
                return Err(integrity(format!("answers row {index} no integer ordinal")));
            };
            usize::try_from(ordinal)
                .ok()
                .filter(|ordinal| (1..=presented).contains(ordinal))
                .ok_or_else(|| {
                    integrity(format!(
                        "answers row {index} an ordinal outside the {presented} effects presented"
                    ))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ordinals
        .into_iter()
        .fold(vec![0; presented], |mut counts, ordinal| {
            counts[ordinal - 1] += 1;
            counts
        }))
}

impl<X> Drop for TxnAttempt<X> {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            drop(connection.finish(TransactionEnd::Rollback));
        }
    }
}

/// An operation in flight, which dooms its attempt if dropped before it
/// completes.
struct InFlight<'a, X> {
    attempt: &'a TxnAttempt<X>,
    /// Whether the operation is still to complete.
    armed: bool,
}

impl<X> InFlight<'_, X> {
    fn completed(mut self) {
        self.armed = false;
    }
}

impl<X> Drop for InFlight<'_, X> {
    fn drop(&mut self) {
        if self.armed {
            self.attempt.doom(abandoned());
        }
    }
}

/// A flush's turn at its attempt's unit of work, which ends when dropped.
struct FlushTurn<'a, X> {
    attempt: &'a TxnAttempt<X>,
}

impl<X> Drop for FlushTurn<'_, X> {
    fn drop(&mut self) {
        self.attempt.written().end_flush();
    }
}

/// What a write statement binds for the steps it submits, in step order.
struct StepInputs<'s> {
    entity: EntityMetadata<'s>,
    steps: &'s [PlannedStep],
}

impl InputSupplier<WriteInput> for StepInputs<'_> {
    fn rows(&self, _: &WriteInput) -> usize {
        self.steps.len()
    }

    fn value(&self, input: &WriteInput, row: usize) -> Value {
        let step = &self.steps[row];
        input.field().map_or_else(
            || starting(self.entity, step),
            |field| field_value(self.entity, step, field),
        )
    }

    /// Each step's endpoint, where `input` names an As-Of Axis endpoint of
    /// the milestones the steps open, close or address.
    fn temporal_bounds(&self, input: &WriteInput) -> Option<Vec<TemporalBound>> {
        let field = input.field()?;
        self.steps
            .iter()
            .map(|step| field_bound(self.entity, step, field))
            .collect()
    }

    fn native(&self, _: &WriteInput) -> Option<NativeCell> {
        None
    }

    fn document(&self, input: &WriteInput, row: usize) -> Option<String> {
        let step = &self.steps[row];
        if matches!(input, WriteInput::Shared) {
            return shared_document(self.entity, step);
        }
        let field = input.field()?;
        field_document(self.entity, step, field)
    }
}

#[cfg(test)]
mod tests;
