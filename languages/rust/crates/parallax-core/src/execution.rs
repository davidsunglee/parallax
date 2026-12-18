//! Execution: the runtime a database root owns, the attempts a transaction
//! runs in, and one attempt's connection, from its begin to its end.

mod key_allocation;

use std::future::{Future, poll_fn};
use std::num::{NonZeroU64, NonZeroUsize};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::Poll;
use std::time::Duration;

use crate::auto_retry::{Attempted, Failure, RetryPolicy, run_with_retry};
use crate::concurrency::Concurrency;
use crate::database_binding::{Binding, ResolvedBinding, TemporalConstraintNames, resolve};
use crate::database_call::{Pace, call};
use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityMetadata, SequencedKey, Temporality};
use crate::neutral_type::NeutralType;
use crate::planned_step::PlannedStep;
use crate::port::{
    AccessMode, DatabaseAdapter, DatabasePort, IsolationLevel, NativeCell, PortConnection,
    ResultSet, Statement, TaskId, TransactionEnd, TxnMode,
};
use crate::provenance::{AttemptId, Origin, ReadEvidence, RootId};
use crate::read_delivery::{self, FetchedGraph};
use crate::read_planning::ReadPlan;
use crate::sql::{InputSupplier, StatementCache, StatementShape, WriteInput, binds};
use crate::temporal_read::TemporalBound;
use crate::unit_work::{
    AcquisitionSpan, AuthoredFields, Buffered, Opening, PlanEntry, StoredRow, UnitOfWork,
    WriteEvidence, WriteGroup, WriteIntent, WriteOrderRules, WritePlan, enforce,
};
use crate::value::{EntityRow, Value};
use crate::value_types::Timestamp;
use crate::write_payload::{field_bound, field_document, field_value, shared_document, starting};
use key_allocation::{Allocation, KeyAllocator};

/// The edition of the model a root serves, which every snapshot it delivers
/// carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Edition(NonZeroU64);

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

/// What a database root owns: the open port, the model it serves, the
/// binding placed over that model, the statements rendered for it, the
/// keys it reserved from its key sequences, and the clock its attempts
/// read their Transaction Instants from.
pub struct Runtime {
    id: RootId,
    port: Box<dyn DatabasePort>,
    model: DomainModel,
    write_order: Arc<WriteOrderRules>,
    binding: ResolvedBinding,
    statements: StatementCache,
    keys: KeyAllocator,
    edition: Edition,
    clock: Box<dyn Clock>,
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Runtime")
            .field("dialect", &self.port.dialect().name())
            .field("edition", &self.edition)
            .finish_non_exhaustive()
    }
}

impl Runtime {
    /// Runs `plan` on `connection`, each fetch locking where its entity's
    /// strategy under `preference` is Locking. Only a writable attempt's
    /// read carries a preference.
    ///
    /// # Errors
    ///
    /// When the statement fails.
    pub async fn read(
        &self,
        connection: &dyn PortConnection,
        plan: &ReadPlan,
        preference: Option<Concurrency>,
    ) -> Result<FetchedGraph, Error> {
        read_delivery::read(
            connection,
            plan,
            preference,
            (self.model(), self.statements(), self.binding()),
        )
        .await
    }

    /// Places `model` as `binding` says, then opens `adapter`, reading
    /// Transaction Instants from `clock`. Nothing is acquired unless the
    /// binding places the whole model.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for a zero capacity or a binding that
    /// does not place the model, and the adapter's failure to open.
    pub async fn open(
        adapter: &dyn DatabaseAdapter,
        model: DomainModel,
        binding: &Binding,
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
        let binding = resolve(binding, &model)?;
        let port = adapter.open(capacity).await?;
        Ok(Self {
            id: RootId::next(),
            port,
            write_order: Arc::new(WriteOrderRules::of(&model)),
            model,
            binding,
            statements: StatementCache::new(capacity),
            keys: KeyAllocator::default(),
            edition: Edition(NonZeroU64::MIN),
            clock,
        })
    }

    /// The root this runtime serves: the managed source whose published
    /// values its writes accept.
    #[must_use]
    pub fn id(&self) -> RootId {
        self.id
    }

    #[must_use]
    pub fn model(&self) -> &DomainModel {
        &self.model
    }

    #[must_use]
    pub fn edition(&self) -> Edition {
        self.edition
    }

    pub(crate) fn binding(&self) -> &ResolvedBinding {
        &self.binding
    }

