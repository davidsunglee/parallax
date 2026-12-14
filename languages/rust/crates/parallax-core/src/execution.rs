//! Execution: the runtime a database root owns, the attempts a transaction
//! runs in, and one attempt's connection, from its begin to its end.

mod key_allocation;

use std::future::{Future, poll_fn};
use std::num::{NonZeroU64, NonZeroUsize};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::Duration;

use crate::auto_retry::{Attempted, Failure, RetryPolicy, run_with_retry};
use crate::concurrency::Concurrency;
use crate::database_binding::{Binding, ResolvedBinding, resolve};
use crate::database_call::{Pace, call};
use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityMetadata, SequencedKey};
use crate::neutral_type::NeutralType;
use crate::planned_step::PlannedStep;
use crate::port::{
    AccessMode, DatabaseAdapter, DatabasePort, IsolationLevel, PortConnection, ResultSet,
    Statement, TaskId, TransactionEnd, TxnMode,
};
use crate::provenance::{AttemptId, Origin, ReadEvidence, RootId};
use crate::read_delivery::{self, FetchedGraph};
use crate::read_planning::ReadPlan;
use crate::sql::{InputSupplier, StatementCache, StatementShape, WriteInput, binds};
use crate::unit_work::{
    AuthoredMembers, Buffered, Opening, UnitOfWork, WriteEvidence, WriteIntent, WritePlan, enforce,
};
use crate::value::{EntityRow, Value};
use crate::version::Version;
use crate::write_payload::{member_value, observed_version};
use key_allocation::{Allocation, KeyAllocator};

/// The edition of the model a root serves, which every snapshot it delivers
/// carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Edition(NonZeroU64);

/// What a database root owns: the open port, the model it serves, the
/// binding placed over that model, the statements rendered for it, and the
/// keys it reserved from its key sequences.
pub struct Runtime {
    id: RootId,
    port: Box<dyn DatabasePort>,
    model: DomainModel,
    binding: ResolvedBinding,
    statements: StatementCache,
    keys: KeyAllocator,
    edition: Edition,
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

    /// Places `model` as `binding` says, then opens `adapter`. Nothing is
    /// acquired unless the binding places the whole model.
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
            model,
            binding,
            statements: StatementCache::new(capacity),
            keys: KeyAllocator::default(),
            edition: Edition(NonZeroU64::MIN),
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
    /// attempt doomed by a conflict the policy enables runs again, whatever
    /// the closure returned, once its rollback has completed and its connection
    /// is released, after a wait drawn from the policy's backoff.
    ///
    /// # Errors
    ///
    /// The last attempt's failure: the closure's own error when it returned
    /// one, and otherwise the failure that ended the attempt, a failure to
    /// acquire a connection or begin included. A spent bound's failure of
    /// Parallax's own notes how many attempts ran.
    pub async fn run_txn<T, E: From<Error>, B>(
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
    async fn run_attempt<T, E: From<Error>, B>(
        &self,
        access: AccessMode,
        options: &TxnOptions,
        body: &impl Fn(TxnAttempt) -> B,
    ) -> Attempted<T, E>
    where
        B: Future<Output = (TxnAttempt, Result<T, E>)>,
    {
        let (outcome, returned) = match TxnAttempt::begin(self, access, options).await {
            Err(failure) => (TxnOutcome::BeginFailed(failure), None),
            Ok(attempt) => {
                let (attempt, returned) = body(attempt).await;
                let outcome = attempt.end(self, returned.is_ok()).await;
                (outcome, Some(returned))
            }
        };
        outcome.attempted(returned)
    }
}

/// How an attempt ended. The verdict a failure earned is kept apart from
/// whether the closure may run again: a rollback that did not complete ends
/// the invocation whatever its verdict.
enum TxnOutcome {
    Committed,
    /// No connection could be acquired, or the transaction could not begin.
    BeginFailed(Error),
    /// The transaction rolled back, or its commit failed, and its connection
    /// is released.
    RolledBack(Verdict),
    RollbackFailed(Verdict),
}

/// What doomed an attempt that did not commit, and whether its policy
/// permits replay. No failure is held when only the closure's own
/// error rolled it back.
struct Verdict {
    failure: Option<Error>,
    retry_eligible: bool,
}

impl TxnOutcome {
    /// What the attempt comes to, `returned` being what its closure
    /// returned if it ran: a closure that returned a value rolls back only
    /// once doomed.
    fn attempted<T, E: From<Error>>(self, returned: Option<Result<T, E>>) -> Attempted<T, E> {
        let (verdict, rolled_back) = match self {
            Self::Committed => {
                return Attempted::Finished(returned.unwrap_or_else(|| unreachable!()));
            }
            Self::BeginFailed(failure) => return Attempted::Finished(Err(failure.into())),
            Self::RolledBack(verdict) => (verdict, true),
            Self::RollbackFailed(verdict) => (verdict, false),
        };
        let failure = match returned {
            Some(Err(error)) => Failure::Returned(error),
            _ => Failure::Ended(verdict.failure.unwrap_or_else(|| unreachable!())),
        };
        if rolled_back && verdict.retry_eligible {
            Attempted::RetryCandidate(failure)
        } else {
            Attempted::Finished(Err(failure.into_error()))
        }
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

/// Why an attempt can no longer commit.
enum Doom {
    /// A statement or a write's enforcement failed, or the commit did, so
    /// the database transaction is aborted.
    Failed(Error),
    /// An operation was dropped before it completed.
    Abandoned,
}

/// The first doom of an attempt, and the verdict it earned.
struct Doomed {
    doom: Doom,
    retry_eligible: bool,
}

/// One attempt: a connection inside a transaction it began, the options it
/// began with, and what doomed the attempt, if anything has. Dropping it
/// before it ends rolls the transaction back in the background.
pub struct TxnAttempt {
    connection: Option<Box<dyn PortConnection>>,
    access: Access,
    options: TxnOptions,
    doomed: Mutex<Option<Doomed>>,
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
                    Access::ReadWrite(attempt, Box::new(Mutex::new(UnitOfWork::new(attempt))))
                }
            },
            options: options.clone(),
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

