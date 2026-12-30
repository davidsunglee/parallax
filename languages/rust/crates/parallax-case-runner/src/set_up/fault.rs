//! The fault a boundary case states, injected at the port over the shipped
//! adapter (`m-case-format` *Boundary cases*). Whatever the fault does not touch
//! is the shipped adapter's own, what releasing a connection establishes
//! included.

use std::error::Error;
use std::fmt;
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parallax::RetryPolicy;
use parallax_core::OrderedWriteResult::{self, Complete, Interrupted};
use parallax_core::{
    CleanupCode, ConnectionAcquisitionError, ConnectionAcquisitionFuture,
    ConnectionAcquisitionReason, ConnectionReleaseDisposition, ConnectionReleaseOutcome,
    ConnectionSource, DatabaseAdapter, DatabaseAuthorization, DatabaseError, DatabasePort,
    DeclaredRoutes, Dialect, EndedTransaction, EndingFuture, NativeFailure, OrderedWriteFuture,
    OrderedWriteTransport, PendingConnectionRelease, PoolMetricsSource, PortConnection, PortError,
    PortFuture, ReadPolicy, ResourceReportSink, ResultSet, RouteFailure, RoutedConnection,
    RoutedConnectionFailure, Statement, StatementOutcome, TaskId, TransactionEnd,
    TransactionOpening,
};
use parallax_postgres::DIALECT;
use parallax_yaml_json::JsonValue;

use super::options::optimistic_retries;
use crate::case::Case;
use crate::corpus::Unassembled;

/// A `given.fault`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fault {
    /// A write the server refuses under this SQLSTATE.
    Write(Refusal),
    /// A gated write that matches no row.
    Conflict,
    /// The command opening the transaction refused under this SQLSTATE, on a
    /// connection then given back.
    SetUp(&'static str),
    /// A connection taken, found unfit and disposed of.
    Acquisition,
    /// A connection whose release after its transaction is not confirmed.
    Release,
}

/// How a server refuses a write that contends with another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    SerializationFailure,
    Deadlock,
    LockWaitTimeout,
}

impl Fault {
    /// The fault `case` states, where it states one.
    pub(crate) fn of(case: &Case) -> Result<Option<Self>, Unassembled> {
        let Some(stated) = case.given().get("fault") else {
            return Ok(None);
        };
        let JsonValue::String(name) = stated else {
            return Err(format!("no fault is spelled {stated:?}"));
        };
        Ok(Some(match name.as_str() {
            "serialization-failure" => Self::Write(Refusal::SerializationFailure),
            "deadlock" => Self::Write(Refusal::Deadlock),
            "lock-wait-timeout" => Self::Write(Refusal::LockWaitTimeout),
            "optimistic-lock-conflict" => Self::Conflict,
            "isolation-setup-failure" => Self::SetUp("22023"),
            "access-mode-setup-failure" => Self::SetUp("0A000"),
            "connection-acquisition-failure" => Self::Acquisition,
            "connection-cleanup-failure" => Self::Release,
            _ => return Err(format!("no fault is spelled {name:?}")),
        }))
    }

