//! A decorator over the shipped adapter that records every statement its
//! connections are asked to execute, before delegating it, and the rows
//! each one answered or affected.

use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use parallax_core::{
    AcquisitionFuture, ConnectionSource, DatabaseAdapter, DatabaseAuthorization, DatabasePort,
    DeclaredRoutes, Dialect, EndingFuture, OrderedWriteFuture, OrderedWriteTransport,
    PendingRelease, PoolMetricsSource, PortConnection, PortError, PortFuture, ReadPolicy,
    ResourceReportSink, ResultSet, RoutedConnection, Statement, StatementOutcome, TaskId,
    TransactionEnd, TxnOpening,
};

/// One statement presented to the port, what it served, and how many rows
/// it affected or answered once it completed.
#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub(crate) statement: Statement,
    pub(crate) purpose: Purpose,
    pub(crate) rows: Option<u64>,
}

/// What a recorded statement served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// A read: a find, a resolving read or a Locking target's acquisition.
    Read,
    /// A write a flush presented.
    Write,
    /// A key reservation, which the reservation connection presents.
    Reservation,
}

impl Purpose {
    /// What `statement` serves on a connection that does, or does not, run
    /// key reservations. The port is told nothing more than the statement,
    /// and every read Parallax renders is a `select` while no write is.
    fn of(statement: &Statement, reservation: bool) -> Self {
        if reservation {
            Self::Reservation
        } else if statement.sql().starts_with("select") {
            Self::Read
        } else {
            Self::Write
        }
    }
}

/// Every statement presented to the port so far, in the order presented: the
/// run's Database Calls, a failed one included.
#[derive(Debug, Default)]
pub(crate) struct Ledger(Mutex<Vec<Call>>);

impl Ledger {
    /// How many calls the ledger holds.
    pub(crate) fn mark(&self) -> usize {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// The calls made since `mark`.
    pub(crate) fn since(&self, mark: usize) -> Vec<Call> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(mark..)
            .map_or_else(Vec::new, <[Call]>::to_vec)
    }

    /// Records `statement` as presented, answering where its completion is
    /// recorded.
    fn record(&self, statement: &Statement, reservation: bool) -> usize {
        let mut calls = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        calls.push(Call {
            statement: statement.clone(),
            purpose: Purpose::of(statement, reservation),
            rows: None,
        });
        calls.len() - 1
    }

    /// Records the rows the call at `index` affected or answered.
    fn completed(&self, index: usize, rows: impl TryInto<u64>) {
        if let Some(call) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(index)
        {
            call.rows = Some(rows.try_into().unwrap_or(u64::MAX));
        }
    }
}

/// `A`, with every connection it opens recording into one ledger.
pub(crate) struct Recording<A> {
    adapter: Arc<A>,
    ledger: Arc<Ledger>,
}

impl<A> Recording<A> {
    pub(crate) fn new(adapter: A, ledger: Arc<Ledger>) -> Self {
        Self {
            adapter: Arc::new(adapter),
            ledger,
        }
    }
}

impl<A> Clone for Recording<A> {
    fn clone(&self) -> Self {
        Self {
            adapter: Arc::clone(&self.adapter),
            ledger: Arc::clone(&self.ledger),
        }
    }
}

impl<A: DatabaseAdapter> DatabaseAdapter for Recording<A> {
    fn dialect(&self) -> &'static Dialect {
        self.adapter.dialect()
    }

    fn open(
        &self,
        prepared_statements: NonZeroUsize,
        sink: ResourceReportSink,
    ) -> PortFuture<'_, Box<dyn DatabasePort>> {
        Box::pin(async move {
            let port = self.adapter.open(prepared_statements, sink).await?;
            Ok(Box::new(RecordingPort {
                port,
                ledger: Arc::clone(&self.ledger),
            }) as Box<dyn DatabasePort>)
        })
    }
}

struct RecordingPort {
    port: Box<dyn DatabasePort>,
    ledger: Arc<Ledger>,
}

impl RecordingPort {
    fn recorded(&self, source: Arc<dyn ConnectionSource>) -> Arc<dyn ConnectionSource> {
        Arc::new(RecordingSource {
            source,
            ledger: Arc::clone(&self.ledger),
        })
    }
}