    pub(crate) fn statements(&self) -> &StatementCache {
        &self.statements
    }

    /// A lease on a connection.
    ///
    /// # Errors
    ///
    /// When no connection could be acquired.
    pub async fn acquire(&self) -> Result<Box<dyn PortConnection>, Error> {
        Ok(self.port.acquire().await?)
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
    /// `options`, each on a fresh connection and transaction, until one
    /// finishes or the retry policy's bound is spent. `body` takes the
    /// attempt, runs the application's closure over it and hands it back
    /// with what the closure returned. An attempt commits when the closure
    /// returns `Ok` and nothing doomed it, and rolls back otherwise. An
    /// eligible conflict can replay the closure after rollback and release
    /// unless the closure returned a different error (see [`TransactionError`]).
    ///
    /// # Errors
    ///
    /// The last attempt's failure: the closure's own error when it returned
    /// one, and otherwise the failure that ended the attempt, a failure to
    /// acquire a connection or begin included. A spent bound's failure of
    /// Parallax's own notes how many attempts ran.
    pub async fn run_txn<T, E: TransactionError, B>(
        &self,
        access: AccessMode,
        options: &TxnOptions,
        body: impl Fn(TxnAttempt) -> B,
    ) -> Result<T, E>
    where
        B: Future<Output = (TxnAttempt, Result<T, E>)>,
    {
        run_with_retry(
            &options.retry_policy,
            |delay| self.wait(delay),
            || self.run_attempt(access, options, &body),
        )
        .await
    }

    /// One attempt, from its acquisition to its end: the one place an
    /// attempt's outcome is made.
    async fn run_attempt<T, E: TransactionError, B>(
        &self,
        access: AccessMode,
        options: &TxnOptions,
        body: &impl Fn(TxnAttempt) -> B,
    ) -> Attempted<T, E>
    where
        B: Future<Output = (TxnAttempt, Result<T, E>)>,
    {
        let attempt = match TxnAttempt::begin(self, access, options).await {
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

/// One attempt: a connection inside a transaction it began, the options it
/// began with, its Transaction Instant once a flush read it, and what doomed
/// the attempt, if anything has. Dropping it before it ends rolls the
/// transaction back in the background.
pub struct TxnAttempt {
    connection: Option<Box<dyn PortConnection>>,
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

impl TxnAttempt {
    /// Acquires a connection and begins a transaction on it in `access`
    /// mode, at the isolation level of `options`.
    ///
    /// # Errors
    ///
    /// When no connection could be acquired or the transaction could not
    /// begin; the connection is released.
    async fn begin(
        runtime: &Runtime,
        access: AccessMode,
        options: &TxnOptions,
    ) -> Result<Self, Error> {
        let connection = runtime.acquire().await?;
        connection
            .begin(TxnMode {
                access,
                isolation: options.isolation(),
            })
            .await?;
        Ok(Self {
            connection: Some(connection),
            access: match access {
                AccessMode::ReadOnly => Access::ReadOnly,
                AccessMode::ReadWrite => {
                    let attempt = AttemptId::next();
                    let unit = UnitOfWork::new(attempt, Arc::clone(&runtime.write_order));
                    Access::ReadWrite(attempt, Box::new(Mutex::new(unit)))
                }
            },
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

    /// Keep the first failure and wake any writes waiting on the flush.
    fn doom(&self, failure: Error) {
        self.state().get_or_insert(failure);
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
        let outcome = operation.await;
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
        runtime: &Runtime,
        plan: &ReadPlan,
    ) -> Result<(FetchedGraph, Origin), Error> {
        self.flush(runtime).await?;
        let origin = match &self.access {
            Access::ReadOnly => Origin::ReadOnlyTxn,
            Access::ReadWrite(attempt, _) => Origin::TxnAttempt(ReadEvidence::now(*attempt)),
        };
        let fetched = self
            .in_flight(
                runtime.read(self.connection(), plan, self.preference()),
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
        payload: impl FnOnce() -> AuthoredFields,
    ) -> Result<Opening, Error> {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        UnitOfWork::open(entity, (valid_from, until), payload)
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
        runtime: &Runtime,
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
    }

    /// A value for `key` from the sequence it declares, handed out ahead of
    /// the insert that states it and inserting nothing, as
    /// [`Self::insert`] allocates one for a key its opening omits.
    ///
    /// # Errors
    ///
    /// As an insert's allocation, or why the attempt is doomed.
    pub async fn next_key(&self, runtime: &Runtime, key: SequencedKey<'_>) -> Result<Value, Error> {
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
    async fn allocate(&self, runtime: &Runtime, key: SequencedKey<'_>) -> Result<Value, Error> {
        let allocation = Allocation::of(key, runtime.binding());
        let refill = async {
            if let Some(key) = runtime.keys.take(&allocation) {
                return Ok(key);
            }
            let connection = runtime.port.acquire_for_reservation().await?;
            if let Some(key) = runtime.keys.take(&allocation) {
                connection.release();
                return Ok(key);
            }
            let dialect = runtime.port.dialect();
            let statements = [allocation.statement(dialect)];
            let answered: Vec<Box<dyn ResultSet>> =
                call(connection.as_ref(), &statements, Pace::InOrder)
                    .await
                    .map_err(|failure| allocation.failed(failure, dialect))?;
            let block = allocation.block(answered[0].as_ref())?;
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
        runtime: &Runtime,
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
                .acquire(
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
    async fn acquire(
        &self,
        runtime: &Runtime,
        entity: EntityMetadata<'_>,
        key: &[Value],
        valid_from: Option<Timestamp>,
    ) -> Result<Option<StoredRow>, Error> {
        let plan = ReadPlan::addressed(entity, key, valid_from)?;
        let fetched = self
            .in_flight(
                runtime.read(self.connection(), &plan, self.preference()),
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
    /// of its steps met its count and before anything later runs. Any
    /// failure planning or running a stage dooms the attempt, and so does
    /// abandoned execution, a coverage read's and a deferred write's binding
    /// included.
    async fn flush(&self, runtime: &Runtime) -> Result<(), Error> {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        let instant = || *self.instant.get_or_init(|| runtime.clock.now());
        let planned = match self.unit_of_work() {
            Some(mut unit) if !unit.is_empty() => unit.plan(runtime.model(), instant),
            _ => return Ok(()),
        };
        let plan = planned.inspect_err(|refused| self.doom(refused.clone()))?;
        self.in_flight(self.staged(runtime, plan), |_| true).await
    }

    /// Runs `first`, the flush's first stage, then settles and runs each
    /// later stage once every earlier one completed.
    async fn staged(&self, runtime: &Runtime, first: WritePlan) -> Result<(), Error> {
        let instant = || *self.instant.get_or_init(|| runtime.clock.now());
        let mut plan = Some(first);
        while let Some(stage) = plan {
            self.run(runtime, stage).await?;
            plan = self.written().next_stage(runtime.model(), &instant)?;
        }
        Ok(())
    }

    async fn run(&self, runtime: &Runtime, plan: WritePlan) -> Result<(), Error> {
        for entry in plan.into_entries() {
            match entry {
                PlanEntry::Group(group) => self.execute(runtime, &group).await?,
                PlanEntry::Span(span) => self.cover(runtime, span).await?,
            }
        }
        Ok(())
    }

    /// Submits every span of `group` and completes its writes.
    async fn execute(&self, runtime: &Runtime, group: &WriteGroup) -> Result<(), Error> {
        for span in group.spans() {
            self.submit(runtime, group.steps(span), span.is_collapsed())
                .await?;
        }
        self.written().completed(group);
        Ok(())
    }

    /// Runs `span`'s deferred writes at its turn: whenever its leading
    /// writes' coverage is read, they bind as one Write Group under the
    /// unit's ownership as it then stands, which runs and completes before
    /// the next coverage read, each read with every part its statement
    /// names. The unit's lock is never held across a statement.
    async fn cover(&self, runtime: &Runtime, span: AcquisitionSpan) -> Result<(), Error> {
        let model = runtime.model();
        let instant = || *self.instant.get_or_init(|| runtime.clock.now());
        let mut acquiring = self.written().begin(span)?;
        loop {
            let ready = self.written().bound(model, &mut acquiring, &instant)?;
            if let Some(group) = ready {
                self.execute(runtime, &group).await?;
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
                .read(self.connection(), &plan, Some(concurrency))
                .await?;
            let rows = fetched
                .concrete_rows()
                .flat_map(|concrete| concrete.rows())
                .map(read_delivery::FetchedRow::entity_row)
                .collect::<Result<Vec<_>, Error>>()?;
            acquiring.received(entity, rows);
        }
    }

    /// Submits `steps`, a span of one Write Group, as one statement, and
    /// holds each step to the rows it must affect, in step order, before
    /// anything later is lowered. A statement answering a count holds the
    /// span's steps to it together: a step alone, a multi-row insert, or a
    /// `collapsed` unit. A grouped effect answers the source ordinal of each row
    /// it changed or removed, and each step's count is how often its own
    /// ordinal came back.
    async fn submit(
        &self,
        runtime: &Runtime,
        steps: &[PlannedStep],
        collapsed: bool,
    ) -> Result<(), Error> {
        let model = runtime.model();
        let entity = model.entity_by_id(steps[0].entity());
        let shape = StatementShape::of(steps, collapsed);
        let template = runtime
            .statements()
            .template(&shape, model, runtime.binding());
        let inputs = StepInputs { entity, steps };
        let statement = Statement::new(
            Arc::clone(template.sql()),
            binds(template.write_placeholders(), &inputs),
        );
        let statements = [statement];
        let overlap = |failure| recognized(failure, runtime, entity);
        if !shape.returns_ordinals() {
            let affected: Vec<u64> = call(self.connection(), &statements, Pace::InOrder)
                .await
                .map_err(overlap)?;
            return enforce(entity, steps, affected[0]);
        }
        let returned: Vec<Box<dyn ResultSet>> = call(self.connection(), &statements, Pace::InOrder)
            .await
            .map_err(overlap)?;
        ordinal_counts(returned[0].as_ref(), steps.len())?
            .into_iter()
            .zip(steps)
            .try_for_each(|(affected, step)| enforce(entity, std::slice::from_ref(step), affected))
    }

    /// Finish and release the connection before inspecting a returned error.
    /// Once commit starts it runs to completion even if this future is dropped.
    async fn end<T, E: TransactionError>(
        mut self,
        runtime: &Runtime,
        returned: Result<T, E>,
    ) -> Attempted<T, E> {
        let failure = match returned {
            Err(error) => Failure::Returned(error),
            Ok(_) => match self.flush(runtime).await {
                Err(error) => Failure::Ended(error),
                Ok(()) => {
                    return match self.finish(TransactionEnd::Commit).await {
                        Ok(()) => Attempted::Finished(returned),
                        Err(error) => self.failed(Failure::Ended(error), true),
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
        self.connection.as_deref().unwrap_or_else(|| unreachable!())
    }

    async fn finish(&mut self, end: TransactionEnd) -> Result<(), Error> {
        let connection = self.connection.take().unwrap_or_else(|| unreachable!());
        connection.finish(end).await.map(drop).map_err(Error::from)
    }
}

/// `failure`, a statement writing `entity`'s rows failed with, marked as a
/// temporal overlap where the database reports it as the dialect's
/// exclusion violation of the exclusion the binding names on the very
/// table the statement wrote, and unchanged otherwise.
fn recognized(failure: Error, runtime: &Runtime, entity: EntityMetadata<'_>) -> Error {
    let binding = runtime.binding();
    let table = entity.mapping().and_then(|mapping| {
        binding.table(
            runtime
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
    let ordinals = (0..returned.len())
        .map(|index| {
            let row = returned.row(index);
            let width = row.width();
            if width != 1 {
                return Err(integrity(&format!(
                    "answers {width} cells in row {index}, not one ordinal"
                )));
            }
            let Ok(Value::Int64(ordinal)) = row.value(0, NeutralType::Int64) else {
                return Err(integrity(&format!(
                    "answers row {index} no integer ordinal"
                )));
            };
            usize::try_from(ordinal)
                .ok()
                .filter(|ordinal| (1..=presented).contains(ordinal))
                .ok_or_else(|| {
                    integrity(&format!(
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

fn integrity(problem: &str) -> Error {
    Error::new(
        ErrorKind::Internal,
        "write-result-integrity-violated",
        format!("a grouped effect's result {problem}"),
    )
}

impl Drop for TxnAttempt {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            drop(connection.finish(TransactionEnd::Rollback));
        }
    }
}

/// An operation in flight, which dooms its attempt if dropped before it
/// completes.
struct InFlight<'a> {
    attempt: &'a TxnAttempt,
    /// Whether the operation is still to complete.
    armed: bool,
}

impl InFlight<'_> {
    fn completed(mut self) {
        self.armed = false;
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.attempt.doom(abandoned());
        }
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