    /// The outcome of a boundary this fault ends, none where it ends none.
    pub(crate) fn outcome(self) -> Option<&'static str> {
        match self {
            Self::Write(Refusal::SerializationFailure) => Some("serialization-failure"),
            Self::Write(Refusal::Deadlock) => Some("deadlock"),
            Self::Write(Refusal::LockWaitTimeout) => Some("lock-wait-timeout"),
            Self::Conflict => Some("optimistic-lock-conflict"),
            Self::SetUp(_) | Self::Acquisition => Some("boundary-failed"),
            Self::Release => None,
        }
    }

    /// Whether the fault meets the work of an attempt, at a write.
    pub(crate) fn meets_work(self) -> bool {
        matches!(self, Self::Write(_) | Self::Conflict)
    }

    /// How many replays the fault can cause in one invocation under `policy`.
    pub(crate) fn retries(self, policy: RetryPolicy) -> u32 {
        match self {
            Self::Write(Refusal::SerializationFailure | Refusal::Deadlock)
                if policy.retry_deadlocks() =>
            {
                policy.max_retries()
            }
            Self::Conflict => optimistic_retries(policy),
            Self::Write(_) | Self::SetUp(_) | Self::Acquisition | Self::Release => 0,
        }
    }

    /// Whether an invocation under `policy` commits all the same, by replaying
    /// the work the fault met once or because the fault meets none of it.
    pub(crate) fn admits_commit(self, policy: RetryPolicy) -> bool {
        match self {
            Self::Write(_) | Self::Conflict => self.retries(policy) > 0,
            Self::SetUp(_) | Self::Acquisition => false,
            Self::Release => true,
        }
    }

    /// The server's refusal the fault injects, where it injects one.
    fn refusal(self) -> Option<DatabaseError> {
        let code = match self {
            Self::Write(Refusal::SerializationFailure) => "40001",
            Self::Write(Refusal::Deadlock) => "40P01",
            Self::Write(Refusal::LockWaitTimeout) => "55P03",
            Self::SetUp(code) => code,
            Self::Conflict | Self::Acquisition | Self::Release => return None,
        };
        let failure = NativeFailure {
            code: Some(code),
            message: "injected by the case",
            ..NativeFailure::default()
        };
        Some(DatabaseError::classify(&DIALECT, failure))
    }

    /// Whether `error`, what an invocation ended in, is what this fault raised
    /// and no failure of the connection or the server's own.
    pub(crate) fn raised(self, error: &parallax::Error) -> bool {
        match self {
            Self::Write(_) | Self::SetUp(_) => error.as_database_error() == self.refusal().as_ref(),
            Self::Conflict => {
                let effect = error.as_write_effect();
                error.code() == "optimistic-lock-conflict"
                    && effect.is_some_and(|effect| effect.affected_rows() == 0)
            }
            Self::Acquisition => {
                let failed = error.source().and_then(<dyn Error>::downcast_ref);
                failed.is_some_and(|failed: &RoutedConnectionFailure| {
                    let cause = failed.source();
                    cause.is_some_and(<dyn Error>::is::<Injected>)
                })
            }
            Self::Release => false,
        }
    }
}

/// The cause of an acquisition the case has fail.
#[derive(Debug)]
struct Injected;

impl fmt::Display for Injected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("injected by the case")
    }
}

impl Error for Injected {}

/// A fault armed over one invocation, whichever of its attempts it strikes.
#[derive(Debug)]
struct Armed {
    fault: Fault,
    /// Whether it strikes the first write of every attempt, and not of the
    /// invocation alone.
    every_attempt: bool,
    struck: AtomicBool,
}

/// An adapter whose one invocation meets a fault.
#[derive(Clone)]
pub(crate) struct FaultingAdapter<A> {
    inner: A,
    armed: Arc<Armed>,
}

impl<A> FaultingAdapter<A> {
    /// `inner` under `fault`, striking the first write of every attempt or, for
    /// an invocation that `commits`, of the first alone.
    pub(crate) fn new(inner: A, fault: Fault, commits: bool) -> Self {
        let armed = Armed {
            fault,
            every_attempt: !commits,
            struck: AtomicBool::new(false),
        };
        Self {
            inner,
            armed: Arc::new(armed),
        }
    }
}

impl<A: DatabaseAdapter> DatabaseAdapter for FaultingAdapter<A> {
    fn dialect(&self) -> &'static Dialect {
        self.inner.dialect()
    }

    fn open(
        &self,
        prepared_statements: NonZeroUsize,
        sink: ResourceReportSink,
    ) -> PortFuture<'_, Box<dyn DatabasePort>> {
        Box::pin(async move {
            let inner = self.inner.open(prepared_statements, sink.clone()).await?;
            let armed = Arc::clone(&self.armed);
            Ok(Box::new(FaultingPort { inner, armed, sink }) as Box<dyn DatabasePort>)
        })
    }
}

