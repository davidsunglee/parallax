//! Execution: the runtime a database root owns, and one attempt's
//! connection, from its begin to the end the attempt asks for.

use std::future::Future;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::database_binding::{Binding, ResolvedBinding, resolve};
use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityMetadata};
use crate::planned_step::PlannedStep;
use crate::port::{
    AccessMode, DatabaseAdapter, DatabasePort, IsolationLevel, PortConnection, Statement, TaskId,
    TransactionEnd, TxnMode,
};
use crate::provenance::{AttemptId, Origin, ReadEvidence, RootId};
use crate::read_delivery::{self, FetchedGraph};
use crate::read_planning::ReadPlan;
use crate::sql::{StatementCache, StatementShape};
use crate::unit_work::{Payload, Source, UnitOfWork, enforce};
use crate::value::EntityRow;
use crate::write_payload::binds;

/// The edition of the model a root serves, which every snapshot it delivers
/// carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Edition(NonZeroU64);

/// What a database root owns: the open port, the model it serves, the
/// binding placed over that model, and the statements rendered for it.
pub struct Runtime {
    id: RootId,
    port: Box<dyn DatabasePort>,
    model: DomainModel,
    binding: ResolvedBinding,
    statements: StatementCache,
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
    /// Runs `plan` on `connection`, each level locking as `origin` and its
    /// entity's version source require.
    ///
    /// # Errors
    ///
    /// When the statement fails.
    pub async fn read(
        &self,
        connection: &dyn PortConnection,
        plan: &ReadPlan,
        origin: Origin,
    ) -> Result<FetchedGraph, Error> {
        read_delivery::read(
            connection,
            plan,
            origin,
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
}

/// The transaction options a root or a scope carries: the record a
/// transaction resolves once and every attempt of it observes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxnOptions {
    isolation: IsolationLevel,
}

impl Default for TxnOptions {
    /// Core's built-in record.
    fn default() -> Self {
        Self {
            isolation: IsolationLevel::ReadCommitted,
        }
    }
}

impl TxnOptions {
    #[must_use]
    pub fn isolation(&self) -> IsolationLevel {
        self.isolation
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_isolation(self, isolation: IsolationLevel) -> Self {
        Self { isolation }
    }
}

/// Whether an attempt may still commit.
enum State {
    Healthy,
    /// A statement failed, so the database transaction is aborted.
    Failed(Error),
    /// An operation was dropped before it completed.
    Abandoned,
}

/// One attempt: a connection inside a transaction it began, the options it
/// began with, and whether the attempt may still commit. Dropping it before
/// it ends rolls the transaction back in the background.
pub struct TxnAttempt {
    connection: Option<Box<dyn PortConnection>>,
    access: Access,
    options: TxnOptions,
    state: Mutex<State>,
}

/// What an attempt's access mode gives it: a writable attempt's identity
/// and unit of work, which a read-only attempt has none of.
enum Access {
    ReadOnly,
    ReadWrite(AttemptId, Mutex<UnitOfWork>),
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
    pub async fn begin(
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
                    Access::ReadWrite(attempt, Mutex::new(UnitOfWork::new(attempt)))
                }
            },
            options: options.clone(),
            state: Mutex::new(State::Healthy),
        })
    }

    /// The options the attempt's transaction resolved.
    #[must_use]
    pub fn options(&self) -> &TxnOptions {
        &self.options
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why the attempt can no longer commit, if it cannot.
    fn doomed(&self) -> Option<Error> {
        match &*self.state() {
            State::Healthy => None,
            State::Failed(error) => Some(error.clone()),
            State::Abandoned => Some(abandoned()),
        }
    }

    /// Runs one operation on the attempt's connection, which its caller has
    /// found healthy. A statement failure dooms the attempt, and so does
    /// dropping the operation before it completes.
    async fn operate<'a, T, F>(
        &'a self,
        operation: impl FnOnce(&'a dyn PortConnection) -> F,
    ) -> Result<T, Error>
    where
        F: Future<Output = Result<T, Error>>,
    {
        let connection = self.connection();
        let mut running = Running(self, true);
        let outcome = operation(connection).await;
        running.1 = false;
        if let Err(error) = &outcome
            && error.kind() == ErrorKind::Database
        {
            *self.state() = State::Failed(error.clone());
        }
        outcome
    }

    /// The attempt's unit of work, which only a writable attempt has.
    fn unit(&self) -> Option<MutexGuard<'_, UnitOfWork>> {
        match &self.access {
            Access::ReadOnly => None,
            Access::ReadWrite(_, unit) => Some(unit.lock().unwrap_or_else(PoisonError::into_inner)),
        }
    }

    /// The unit of work of a writable attempt, the only kind whose context
    /// has a write verb or buffers a write to flush.
    fn written(&self) -> MutexGuard<'_, UnitOfWork> {
        self.unit().unwrap_or_else(|| unreachable!())
    }

    /// The unit of work of a writable attempt that may still commit.
    fn writable(&self) -> Result<MutexGuard<'_, UnitOfWork>, Error> {
        match self.doomed() {
            Some(doomed) => Err(doomed),
            None => Ok(self.written()),
        }
    }

    /// Runs `plan` on the attempt's connection, once every write buffered
    /// before it is flushed, and answers the origin its rows carry. A doomed
    /// attempt refuses it, and a page or a stream page it would lock is
    /// refused before the flush.
    ///
    /// # Errors
    ///
    /// The flush's or the read's failure, or why the attempt is doomed.
    pub async fn read(
        &self,
        runtime: &Runtime,
        plan: &ReadPlan,
    ) -> Result<(FetchedGraph, Origin), Error> {
        let origin = match &self.access {
            Access::ReadOnly => Origin::ReadOnlyTxn,
            Access::ReadWrite(attempt, _) => Origin::TxnAttempt(ReadEvidence::now(*attempt)),
        };
        read_delivery::refuse_locking_delivery(plan, runtime.model(), origin)?;
        self.flush(runtime).await?;
        let fetched = self
            .operate(|connection| runtime.read(connection, plan, origin))
            .await?;
        Ok((fetched, origin))
    }

    /// Admits and buffers an insertion of `payload` into `entity`,
    /// answering the row it opens and the origin of the value it answers.
    /// `payload` is built only once `entity` is admitted as a target, since
    /// a shape Parallax does not support may have no encoding.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for an insertion the attempt does not
    /// admit or whose payload holds a value Parallax cannot store, or why
    /// the attempt is doomed.
    pub fn insert(
        &self,
        entity: EntityMetadata<'_>,
        payload: impl FnOnce() -> Payload,
    ) -> Result<(EntityRow, Origin), Error> {
        self.writable()?
            .insert(entity, payload)
            .map(|(row, authority)| (row, Origin::Inserted(authority)))
    }

    /// Admits and buffers an amendment of `source` by `payload`.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for an amendment the attempt does not
    /// admit or whose payload holds a value Parallax cannot store, or why
    /// the attempt is doomed.
    pub fn amend(
        &self,
        runtime: &Runtime,
        source: Source<'_>,
        payload: Payload,
    ) -> Result<(), Error> {
        self.writable()?.amend(runtime.id(), source, payload)
    }

    /// Admits and buffers a deletion of `source`.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for a deletion the attempt does not
    /// admit, or why the attempt is doomed.
    pub fn delete(&self, runtime: &Runtime, source: Source<'_>) -> Result<(), Error> {
        self.writable()?.delete(runtime.id(), source)
    }

    /// Runs every buffered write, in order, one statement for each planned
    /// step, holding each step to the rows it must affect. Any failure dooms the attempt, and so does dropping the
    /// flush before it completes.
    async fn flush(&self, runtime: &Runtime) -> Result<(), Error> {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
        let steps = match self.unit() {
            Some(mut unit) if !unit.is_empty() => unit.plan(runtime.model()),
            _ => return Ok(()),
        };
        let connection = self.connection();
        let mut running = Running(self, true);
        let flushed = self.run(runtime, connection, &steps).await;
        running.1 = false;
        if let Err(error) = &flushed {
            *self.state() = State::Failed(error.clone());
        }
        flushed
    }

    async fn run(
        &self,
        runtime: &Runtime,
        connection: &dyn PortConnection,
        steps: &[PlannedStep],
    ) -> Result<(), Error> {
        let model = runtime.model();
        for step in steps {
            let entity = model.entity_by_id(step.entity());
            let template = runtime.statements().template(
                &StatementShape::of(step, entity),
                model,
                runtime.binding(),
            );
            let statement = Statement::new(
                Arc::clone(template.sql()),
                binds(entity, step, template.bound()),
            );
            let affected = connection.execute_count(&statement).await?;
            enforce(entity, step, affected)?;
            self.written().completed(step);
        }
        Ok(())
    }

    /// Flushes what the attempt buffered, then commits the transaction
    /// unless the attempt is doomed, which rolls it back instead. The
    /// commit runs to completion even if this future is dropped.
    ///
    /// # Errors
    ///
    /// The flush's failure, why the attempt was doomed, or the commit's
    /// failure.
    pub async fn commit(mut self, runtime: &Runtime) -> Result<(), Error> {
        let flushed = self.flush(runtime).await;
        let doomed = flushed.err().or_else(|| self.doomed());
        let end = if doomed.is_some() {
            TransactionEnd::Rollback
        } else {
            TransactionEnd::Commit
        };
        let finished = self.finish(end).await;
        doomed.map_or(finished, Err)
    }

    /// Rolls the transaction back.
    pub async fn rollback(mut self) {
        let _ = self.finish(TransactionEnd::Rollback).await;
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

impl Drop for TxnAttempt {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            drop(connection.finish(TransactionEnd::Rollback));
        }
    }
}

/// An operation in flight, which dooms its attempt if dropped before it
/// completes.
struct Running<'a>(&'a TxnAttempt, bool);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if self.1 {
            *self.0.state() = State::Abandoned;
        }
    }
}
