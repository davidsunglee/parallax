use std::fmt;
use std::sync::Arc;

use super::{
    DatabaseRuntime, OperationRouting, TransactionAttempt, TransactionError, TransactionOptions,
    txn_attempt,
};
use crate::auto_retry::{Attempted, run_with_retry};
use crate::execution_authority::ExecutionAuthority;
use crate::execution_lifecycle::InvocationActivity;
use crate::port::{AccessMode, ReadPolicy};

/// Makes the context a transaction's closure is lent, which owns the attempt it
/// is made of.
///
/// `attempt_of` gives back the very attempt the context was made of, and
/// dropping a context drops its attempt, which rolls back.
/// [`ScopedDatabaseRuntime::run_transaction`] relies on both and checks
/// neither.
pub trait ContextSource<X> {
    type Context;

    fn context_for(attempt: TransactionAttempt<X>) -> Self::Context;

    fn attempt_of(context: Self::Context) -> TransactionAttempt<X>;
}

/// A runtime and the authority its work runs under, which every operation
/// starts from. Only the runtime that captured the authority makes one, by
/// [`DatabaseRuntime::using_database_login`] or
/// [`DatabaseRuntime::using_principal`]. It shares in keeping that runtime
/// open.
pub struct ScopedDatabaseRuntime<X> {
    runtime: Arc<DatabaseRuntime<X>>,
    authority: ExecutionAuthority,
}

impl<X> Clone for ScopedDatabaseRuntime<X> {
    fn clone(&self) -> Self {
        Self::new(Arc::clone(&self.runtime), self.authority.clone())
    }
}

impl<X> fmt::Debug for ScopedDatabaseRuntime<X> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScopedDatabaseRuntime")
            .field("authority", &self.authority)
            .field("runtime", &self.runtime)
            .finish()
    }
}

impl<X> ScopedDatabaseRuntime<X> {
    pub(super) fn new(runtime: Arc<DatabaseRuntime<X>>, authority: ExecutionAuthority) -> Self {
        Self { runtime, authority }
    }

    #[must_use]
    pub fn runtime(&self) -> &Arc<DatabaseRuntime<X>> {
        &self.runtime
    }

    #[must_use]
    pub fn authority(&self) -> &ExecutionAuthority {
        &self.authority
    }

    /// Runs `body` in attempts of a transaction in `access` mode at
    /// `options`, each adopting the current selection and running on a
    /// fresh connection of the scope's authority and a fresh transaction,
    /// until one finishes or the retry policy's bound is spent. The route is
    /// settled once for every attempt: a writable transaction's is the
    /// writer, and a read-only one's is what `read_policy` requests. `body`
    /// is lent the context `C` makes of the attempt. An attempt commits when
    /// `body` returns `Ok` and nothing doomed it, and rolls back otherwise.
    /// An eligible conflict can replay `body` after rollback and release
    /// unless `body` returned a different error (see [`TransactionError`]).
    ///
    /// Dropping the future cancels the run. No attempt follows, and the one
    /// under way rolls back and releases its connection in the background,
    /// unless its commit has started, which then runs to its end.
    ///
    /// # Errors
    ///
    /// The last attempt's failure: the closure's own error when it returned
    /// one, and otherwise the failure that ended the attempt, a failure to
    /// acquire a connection or begin included, reporting the edition the
    /// attempt adopted. A spent bound's failure of Parallax's own notes how
    /// many attempts ran. An operation `body` dropped in flight ends the
    /// attempt with a [`ErrorKind::Usage`] error coded `attempt-rollback-only`,
    /// unless an earlier failure doomed it, which then decides. Before any
    /// attempt, as [`DatabaseRuntime::refuse_reentry`], then a
    /// [`ErrorKind::Usage`] error coded `reader-isolation-unsupported` where
    /// `read_policy` requests a reader that begins no read-only transaction at
    /// the options' isolation, and then where a lifecycle provider refuses the
    /// root.
    ///
    /// [`ErrorKind::Usage`]: crate::error::ErrorKind::Usage
    pub async fn run_transaction<C: ContextSource<X>, T, E: TransactionError>(
        &self,
        access: AccessMode,
        read_policy: ReadPolicy,
        options: &TransactionOptions,
        body: impl AsyncFn(&C::Context) -> Result<T, E>,
    ) -> Result<T, E> {
        let runtime = &self.runtime;
        runtime.refuse_reentry()?;
        let policy = runtime.declared_routes().transaction_policy(
            access,
            read_policy,
            options.isolation(),
        )?;
        let invocation = runtime.lifecycle.open_invocation(
            access,
            options.isolation,
            options.retry_policy,
            options.preference_in(access),
            txn_attempt::abandoned,
        )?;
        let routing = OperationRouting::new(self, policy);
        let finished = run_with_retry(
            &options.retry_policy,
            |delay| runtime.wait(delay),
            || self.run_attempt::<C, _, _>(&invocation, &routing, access, options, &body),
        )
        .await;
        if finished.is_err() {
            invocation.failed();
        }
        finished
    }

    /// One attempt, from its adoption to its end: the one place an
    /// attempt's outcome is made.
    async fn run_attempt<C: ContextSource<X>, T, E: TransactionError>(
        &self,
        invocation: &InvocationActivity,
        routing: &OperationRouting,
        access: AccessMode,
        options: &TransactionOptions,
        body: &impl AsyncFn(&C::Context) -> Result<T, E>,
    ) -> Attempted<T, E> {
        let adopted = self.runtime.adopt();
        let activity = invocation.attempt(adopted.edition());
        let begun = TransactionAttempt::begin(
            Arc::clone(&self.runtime),
            routing,
            adopted,
            access,
            options,
            activity,
        );
        let context = match begun.await {
            Err(failure) => return Attempted::Finished(Err(failure.into())),
            Ok(attempt) => C::context_for(attempt),
        };
        let returned = body(&context).await;
        C::attempt_of(context).end(invocation, returned).await
    }
}