    fn state(&self) -> MutexGuard<'_, Option<Doomed>> {
        self.doomed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Dooms the attempt by `doom` unless something already has, classifying
    /// whether the closure may run again once, here, and wakes the writes
    /// waiting for a flush the doom ends.
    fn doom(&self, doom: Doom) {
        {
            let mut state = self.state();
            if state.is_none() {
                let retry_eligible = match &doom {
                    Doom::Failed(failure) => self.options.retry_policy.retry_eligible(failure),
                    Doom::Abandoned => false,
                };
                *state = Some(Doomed {
                    doom,
                    retry_eligible,
                });
            }
        }
        if let Some(mut unit) = self.unit_of_work() {
            unit.wake();
        }
    }

    /// The failure later operations are refused with, if the attempt is
    /// doomed: the failure that doomed it, or for an abandoned operation a
    /// refusal of its own.
    fn doomed(&self) -> Option<Error> {
        self.state().as_ref().map(|doomed| match &doomed.doom {
            Doom::Failed(failure) => failure.clone(),
            Doom::Abandoned => abandoned(),
        })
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
            self.doom(Doom::Failed(failure.clone()));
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

    /// Judges an insertion of `payload` into `entity`: its target, then
    /// every member it states. A key its key sequence allocates may be
    /// absent. `payload` is built only once `entity` is admitted as a
    /// target, since a shape Parallax does not support may have no encoding.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for an insertion the attempt does not
    /// admit or whose payload holds a value Parallax cannot store, or why
    /// the attempt is doomed.
    pub fn open(
        &self,
        entity: EntityMetadata<'_>,
        payload: impl FnOnce() -> AuthoredMembers,
    ) -> Result<Opening, Error> {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        UnitOfWork::open(entity, payload)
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
                opening.keyed(key.member(), allocated)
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
    /// `evidence`, that does what `intent` says. A source is admitted and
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
                Buffered::Unproven(acquisition) => acquisition,
            };
            let stored = self
                .acquire(runtime, acquisition.entity(), acquisition.key())
                .await?;
            buffered = self
                .healthy_unit_of_work()?
                .buffer(UnitOfWork::proved(acquisition, stored)?)?;
        }
    }

    /// The version the stored row of `entity` keyed `key` stands at, read
    /// under the shared lock on the attempt's connection, or none where no
    /// row stands. How many rows the read found is judged before any of
    /// them.
    async fn acquire(
        &self,
        runtime: &Runtime,
        entity: EntityMetadata<'_>,
        key: &[Value],
    ) -> Result<Option<Version>, Error> {
        let plan = ReadPlan::addressed(entity, key)?;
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
        let row = row.entity_row()?;
        Ok(entity
            .version_member()
            .and_then(|version| row.get(version))
            .and_then(Version::of))
    }

