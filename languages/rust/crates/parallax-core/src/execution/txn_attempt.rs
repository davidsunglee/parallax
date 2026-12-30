//! One attempt of a transaction, from its begin to its end: what it reads,
//! buffers and flushes on its connection, and what dooms it.

use std::any::type_name;
use std::future::{Future, poll_fn};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::Poll;

use super::key_allocation::Allocation;
use super::{
    AdoptedSelection, DatabaseRuntime, LeasedConnection, OperationRouting, ReadConnection,
    StreamRead, TransactionError, TransactionOptions,
};
use crate::auto_retry::{Attempted, Failure};
use crate::concurrency::Concurrency;
use crate::database_binding::TemporalConstraintNames;
use crate::database_call::{AnsweredCall, call, call_run, integrity_violation};
use crate::error::{Error, ErrorKind};
use crate::execution_lifecycle::{
    AttemptActivity, AttemptPhase, CallParent, DatabaseCallKind, FetchActivity, FinishedCall,
    FlushTrigger, InvocationActivity, ReadActivity, ReadPurpose, ReleaseActivity, StreamActivity,
};
use crate::model::{EntityIdentity, EntityMetadata, SequencedKey, Temporality};
use crate::planned_step::{PlannedStep, StatementSpan};
use crate::port::{
    AccessMode, NativeCell, OrderedWriteTransport, PortConnection, ResultSet, Statement,
    TransactionEnd, TransactionMode,
};
use crate::provenance::{AttemptId, ModelEdition, ObjectOrigin, ReadEvidence, RootId};
use crate::read_delivery::{self, FetchedGraph};
use crate::read_planning::ReadPlan;
use crate::row::EntityRow;
use crate::sql::{InputSupplier, StatementShape, WriteInput, binds};
use crate::temporal_read::TemporalBound;
use crate::unit_work::{
    AcquisitionSpan, AdmittedInsertion, AuthoredPayload, Buffered, PlanEntry, StoredRow,
    UnitOfWork, WriteEvidence, WriteGroup, WriteIntent, WritePlan, enforce,
};
use crate::value::{NeutralType, Timestamp, Value};
use crate::write_payload::{field_bound, field_document, field_value, shared_document, starting};

/// One attempt: the runtime it runs on, which it shares in keeping open, the
/// selection it adopted, with its statements, a connection inside a
/// transaction it began, the options it began with, its Transaction Instant
/// once a flush read it, what doomed the attempt, if anything has, and what
/// observes it. Everything the attempt reads, plans, locks, allocates or
/// writes runs on that one runtime under that one selection, and every failure
/// it hands out reports the selection's edition. Dropping it before it ends
/// rolls the transaction back in the background.
pub struct TransactionAttempt<X> {
    runtime: Arc<DatabaseRuntime<X>>,
    adopted: Arc<AdoptedSelection<X>>,
    connection: Option<LeasedConnection>,
    access: Access,
    options: TransactionOptions,
    instant: OnceLock<Timestamp>,
    doomed: Mutex<Option<Error>>,
    /// Dropped last, so the attempt finishes once everything under it has.
    activity: AttemptActivity,
}

/// What an attempt's access mode gives it: a writable attempt's identity
/// and unit of work, which a read-only attempt has none of.
enum Access {
    ReadOnly,
    ReadWrite(AttemptId, Box<Mutex<UnitOfWork>>),
}

/// What an operation of an attempt that is dropped unfinished dooms it with.
pub(super) fn abandoned() -> Error {
    Error::new(
        ErrorKind::Usage,
        "attempt-rollback-only",
        "an operation of this transaction was abandoned, so it can only roll back",
    )
}

