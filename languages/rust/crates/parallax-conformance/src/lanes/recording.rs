//! A decorator over the shipped adapter that records every statement its
//! connections are asked to execute, before delegating it.

use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use parallax_core::{
    DatabaseAdapter, DatabasePort, Dialect, PortConnection, PortFuture, Release, ResultSet,
    Statement, TaskId, TransactionEnd, TxnMode,
};

/// Every statement presented to the port so far, in the order presented: the
/// run's Database Calls, a failed one included.
#[derive(Debug, Default)]
pub(crate) struct Ledger(Mutex<Vec<Statement>>);

impl Ledger {
    /// How many calls the ledger holds.
    pub(crate) fn mark(&self) -> usize {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// The calls made since `mark`.
    pub(crate) fn since(&self, mark: usize) -> Vec<Statement> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(mark..)
            .map_or_else(Vec::new, <[Statement]>::to_vec)
    }

    fn record(&self, statement: &Statement) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(statement.clone());
    }
}

/// `A`, with every connection it opens recording into one ledger.
pub(crate) struct Recording<A> {
    adapter: A,
    ledger: Arc<Ledger>,
}

impl<A> Recording<A> {
    pub(crate) fn new(adapter: A, ledger: Arc<Ledger>) -> Self {
        Self { adapter, ledger }
    }
}

impl<A: DatabaseAdapter> DatabaseAdapter for Recording<A> {
    fn dialect(&self) -> &'static Dialect {
        self.adapter.dialect()
    }

    fn open(&self, prepared_statements: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>> {
        Box::pin(async move {
            let port = self.adapter.open(prepared_statements).await?;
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

impl DatabasePort for RecordingPort {
    fn dialect(&self) -> &'static Dialect {
        self.port.dialect()
    }

    fn acquire(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        Box::pin(async move {
            let connection = self.port.acquire().await?;
            Ok(Box::new(RecordingConnection {
                connection,
                ledger: Arc::clone(&self.ledger),
            }) as Box<dyn PortConnection>)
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

struct RecordingConnection {
    connection: Box<dyn PortConnection>,
    ledger: Arc<Ledger>,
}

impl PortConnection for RecordingConnection {
    fn begin(&self, mode: TxnMode) -> PortFuture<'_, ()> {
        self.connection.begin(mode)
    }

    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        self.ledger.record(statement);
        self.connection.execute_rows(statement)
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        self.ledger.record(statement);
        self.connection.execute_count(statement)
    }

    fn release(self: Box<Self>) -> Release {
        self.connection.release()
    }

    fn finish(self: Box<Self>, end: TransactionEnd) -> PortFuture<'static, Release> {
        self.connection.finish(end)
    }
}