struct FaultingPort {
    inner: Box<dyn DatabasePort>,
    armed: Arc<Armed>,
    sink: ResourceReportSink,
}

impl FaultingPort {
    fn faulting(&self, inner: Arc<dyn ConnectionSource>) -> Arc<dyn ConnectionSource> {
        Arc::new(FaultingSource {
            inner,
            armed: Arc::clone(&self.armed),
            sink: self.sink.clone(),
        })
    }
}

impl DatabasePort for FaultingPort {
    fn dialect(&self) -> &'static Dialect {
        self.inner.dialect()
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        self.inner.declared_routes()
    }

    fn pool_metrics_sources(&self) -> Vec<Arc<dyn PoolMetricsSource>> {
        self.inner.pool_metrics_sources()
    }

    fn login_identity(&self) -> Arc<str> {
        self.inner.login_identity()
    }

    fn login_source(&self) -> Arc<dyn ConnectionSource> {
        self.faulting(self.inner.login_source())
    }

    fn principal_source(
        &self,
        authorization: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError> {
        let source = self.inner.principal_source(authorization)?;
        Ok(self.faulting(source))
    }

    /// The shipped adapter's own, since a fault meets an attempt's connection
    /// and no other.
    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        self.inner.acquire_for_reservation()
    }

    fn current_task(&self) -> Option<TaskId> {
        self.inner.current_task()
    }

    fn wait(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.inner.wait(duration)
    }

    fn close(&self) {
        self.inner.close();
    }
}

struct FaultingSource {
    inner: Arc<dyn ConnectionSource>,
    armed: Arc<Armed>,
    sink: ResourceReportSink,
}

impl FaultingSource {
    /// Takes the connection an attempt asks for and gives it back without
    /// granting it, as the failure of an acquisition that `fault` stops. A
    /// connection given back with its transaction open is one the shipped
    /// adapter finds unfit.
    async fn stopped(
        &self,
        fault: Fault,
        policy: ReadPolicy,
        opening: TransactionOpening<'_>,
    ) -> RoutedConnectionFailure {
        let (error, opened) = if let Some(refusal) = fault.refusal() {
            (PortError::Database(refusal), None)
        } else {
            let reason = ConnectionAcquisitionReason::PreparationFailed;
            let failure = ConnectionAcquisitionError::new(reason, Some(Arc::new(Injected)));
            (PortError::Acquisition(failure), Some(opening))
        };
        let taken = match self.inner.acquire(policy, opened).await {
            Ok(taken) => taken,
            Err(failed) => return failed,
        };
        if opened.is_none() {
            (opening.checked_out)();
        }
        let release = taken.connection.release().await;
        RoutedConnectionFailure {
            selection: taken.selection,
            failure: RouteFailure {
                error,
                release: Some(release),
                lost_unused: false,
            },
        }
    }
}

impl ConnectionSource for FaultingSource {
    fn acquire<'a>(
        &'a self,
        policy: ReadPolicy,
        transaction: Option<TransactionOpening<'a>>,
    ) -> ConnectionAcquisitionFuture<'a> {
        Box::pin(async move {
            let fault = self.armed.fault;
            if let (Fault::SetUp(_) | Fault::Acquisition, Some(opening)) = (fault, transaction) {
                return Err(self.stopped(fault, policy, opening).await);
            }
            let granted = self.inner.acquire(policy, transaction).await?;
            Ok(RoutedConnection {
                connection: Box::new(FaultingConnection {
                    inner: granted.connection,
                    armed: Arc::clone(&self.armed),
                    sink: self.sink.clone(),
                    wrote: AtomicBool::new(false),
                }),
                selection: granted.selection,
            })
        })
    }
}

/// The connection of one attempt. A boundary writes one object, or inserts rows
/// in one statement, so each of its writes answers a count.
struct FaultingConnection {
    inner: Box<dyn PortConnection>,
    armed: Arc<Armed>,
    sink: ResourceReportSink,
    /// Whether the attempt has presented a write.
    wrote: AtomicBool,
}

