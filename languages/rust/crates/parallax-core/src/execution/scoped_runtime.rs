use std::fmt;
use std::future::Future;
use std::sync::Arc;

use super::{OperationRouting, Runtime, TransactionError, TxnAttempt, TxnOptions, txn_attempt};
use crate::auto_retry::{Attempted, run_with_retry};
use crate::execution_authority::ExecutionAuthority;
use crate::execution_lifecycle::InvocationActivity;
use crate::port::{AccessMode, ReadPolicy};

/// A runtime and the authority its work runs under, which every operation
/// starts from. Only the runtime that captured the authority makes one, by
/// [`Runtime::using_database_login`] or [`Runtime::using_principal`]. It
/// shares in keeping that runtime open.
pub struct ScopedRuntime<X> {
    runtime: Arc<Runtime<X>>,
    authority: ExecutionAuthority,
}

impl<X> Clone for ScopedRuntime<X> {
    fn clone(&self) -> Self {
        Self::new(Arc::clone(&self.runtime), self.authority.clone())
    }
}

impl<X> fmt::Debug for ScopedRuntime<X> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScopedRuntime")
            .field("authority", &self.authority)
            .field("runtime", &self.runtime)
            .finish()
    }
}

impl<X> ScopedRuntime<X> {
    pub(super) fn new(runtime: Arc<Runtime<X>>, authority: ExecutionAuthority) -> Self {
        Self { runtime, authority }
    }

    #[must_use]
    pub fn runtime(&self) -> &Arc<Runtime<X>> {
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
    /// takes the attempt, runs the application's closure over it and hands it
    /// back with what the closure returned. An attempt commits when the
    /// closure returns `Ok` and nothing doomed it, and rolls back otherwise.
    /// An eligible conflict can replay the closure after rollback and release
    /// unless the closure returned a different error (see
    /// [`TransactionError`]).
    ///
    /// # Errors
    ///
    /// The last attempt's failure: the closure's own error when it returned
    /// one, and otherwise the failure that ended the attempt, a failure to
    /// acquire a connection or begin included, reporting the edition the
    /// attempt adopted. A spent bound's failure of Parallax's own notes how
    /// many attempts ran. A [`ErrorKind::Usage`] error coded
    /// `attempt-rollback-only` where `body` handed back an attempt other than
    /// the one it took, which is dropped and so rolls back. Before any
    /// attempt, as [`Runtime::refuse_reentry`], then a [`ErrorKind::Usage`]
    /// error coded `reader-isolation-unsupported` where `read_policy` requests
    /// a reader that begins no read-only transaction at the options'
    /// isolation, and then where a lifecycle provider refuses the root.
    ///
    /// [`ErrorKind::Usage`]: crate::error::ErrorKind::Usage
    pub async fn run_txn<T, E: TransactionError, B>(
        &self,
        access: AccessMode,
        read_policy: ReadPolicy,
        options: &TxnOptions,
        body: impl Fn(TxnAttempt<X>) -> B,
    ) -> Result<T, E>
    where
        B: Future<Output = (TxnAttempt<X>, Result<T, E>)>,
    {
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
            || self.run_attempt(&invocation, &routing, access, options, &body),
        )
        .await;
        if finished.is_err() {
            invocation.failed();
        }
        finished
    }

    /// One attempt, from its adoption to its end: the one place an
    /// attempt's outcome is made.
    async fn run_attempt<T, E: TransactionError, B>(
        &self,
        invocation: &InvocationActivity,
        routing: &OperationRouting,
        access: AccessMode,
        options: &TxnOptions,
        body: &impl Fn(TxnAttempt<X>) -> B,
    ) -> Attempted<T, E>
    where
        B: Future<Output = (TxnAttempt<X>, Result<T, E>)>,
    {
        let adopted = self.runtime.adopt();
        let activity = invocation.attempt(adopted.edition());
        let begun = TxnAttempt::begin(
            Arc::clone(&self.runtime),
            routing,
            Arc::clone(&adopted),
            access,
            options,
            activity,
        );
        let attempt = match begun.await {
            Err(failure) => return Attempted::Finished(Err(failure.into())),
            Ok(attempt) => attempt,
        };
        let lent = attempt.id();
        let (attempt, returned) = body(attempt).await;
        if attempt.id() != lent {
            let refusal = adopted.stamped(txn_attempt::exchanged());
            return Attempted::Finished(Err(refusal.into()));
        }
        attempt.end(invocation, returned).await
    }
}