    /// Runs every buffered write as the Write Plan its unit of work makes,
    /// Write Group by Write Group, completing each group's writes once every
    /// one of its steps met its count and before a later group runs. A planning
    /// refusal leaves the attempt open. Failed or abandoned execution dooms it.
    async fn flush(&self, runtime: &Runtime) -> Result<(), Error> {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        let plan = match self.unit_of_work() {
            Some(mut unit) if !unit.is_empty() => unit.plan(runtime.model())?,
            _ => return Ok(()),
        };
        self.in_flight(self.run(runtime, &plan), |_| true).await
    }

    async fn run(&self, runtime: &Runtime, plan: &WritePlan) -> Result<(), Error> {
        for group in plan.groups() {
            for span in group.spans() {
                self.submit(runtime, group.steps(span), span.is_membership())
                    .await?;
            }
            self.written().completed(runtime.model(), group);
        }
        Ok(())
    }

    /// Submits `steps`, a span of one Write Group, as one statement, and
    /// holds each step to the rows it must affect, in step order, before
    /// anything later is lowered. A statement answering a count holds the
    /// span's steps to it together: a step alone, a multi-row insert, or a
    /// `membership`. A grouped effect answers the source ordinal of each row
    /// it changed or removed, and each step's count is how often its own
    /// ordinal came back.
    async fn submit(
        &self,
        runtime: &Runtime,
        steps: &[PlannedStep],
        membership: bool,
    ) -> Result<(), Error> {
        let model = runtime.model();
        let entity = model.entity_by_id(steps[0].entity());
        let shape = StatementShape::of(steps, membership);
        let template = runtime
            .statements()
            .template(&shape, model, runtime.binding());
        let inputs = StepInputs { entity, steps };
        let statement = Statement::new(
            Arc::clone(template.sql()),
            binds(template.write_placeholders(), &inputs),
        );
        let statements = [statement];
        if !shape.returns_ordinals() {
            let affected: Vec<u64> = call(self.connection(), &statements, Pace::InOrder).await?;
            return enforce(entity, steps, affected[0]);
        }
        let returned: Vec<Box<dyn ResultSet>> =
            call(self.connection(), &statements, Pace::InOrder).await?;
        ordinal_counts(returned[0].as_ref(), steps.len())?
            .into_iter()
            .zip(steps)
            .try_for_each(|(affected, step)| enforce(entity, std::slice::from_ref(step), affected))
    }

    /// Ends the attempt: flushes what it buffered and commits when
    /// `commit` asks and nothing doomed it, and rolls back otherwise. A
    /// commit runs to completion even if this future is dropped. The
    /// outcome is known only once the connection is released.
    async fn end(mut self, runtime: &Runtime, commit: bool) -> TxnOutcome {
        if commit && let Err(error) = self.flush(runtime).await {
            self.doom(Doom::Failed(error));
        }
        let end = if commit && self.state().is_none() {
            TransactionEnd::Commit
        } else {
            TransactionEnd::Rollback
        };
        let finished = self.finish(end).await;
        match (end, finished) {
            (TransactionEnd::Commit, Ok(())) => TxnOutcome::Committed,
            (TransactionEnd::Commit, Err(failure)) => {
                self.doom(Doom::Failed(failure));
                TxnOutcome::RolledBack(self.verdict())
            }
            (TransactionEnd::Rollback, Ok(())) => TxnOutcome::RolledBack(self.verdict()),
            (TransactionEnd::Rollback, Err(_)) => TxnOutcome::RollbackFailed(self.verdict()),
        }
    }

    /// What doomed the attempt, if anything did, and the verdict it earned.
    fn verdict(&self) -> Verdict {
        Verdict {
            failure: self.doomed(),
            retry_eligible: self
                .state()
                .as_ref()
                .is_some_and(|doomed| doomed.retry_eligible),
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
            self.attempt.doom(Doom::Abandoned);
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
        match *input {
            WriteInput::Member(member) => member_value(self.entity, step, member),
            WriteInput::ObservedVersion => observed_version(self.entity, step),
        }
    }
}

#[cfg(test)]
mod tests;