impl DatabasePort for RecordingPort {
    fn dialect(&self) -> &'static Dialect {
        self.port.dialect()
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        self.port.declared_routes()
    }

    fn pool_metrics_sources(&self) -> Vec<Arc<dyn PoolMetricsSource>> {
        self.port.pool_metrics_sources()
    }

    fn login_identity(&self) -> Arc<str> {
        self.port.login_identity()
    }

    fn login_source(&self) -> Arc<dyn ConnectionSource> {
        self.recorded(self.port.login_source())
    }

    fn principal_source(
        &self,
        authorization: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError> {
        self.port
            .principal_source(authorization)
            .map(|source| self.recorded(source))
    }

    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        Box::pin(async move {
            let connection = self.port.acquire_for_reservation().await?;
            Ok(RecordingConnection::over(connection, &self.ledger, true))
        })
    }

    fn current_task(&self) -> Option<TaskId> {
        self.port.current_task()
    }

    fn wait(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.port.wait(duration)
    }

    fn close(&self) {
        self.port.close();
    }
}

struct RecordingSource {
    source: Arc<dyn ConnectionSource>,
    ledger: Arc<Ledger>,
}

impl ConnectionSource for RecordingSource {
    fn acquire<'a>(
        &'a self,
        policy: ReadPolicy,
        transaction: Option<TxnOpening<'a>>,
    ) -> AcquisitionFuture<'a> {
        Box::pin(async move {
            let routed = self.source.acquire(policy, transaction).await?;
            Ok(RoutedConnection {
                connection: RecordingConnection::over(routed.connection, &self.ledger, false),
                ..routed
            })
        })
    }
}

struct RecordingConnection {
    connection: Box<dyn PortConnection>,
    ledger: Arc<Ledger>,
    /// Whether the connection runs key reservations.
    reservation: bool,
}

impl RecordingConnection {
    fn over(
        connection: Box<dyn PortConnection>,
        ledger: &Arc<Ledger>,
        reservation: bool,
    ) -> Box<dyn PortConnection> {
        Box::new(Self {
            connection,
            ledger: Arc::clone(ledger),
            reservation,
        })
    }

    /// Records each of `statements`, presented together, as a call of its own,
    /// answering where the completion of each is recorded.
    fn record_each(&self, statements: &[Statement]) -> Vec<usize> {
        statements
            .iter()
            .map(|statement| self.ledger.record(statement, self.reservation))
            .collect()
    }
}

impl PortConnection for RecordingConnection {
    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        let index = self.ledger.record(statement, self.reservation);
        Box::pin(async move {
            let rows = self.connection.execute_rows(statement).await?;
            self.ledger.completed(index, rows.len());
            Ok(rows)
        })
    }

    fn execute_rows_pipeline<'a>(
        &'a self,
        statements: &'a [Statement],
    ) -> PortFuture<'a, Vec<Box<dyn ResultSet>>> {
        let indices = self.record_each(statements);
        Box::pin(async move {
            let answers = self.connection.execute_rows_pipeline(statements).await?;
            for (index, rows) in indices.into_iter().zip(&answers) {
                self.ledger.completed(index, rows.len());
            }
            Ok(answers)
        })
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        let index = self.ledger.record(statement, self.reservation);
        Box::pin(async move {
            let count = self.connection.execute_count(statement).await?;
            self.ledger.completed(index, count);
            Ok(count)
        })
    }

    fn ordered_write_transport(&self) -> Option<&dyn OrderedWriteTransport> {
        let inner = self.connection.ordered_write_transport();
        inner.map(|_| self as &dyn OrderedWriteTransport)
    }

    fn release(self: Box<Self>) -> PendingRelease {
        self.connection.release()
    }

    fn finish(self: Box<Self>, end: TransactionEnd) -> EndingFuture {
        self.connection.finish(end)
    }
}

impl OrderedWriteTransport for RecordingConnection {
    fn execute_ordered_writes<'a>(&'a self, statements: &'a [Statement]) -> OrderedWriteFuture<'a> {
        let Some(inner) = self.connection.ordered_write_transport() else {
            unreachable!("only a connection whose inner one holds the operation offers it");
        };
        let indices = self.record_each(statements);
        Box::pin(async move {
            let result = inner.execute_ordered_writes(statements).await;
            for (index, outcome) in indices.into_iter().zip(result.confirmed_outcomes()) {
                if let StatementOutcome::Affected(count) = outcome {
                    self.ledger.completed(index, *count);
                }
            }
            result
        })
    }
}

#[cfg(test)]
mod tests;