impl<X> TransactionAttempt<X> {
    /// Acquires a connection from `routing` inside a transaction in `access`
    /// mode, at the isolation level of `options`, to run on `runtime` under
    /// `adopted`, as `activity`.
    ///
    /// # Errors
    ///
    /// When no connection could be acquired or the transaction could not
    /// begin, reporting `adopted`'s edition; the connection is released.
    pub(super) async fn begin(
        runtime: Arc<DatabaseRuntime<X>>,
        routing: &OperationRouting,
        adopted: Arc<AdoptedSelection<X>>,
        access: AccessMode,
        options: &TransactionOptions,
        mut activity: AttemptActivity,
    ) -> Result<Self, Error> {
        let mode = TransactionMode {
            access,
            isolation: options.isolation(),
        };
        let connection = routing
            .acquire(activity.connection_owner(), Some(mode))
            .await
            .map_err(|failure| adopted.stamped(failure))?;
        activity.entered(AttemptPhase::Callback);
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
            runtime,
            adopted,
            connection: Some(connection),
            access,
            options: options.clone(),
            instant: OnceLock::new(),
            doomed: Mutex::new(None),
            activity,
        })
    }

    /// The runtime the attempt runs on.
    pub(super) fn runtime(&self) -> &Arc<DatabaseRuntime<X>> {
        &self.runtime
    }

    /// The root the attempt runs on.
    #[must_use]
    pub fn root(&self) -> RootId {
        self.runtime.id()
    }

    /// The options the attempt's transaction resolved.
    #[must_use]
    pub fn options(&self) -> &TransactionOptions {
        &self.options
    }

    /// The selection the attempt adopted, with its statements.
    #[must_use]
    pub fn adopted_selection(&self) -> &Arc<AdoptedSelection<X>> {
        &self.adopted
    }

    /// The edition of the selection the attempt adopted.
    #[must_use]
    pub fn edition(&self) -> &ModelEdition {
        self.adopted.edition()
    }

    /// `failure` reporting the attempt's edition, unless it already reports
    /// one. A failure is stamped before the attempt keeps it as what doomed
    /// it, so the failure a closure propagates stays the one that doomed.
    fn stamped(&self, failure: Error) -> Error {
        self.adopted.stamped(failure)
    }

    /// Refuses an operation as [`DatabaseRuntime::refuse_reentry`] does,
    /// reporting the attempt's edition and leaving the attempt as it stood.
    ///
    /// # Errors
    ///
    /// As [`DatabaseRuntime::refuse_reentry`].
    pub fn refuse_reentry(&self) -> Result<(), Error> {
        self.runtime
            .refuse_reentry()
            .map_err(|refusal| self.stamped(refusal))
    }

    /// The concurrency preference the attempt's reads and writes take,
    /// which only a writable attempt carries.
    fn preference(&self) -> Option<Concurrency> {
        self.options.preference_in(match self.access {
            Access::ReadOnly => AccessMode::ReadOnly,
            Access::ReadWrite(..) => AccessMode::ReadWrite,
        })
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

    /// Runs `operation` under the abandon guard: dropping it before it
    /// completes dooms the attempt, and so does a failure `dooms` names.
    async fn in_flight<T>(
        &self,
        operation: impl Future<Output = Result<T, Error>>,
        dooms: impl FnOnce(&Error) -> bool,
    ) -> Result<T, Error> {
        let guard = AbandonGuard {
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

    /// Runs `plan` for `purpose` on the attempt's connection, once every write
    /// buffered before it is flushed, and answers what `publish` makes of what
    /// it fetched and of the origin its rows carry. A doomed attempt refuses
    /// it. A statement failure dooms the attempt, since it aborts the database
    /// transaction; a refusal of the read's own, such as a second row where one
    /// was asked for, does not.
    ///
    /// # Errors
    ///
    /// As [`DatabaseRuntime::refuse_reentry`], the flush's or the read's
    /// failure, or why the attempt is doomed, and as `publish` does.
    pub async fn read<T>(
        &self,
        plan: &ReadPlan,
        purpose: ReadPurpose,
        publish: impl FnOnce(FetchedGraph, ObjectOrigin) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.refuse_reentry()?;
        self.flush(FlushTrigger::ReadDependency).await?;
        let target = plan.target(self.adopted.model());
        let read = self.activity.read(target, purpose);
        let origin = self.read_origin();
        self.run_fetch(read, plan, |fetched| publish(fetched, origin))
            .await
    }

    /// Opens the stream of what `plan` reads in pages of `page_size` roots, for
    /// `purpose`, and answers it with the plan of its first page. It flushes and
    /// reads nothing.
    ///
    /// # Errors
    ///
    /// As [`DatabaseRuntime::refuse_reentry`] and [`ReadPlan::streamed`], or
    /// why the attempt is doomed.
    pub fn stream(
        &self,
        plan: ReadPlan,
        page_size: u64,
        purpose: ReadPurpose,
    ) -> Result<(StreamRead<'_, X>, ReadPlan), Error> {
        self.refuse_reentry()?;
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        let first = plan.streamed(page_size)?;
        let target = first.target(self.adopted.model());
        let activity = self.activity.stream(target, purpose, page_size);
        Ok((StreamRead::of_attempt(self, activity), first))
    }

    /// Runs `plan`, a page of `stream`, as [`Self::read`] runs a read, and
    /// answers what it fetched.
    pub(super) async fn page(
        &self,
        stream: &StreamActivity,
        plan: &ReadPlan,
    ) -> Result<(FetchedGraph, ObjectOrigin), Error> {
        self.refuse_reentry()?;
        self.flush(FlushTrigger::ReadDependency).await?;
        let origin = self.read_origin();
        self.run_fetch(stream.page(), plan, |fetched| Ok((fetched, origin)))
            .await
    }

    /// The origin of rows a read starting now fetches.
    fn read_origin(&self) -> ObjectOrigin {
        match &self.access {
            Access::ReadOnly => ObjectOrigin::ReadOnlyTransaction,
            Access::ReadWrite(attempt, _) => {
                ObjectOrigin::TransactionAttempt(ReadEvidence::now(*attempt))
            }
        }
    }

    /// Runs `plan` as `activity` on the attempt's connection, flushing nothing.
    /// A statement failure dooms the attempt.
    async fn run_fetch<T>(
        &self,
        activity: impl FetchActivity,
        plan: &ReadPlan,
        publish: impl FnOnce(FetchedGraph) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let connection = ReadConnection::Held(self.connection());
        let preference = self.preference();
        self.in_flight(
            self.runtime.run_fetch(
                activity,
                connection,
                plan,
                preference,
                &self.adopted,
                publish,
            ),
            |failure| failure.kind() == ErrorKind::Database,
        )
        .await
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
    ) -> Result<AdmittedInsertion, Error> {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        UnitOfWork::open(entity, (valid_from, until), payload)
            .map_err(|failure| self.stamped(failure))
    }

    /// Buffers `insertion`, answering the row it opens and the origin of the
    /// value it answers. A key the insertion omits is first allocated from
    /// its key sequence, so a refused row spends no key and a failed
    /// allocation buffers nothing.
    ///
    /// # Errors
    ///
    /// As [`DatabaseRuntime::refuse_reentry`], a [`ErrorKind::Usage`] error for
    /// an object this attempt already inserted, the allocation's failure, or
    /// why the attempt is doomed.
    pub async fn insert(
        &self,
        entity: EntityMetadata<'_>,
        insertion: AdmittedInsertion,
    ) -> Result<(EntityRow, ObjectOrigin), Error> {
        self.refuse_reentry()?;
        let insertion = match insertion.omitted_key(entity) {
            None => insertion,
            Some(key) => {
                let allocated = self.allocate(key).await?;
                insertion.keyed(key.field(), allocated)
            }
        };
        self.healthy_unit_of_work()?
            .insert(entity, insertion)
            .map(|(row, authority)| (row, ObjectOrigin::Inserted(authority)))
            .map_err(|failure| self.stamped(failure))
    }

    /// A value for `entity`'s key from the sequence it declares, handed out
    /// ahead of the insert that states it and inserting nothing, as
    /// [`Self::insert`] allocates one for a key its insertion omits.
    ///
    /// # Errors
    ///
    /// As [`DatabaseRuntime::refuse_reentry`], why the attempt is doomed,
    /// `key-sequence-undeclared` for a key that declares no sequence, or as
    /// an insert's allocation.
    pub async fn next_key(&self, entity: EntityMetadata<'_>) -> Result<Value, Error> {
        self.refuse_reentry()?;
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        let key = entity.sequenced_key().ok_or_else(|| {
            self.stamped(Error::new(
                ErrorKind::Usage,
                "key-sequence-undeclared",
                format!("the key of {} declares no key sequence", entity.identity()),
            ))
        })?;
        self.allocate(key).await
    }

    /// A value for `key` from the sequence it declares, under the abandon
    /// guard: the next one the root's reservation holds, or the first of a
    /// block refilled for it, which is a Read of its own.
    ///
    /// # Errors
    ///
    /// `key-sequence-missing`, `key-sequence-mismatch` or
    /// `key-sequence-exhausted`, or the reservation's own failure. None hands
    /// out a key, and none dooms the attempt.
    async fn allocate(&self, key: SequencedKey<'_>) -> Result<Value, Error> {
        let allocation = Allocation::of(key, self.adopted.binding());
        let allocated = async {
            if let Some(key) = self.runtime.keys.take(&allocation) {
                return Ok(key);
            }
            let target = key.entity().identity();
            let read = self.activity.read(target, ReadPurpose::Reservation);
            let reserved = reserve(&self.runtime, &read, target, &allocation).await;
            read.finished(&reserved);
            reserved.map_err(|failure| allocation.failed(failure, self.runtime.port.dialect()))
        };
        self.in_flight(allocated, |_| false).await
    }

    /// Admits and buffers a write of an existing object, licensed by
    /// `evidence`, that does what `intent` says over the Valid-Time window
    /// `[valid_from, until)` its author stated: a source's write starts where
    /// its source stands, so it states no `valid_from`, and a window open
    /// where `until` is absent. A source is admitted and buffered only while
    /// no flush is in flight, so its write starts from the state the flush
    /// leaves. A stated target under the Locking strategy first participates
    /// in its object's stored state: unless a pending write of that state
    /// stands in, the row is read under the shared lock, with nothing flushed
    /// and nothing published.
    ///
    /// # Errors
    ///
    /// As [`DatabaseRuntime::refuse_reentry`], a [`ErrorKind::Usage`] error for
    /// a write the attempt does not admit or whose payload holds a value
    /// Parallax cannot store, a [`ErrorKind::Precondition`] error for a Locking
    /// stated target whose row does not stand at the version its caller states,
    /// the read's failure, or why the attempt is doomed.
    pub async fn write(
        &self,
        evidence: WriteEvidence<'_>,
        window: (Option<Timestamp>, Option<Timestamp>),
        intent: WriteIntent<'_>,
    ) -> Result<(), Error> {
        self.refuse_reentry()?;
        self.admitted(evidence, window, intent)
            .await
            .map_err(|failure| self.stamped(failure))
    }

    /// Admits and buffers the write [`Self::write`] describes.
    async fn admitted(
        &self,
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
                self.runtime.id(),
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
        entity: EntityMetadata<'_>,
        key: &[Value],
        valid_from: Option<Timestamp>,
    ) -> Result<Option<StoredRow>, Error> {
        let plan = ReadPlan::addressed(entity, key, valid_from)?;
        let purpose = ReadPurpose::RowAcquisition;
        let read = self.activity.read(entity.identity(), purpose);
        self.run_fetch(read, &plan, |fetched| stored_row(entity, key, &fetched))
            .await
    }

    /// Runs every buffered write, for the reason `trigger` gives, as the Write
    /// Plan its unit of work makes, entry by entry, completing each Write
    /// Group's writes once every one of its steps met its count and before
    /// anything later runs. One flush of the attempt runs at a time: a flush
    /// that meets another waits for it to end, then runs whatever is buffered
    /// by then. Any failure planning or running a stage dooms the attempt, and
    /// so does abandoned execution, the wait, a coverage read's and a deferred
    /// write's binding included.
    async fn flush(&self, trigger: FlushTrigger) -> Result<(), Error> {
        // Held outside the guard of the stages it covers, so an abandoned
        // flush dooms the attempt before it wakes what waits on it.
        let Some(_turn) = self.in_flight(self.flush_turn(), |_| false).await? else {
            return Ok(());
        };
        if self.written().is_empty() {
            return Ok(());
        }
        let flush = self.activity.flush(trigger);
        let staged = self.staged(flush.call_parent());
        let flushed = self.in_flight(staged, |_| true).await;
        flush.finished(&flushed);
        flushed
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
    /// runs each later stage once every earlier one completed. Every Database
    /// Call of it is one of `flush`.
    async fn staged(&self, flush: CallParent<'_>) -> Result<(), Error> {
        let instant = || *self.instant.get_or_init(|| self.runtime.clock.now());
        let model = self.adopted.model();
        let mut plan = Some(self.written().plan(model, instant)?);
        while let Some(stage) = plan {
            self.run(flush, stage).await?;
            plan = self.written().next_stage(model, &instant)?;
        }
        Ok(())
    }

    async fn run(&self, flush: CallParent<'_>, plan: WritePlan) -> Result<(), Error> {
        for entry in plan.into_entries() {
            match entry {
                PlanEntry::Group(group) => self.execute(flush, &group).await?,
                PlanEntry::Span(span) => self.cover(flush, span).await?,
            }
        }
        Ok(())
    }

    /// Submits every span of `group` and completes its writes. Each run of
    /// single-row effects goes in one invocation where the connection holds
    /// ordered write transport, and every statement alone where it does not.
    async fn execute(&self, flush: CallParent<'_>, group: &WriteGroup) -> Result<(), Error> {
        let transport = self.connection().ordered_write_transport();
        for spans in group.chunked_spans() {
            match (transport, spans) {
                (Some(transport), [_, _, ..]) => {
                    self.submit_run(flush, transport, group, spans).await?;
                }
                _ => {
                    for span in spans {
                        self.submit(flush, group.steps(span), span.is_collapsed())
                            .await?;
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
    async fn cover(&self, flush: CallParent<'_>, span: AcquisitionSpan) -> Result<(), Error> {
        let model = self.adopted.model();
        let instant = || *self.instant.get_or_init(|| self.runtime.clock.now());
        let mut acquiring = self.written().begin(span)?;
        loop {
            let ready = self.written().bound(model, &mut acquiring, &instant)?;
            if let Some(group) = ready {
                self.execute(flush, &group).await?;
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
            let fetched = self
                .runtime
                .read(
                    flush,
                    self.connection(),
                    &plan,
                    Some(concurrency),
                    &self.adopted,
                )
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
    async fn submit(
        &self,
        flush: CallParent<'_>,
        steps: &[PlannedStep],
        collapsed: bool,
    ) -> Result<(), Error> {
        let target = self.written_entity(steps).identity();
        let kind = DatabaseCallKind::Write;
        let (statement, returns_ordinals) = self.lowered(steps, collapsed);
        if !returns_ordinals {
            let AnsweredCall { answer, call } =
                call(flush, target, kind, self.connection(), &statement).await;
            return self.enforce_write_answer(flush, steps, call, answer.map(Affected::Together));
        }
        let AnsweredCall { answer, call } =
            call::<Box<dyn ResultSet>>(flush, target, kind, self.connection(), &statement).await;
        let affected = match answer {
            Ok(returned) => Ok(Affected::Each(ordinal_counts(
                returned.as_ref(),
                steps.len(),
            )?)),
            Err(failure) => Err(failure),
        };
        self.enforce_write_answer(flush, steps, call, affected)
    }

    /// Submits `spans`, a run of single-row effects of `group`, in one
    /// invocation of `transport`, and holds each confirmed outcome to its own
    /// step in the order presented before anything later is lowered. An
    /// earlier shortfall therefore outranks a later statement's failure, and
    /// each outranks an interruption.
    async fn submit_run(
        &self,
        flush: CallParent<'_>,
        transport: &dyn OrderedWriteTransport,
        group: &WriteGroup,
        spans: &[StatementSpan],
    ) -> Result<(), Error> {
        let statements: Vec<Statement> = spans
            .iter()
            .map(|span| self.lowered(group.steps(span), span.is_collapsed()).0)
            .collect();
        let target = |index: usize| self.written_entity(group.steps(&spans[index])).identity();
        let run = call_run(flush, transport, &statements, target).await?;
        for (AnsweredCall { answer, call }, span) in run.confirmed().zip(spans) {
            let affected = answer.map(Affected::Together);
            self.enforce_write_answer(flush, group.steps(span), call, affected)?;
        }
        run.interruption().map_or(Ok(()), Err)
    }

    /// Holds `steps`, a span of one Write Group, to what the statement
    /// submitting them answered. A failure, the statement's or a count's, is
    /// caused by `call`.
    fn enforce_write_answer(
        &self,
        flush: CallParent<'_>,
        steps: &[PlannedStep],
        call: FinishedCall,
        answer: Result<Affected, Error>,
    ) -> Result<(), Error> {
        let entity = self.written_entity(steps);
        let enforced = match answer {
            Err(failure) => Err(recognized(failure, &self.adopted, entity)),
            Ok(Affected::Together(affected)) => enforce(entity, steps, affected),
            Ok(Affected::Each(counts)) => {
                counts
                    .into_iter()
                    .zip(steps)
                    .try_for_each(|(affected, step)| {
                        enforce(entity, std::slice::from_ref(step), affected)
                    })
            }
        };
        flush.attribute_failure_to(call, enforced)
    }

    /// Finish and release the connection before inspecting a returned error.
    /// Once commit starts it runs to completion even if this future is dropped.
    /// A confirmed commit is recorded in `invocation` before anything is
    /// awaited.
    pub(super) async fn end<T, E: TransactionError>(
        mut self,
        invocation: &InvocationActivity,
        returned: Result<T, E>,
    ) -> Attempted<T, E> {
        let failure = match returned {
            Err(error) => Failure::Returned(error),
            Ok(returned) => match self.pre_commit().await {
                Err(failure) => Failure::Ended(failure),
                Ok(()) => return self.commit(invocation, returned).await,
            },
        };
        let eligible = self.failed(&failure);
        let (rolled_back, release) = self.finish(TransactionEnd::Rollback).await;
        if let Err(failure) = &rolled_back {
            self.activity.rollback_failed(failure);
        }
        release.await;
        attempted(failure, eligible && rolled_back.is_ok())
    }

    async fn commit<T, E: TransactionError>(
        mut self,
        invocation: &InvocationActivity,
        returned: T,
    ) -> Attempted<T, E> {
        self.activity.entered(AttemptPhase::Commit);
        let (committed, release) = self.finish(TransactionEnd::Commit).await;
        let ended = match committed {
            Ok(()) => {
                invocation.committed();
                self.activity.committed();
                Attempted::Finished(Ok(returned))
            }
            Err(failure) => {
                let failure = Failure::Ended(self.stamped(failure));
                let eligible = self.failed(&failure);
                attempted(failure, eligible)
            }
        };
        release.await;
        ended
    }

    /// Flushes what the closure left buffered, unless it doomed the attempt.
    async fn pre_commit(&mut self) -> Result<(), Error> {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        self.activity.entered(AttemptPhase::PreCommit);
        self.flush(FlushTrigger::PreCommit).await
    }

    /// Records that the attempt failed with `failure`, answering whether that
    /// may replay the closure.
    fn failed<E: TransactionError>(&mut self, failure: &Failure<E>) -> bool {
        let (type_name, propagated, ended_it) = match failure {
            Failure::Ended(failure) => (type_name::<Error>(), Some(failure), true),
            Failure::Returned(error) => {
                let propagated = error.parallax_error();
                let ended_it = self
                    .doomed()
                    .zip(propagated)
                    .is_some_and(|(first, returned)| first.same_failure(returned));
                (type_name::<E>(), propagated, ended_it)
            }
        };
        let policy = self.options.retry_policy;
        let eligible = ended_it && propagated.is_some_and(|error| policy.retry_eligible(error));
        self.activity.failed(type_name, propagated, eligible);
        eligible
    }

    /// The attempt's connection, which only ending the attempt takes away.
    fn connection(&self) -> &dyn PortConnection {
        let leased = self.connection.as_ref().unwrap_or_else(|| unreachable!());
        leased.connection()
    }

    async fn finish(&mut self, end: TransactionEnd) -> (Result<(), Error>, ReleaseActivity) {
        let connection = self.connection.take().unwrap_or_else(|| unreachable!());
        connection.finish(end).await
    }
}

/// What an attempt that failed with `failure` came to, where `replays` says
/// whether its closure may run again.
fn attempted<T, E: TransactionError>(failure: Failure<E>, replays: bool) -> Attempted<T, E> {
    if replays {
        Attempted::RetryCandidate(failure)
    } else {
        Attempted::Finished(Err(failure.into_error()))
    }
}

/// How many rows a write statement affected, for all the steps it submits or
/// for each of them.
enum Affected {
    Together(u64),
    Each(Vec<u64>),
}

/// A key of `target` from a block refilled for `allocation`, as `read`. The
/// refill runs its one statement on the reservation connection, outside any
/// transaction, and publishes the block only once it is judged. Callers needing
/// a refill queue for that one connection, and one finding the reservation
/// refilled meanwhile takes its key from there and runs no statement.
async fn reserve<X>(
    runtime: &DatabaseRuntime<X>,
    read: &ReadActivity,
    target: &EntityIdentity,
    allocation: &Allocation<'_>,
) -> Result<Value, Error> {
    let owner = read.connection_owner();
    let connection = runtime.acquire_for_reservation(owner).await?;
    if let Some(key) = runtime.keys.take(allocation) {
        connection.release().await;
        return Ok(key);
    }
    let statement = allocation.statement(runtime.port.dialect());
    let answered: AnsweredCall<Box<dyn ResultSet>> = call(
        read.call_parent(),
        target,
        DatabaseCallKind::Read,
        connection.connection(),
        &statement,
    )
    .await;
    let reserved = answered
        .answer
        .and_then(|rows| allocation.block(rows.as_ref()))
        .map(|block| runtime.keys.publish(allocation, block));
    connection.release().await;
    reserved
}

/// The one row `fetched` holds of the `entity` keyed `key`, none where it holds
/// none. How many it holds is judged before any of them.
fn stored_row(
    entity: EntityMetadata<'_>,
    key: &[Value],
    fetched: &FetchedGraph,
) -> Result<Option<StoredRow>, Error> {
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

impl<X> Drop for TransactionAttempt<X> {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            drop(connection.finish(TransactionEnd::Rollback));
        }
    }
}

/// An operation in flight, which dooms its attempt if dropped before it
/// completes.
struct AbandonGuard<'a, X> {
    attempt: &'a TransactionAttempt<X>,
    /// Whether the operation is still to complete.
    armed: bool,
}

impl<X> AbandonGuard<'_, X> {
    fn completed(mut self) {
        self.armed = false;
    }
}

impl<X> Drop for AbandonGuard<'_, X> {
    fn drop(&mut self) {
        if self.armed {
            let abandonment = self.attempt.activity.abandonment();
            self.attempt.doom(abandonment.unwrap_or_else(abandoned));
        }
    }
}

/// A flush's turn at its attempt's unit of work, which ends when dropped.
struct FlushTurn<'a, X> {
    attempt: &'a TransactionAttempt<X>,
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