impl FaultingConnection {
    /// What the fault answers the write about to be presented with, none where it
    /// leaves the write to the server.
    fn struck(&self) -> Option<Result<u64, PortError>> {
        let Armed {
            fault,
            every_attempt,
            struck,
        } = &*self.armed;
        if !fault.meets_work() || self.wrote.swap(true, Ordering::SeqCst) {
            return None;
        }
        if struck.swap(true, Ordering::SeqCst) && !every_attempt {
            return None;
        }
        let refused = |refusal| Err(PortError::Database(refusal));
        Some(fault.refusal().map_or(Ok(0), refused))
    }
}

impl PortConnection for FaultingConnection {
    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        self.inner.execute_rows(statement)
    }

    fn execute_rows_pipeline<'a>(
        &'a self,
        statements: &'a [Statement],
    ) -> PortFuture<'a, Vec<Box<dyn ResultSet>>> {
        self.inner.execute_rows_pipeline(statements)
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        match self.struck() {
            Some(answer) => Box::pin(async move { answer }),
            None => self.inner.execute_count(statement),
        }
    }

    fn ordered_write_transport(&self) -> Option<&dyn OrderedWriteTransport> {
        let held = self.inner.ordered_write_transport();
        held.map(|_| self as &dyn OrderedWriteTransport)
    }

    fn release(self: Box<Self>) -> PendingConnectionRelease {
        self.inner.release()
    }

    /// Ends the transaction as the shipped adapter does. Under a fault of the
    /// release, one that gave the connection back after a commit is reported as
    /// not confirmed.
    fn finish(self: Box<Self>, end: TransactionEnd) -> EndingFuture {
        let Self {
            inner, armed, sink, ..
        } = *self;
        let ending = inner.finish(end);
        if armed.fault != Fault::Release || end != TransactionEnd::Commit {
            return ending;
        }
        Box::pin(async move {
            let EndedTransaction { result, release } = ending.await;
            let release = release.await;
            let returned = release.disposition() == ConnectionReleaseDisposition::Returned;
            let release = if result.is_ok() && returned {
                ConnectionReleaseOutcome::unconfirmed(CleanupCode::HandoffFailed.into())
            } else {
                release
            };
            EndedTransaction {
                result,
                release: PendingConnectionRelease::settled(release, &sink),
            }
        })
    }
}

impl OrderedWriteTransport for FaultingConnection {
    /// The invocation as the fault leaves it. A refused first statement keeps
    /// every later one from running, and one that matched no row keeps none.
    fn execute_ordered_writes<'a>(&'a self, statements: &'a [Statement]) -> OrderedWriteFuture<'a> {
        Box::pin(async move {
            let Some(transport) = self.inner.ordered_write_transport() else {
                unreachable!("a connection holding no ordered write transport offers none")
            };
            let Some(answer) = self.struck() else {
                return transport.execute_ordered_writes(statements).await;
            };
            let later = &statements[1..];
            let unexecuted = vec![StatementOutcome::NotExecuted; later.len()];
            match answer {
                Err(refusal) => after(StatementOutcome::Failed(refusal), Complete(unexecuted)),
                Ok(affected) => {
                    let rest = if later.is_empty() {
                        Complete(unexecuted)
                    } else {
                        transport.execute_ordered_writes(later).await
                    };
                    after(StatementOutcome::Affected(affected), rest)
                }
            }
        })
    }
}

/// `rest`, the result of the statements after one that came to `first`, as the
/// result of them all.
fn after(first: StatementOutcome, rest: OrderedWriteResult) -> OrderedWriteResult {
    let led = |confirmed: Vec<_>| std::iter::once(first).chain(confirmed).collect();
    match rest {
        Complete(confirmed) => Complete(led(confirmed)),
        Interrupted {
            confirmed,
            unconfirmed_count,
            unsent_count,
            error,
        } => Interrupted {
            confirmed: led(confirmed),
            unconfirmed_count,
            unsent_count,
            error,
        },
    }
}

#[cfg(test)]
mod tests;
