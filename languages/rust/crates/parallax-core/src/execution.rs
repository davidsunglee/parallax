//! Execution: the runtime a database root owns, and one attempt's
//! connection, from its begin to the end the attempt asks for.

use std::future::Future;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::database_binding::{Binding, ResolvedBinding, resolve};
use crate::error::{Error, ErrorKind};
use crate::model::DomainModel;
use crate::port::{
    AccessMode, DatabaseAdapter, DatabasePort, PortConnection, TaskId, TransactionEnd,
};
use crate::sql::StatementCache;

/// The edition of the model a root serves, which every snapshot it delivers
/// carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Edition(NonZeroU64);

/// Which read produced a value, and so which writes it may back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A read outside any transaction.
    Standalone,
    /// A read inside a read-only transaction.
    ReadOnlyTxn,
    /// A read inside this attempt of a writable transaction.
    TxnAttempt(AttemptId),
}

/// One attempt of a writable transaction, unique within the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttemptId(u64);

static ATTEMPTS: AtomicU64 = AtomicU64::new(1);

/// What a database root owns: the open port, the model it serves, the
/// binding placed over that model, and the statements rendered for it.
pub struct Runtime {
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
            port,
            model,
            binding,
            statements: StatementCache::new(capacity),
            edition: Edition(NonZeroU64::MIN),
        })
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

/// Whether an attempt may still commit.
enum State {
    Healthy,
    /// A statement failed, so the database transaction is aborted.
    Failed(Error),
    /// An operation was dropped before it completed.
    Abandoned,
}

/// One attempt: a connection inside a transaction it began, and whether the
/// attempt may still commit. Dropping it before it ends rolls the
/// transaction back in the background.
pub struct Attempt {
    connection: Option<Box<dyn PortConnection>>,
    origin: Origin,
    state: Mutex<State>,
}

fn abandoned() -> Error {
    Error::new(
        ErrorKind::Usage,
        "attempt-rollback-only",
        "an operation of this transaction was abandoned, so it can only roll back",
    )
}

impl Attempt {
    /// Acquires a connection and begins a transaction on it in `access`
    /// mode.
    ///
    /// # Errors
    ///
    /// When no connection could be acquired or the transaction could not
    /// begin; the connection is released.
    pub async fn begin(runtime: &Runtime, access: AccessMode) -> Result<Self, Error> {
        let connection = runtime.acquire().await?;
        connection.begin(access).await?;
        Ok(Self {
            connection: Some(connection),
            origin: match access {
                AccessMode::ReadOnly => Origin::ReadOnlyTxn,
                AccessMode::ReadWrite => {
                    Origin::TxnAttempt(AttemptId(ATTEMPTS.fetch_add(1, Ordering::Relaxed)))
                }
            },
            state: Mutex::new(State::Healthy),
        })
    }

    #[must_use]
    pub fn origin(&self) -> Origin {
        self.origin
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

    /// Runs one operation on the attempt's connection. A doomed attempt
    /// refuses it; a statement failure dooms the attempt, and so does
    /// dropping the operation before it completes.
    ///
    /// # Errors
    ///
    /// The operation's failure, or why the attempt is doomed.
    pub async fn operate<'a, T, F>(
        &'a self,
        operation: impl FnOnce(&'a dyn PortConnection) -> F,
    ) -> Result<T, Error>
    where
        F: Future<Output = Result<T, Error>>,
    {
        if let Some(doomed) = self.doomed() {
            return Err(doomed);
        }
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

    /// Commits the transaction unless the attempt is doomed, which rolls it
    /// back instead. The commit runs to completion even if this future is
    /// dropped.
    ///
    /// # Errors
    ///
    /// Why the attempt was doomed, or the commit's failure.
    pub async fn commit(mut self) -> Result<(), Error> {
        let doomed = self.doomed();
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

impl Drop for Attempt {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            drop(connection.finish(TransactionEnd::Rollback));
        }
    }
}

/// An operation in flight, which dooms its attempt if dropped before it
/// completes.
struct Running<'a>(&'a Attempt, bool);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if self.1 {
            *self.0.state() = State::Abandoned;
        }
    }
}
