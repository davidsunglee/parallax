use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use parallax_core::{
    AcquisitionError, AcquisitionReason, Bind, CellError, ConfigurationError, DatabaseAdapter,
    DatabasePort, Dialect, NeutralType, PortConnection, PortError, PortFuture, Release,
    StartupError, StartupPhase, Statement, TaskId, Value,
};
use tokio::task;
use tokio::time::{Instant, timeout_at};

use crate::DIALECT;
use crate::endpoint::PostgresEndpoint;
use crate::pool::{Lease, Pool};

/// The Postgres adapter's configuration: a writer endpoint and the budget of
/// one acquisition. Building it opens nothing.
#[derive(Debug, Clone)]
pub struct PostgresAdapter {
    writer: PostgresEndpoint,
    acquire_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct PostgresAdapterBuilder {
    writer: PostgresEndpoint,
    acquire_timeout: Duration,
}

impl PostgresAdapter {
    #[must_use]
    pub fn builder(writer: PostgresEndpoint) -> PostgresAdapterBuilder {
        PostgresAdapterBuilder {
            writer,
            acquire_timeout: Duration::from_secs(15),
        }
    }
}

impl PostgresAdapterBuilder {
    /// The one budget an acquisition spends on waiting, on the credential and
    /// on connecting, and that readiness spends when the adapter opens; 15
    /// seconds by default.
    #[must_use]
    pub fn acquire_timeout(self, acquire_timeout: Duration) -> Self {
        Self {
            acquire_timeout,
            ..self
        }
    }

    #[must_use]
    pub fn build(self) -> PostgresAdapter {
        PostgresAdapter {
            writer: self.writer,
            acquire_timeout: self.acquire_timeout,
        }
    }
}

/// The value readiness reads back through the first connection.
const PROBE: i64 = 1;

const MISMATCH: &str = "the readiness probe read a different value back";

/// Proves that a statement and its bind reach the server and that a cell
/// decodes, through the connection readiness acquired.
async fn probe(lease: &Lease) -> Result<(), PortError> {
    let statement = Statement::new(
        "select cast(? as bigint)",
        vec![Bind::Scalar(Value::Int64(PROBE))],
    );
    let rows = lease.execute_rows(&statement).await?;
    let read = (rows.len() == 1)
        .then(|| rows.row(0).value(0, NeutralType::Int64))
        .transpose()
        .map_err(PortError::Cell)?;
    (read == Some(Value::Int64(PROBE)))
        .then_some(())
        .ok_or(PortError::Cell(CellError::new(
            0,
            NeutralType::Int64,
            MISMATCH,
        )))
}

/// Where readiness stopped, what stopped it, and what releasing the probed
/// connection established, if one was acquired.
type Unready = (StartupPhase, PortError, Option<Release>);

/// Acquires a connection, probes it and releases it, all within the budget
/// of one acquisition; a probe that answers after the budget is spent proves
/// nothing.
async fn readiness(pool: &Arc<Pool>) -> Result<(), Unready> {
    let deadline = pool.deadline();
    let lease = pool
        .acquire(deadline)
        .await
        .map_err(|error| (StartupPhase::Acquire, PortError::Acquisition(error), None))?;
    let spent = PortError::Acquisition(AcquisitionError::new(AcquisitionReason::Timeout, None));
    let proved = timeout_at(deadline, probe(&lease))
        .await
        .ok()
        .filter(|_| Instant::now() < deadline)
        .unwrap_or(Err(spent));
    let release = Box::new(lease).release();
    proved.map_err(|cause| (StartupPhase::Probe, cause, Some(release)))
}

impl PostgresAdapter {
    fn pool(&self, prepared_statements: NonZeroUsize) -> Result<Pool, ConfigurationError> {
        (!self.acquire_timeout.is_zero())
            .then_some(())
            .ok_or(ConfigurationError::new("acquire_timeout must be positive"))?;
        Ok(Pool::new(
            self.writer.driver_config()?,
            self.writer.credentials().clone(),
            self.writer.pool().validated()?,
            self.acquire_timeout,
            prepared_statements,
        ))
    }

    /// A runtime published only once readiness held; a pool that never
    /// became ready is closed before the failure is reported.
    async fn open_runtime(
        &self,
        prepared_statements: NonZeroUsize,
    ) -> Result<Box<dyn DatabasePort>, PortError> {
        let pool = Arc::new(
            self.pool(prepared_statements)
                .map_err(PortError::Configuration)?,
        );
        match readiness(&pool).await {
            Ok(()) => {
                pool.start_upkeep();
                Ok(Box::new(PostgresRuntime(pool)))
            }
            Err((phase, cause, release)) => {
                pool.close();
                Err(PortError::Startup(StartupError::new(phase, cause, release)))
            }
        }
    }
}

impl DatabaseAdapter for PostgresAdapter {
    fn dialect(&self) -> &'static Dialect {
        &DIALECT
    }

    fn open(&self, prepared_statements: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>> {
        Box::pin(self.open_runtime(prepared_statements))
    }
}

/// An open runtime over the writer's pool. Dropping it closes the pool.
struct PostgresRuntime(Arc<Pool>);

impl DatabasePort for PostgresRuntime {
    fn dialect(&self) -> &'static Dialect {
        &DIALECT
    }

    fn acquire(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        Box::pin(async move {
            self.0
                .acquire(self.0.deadline())
                .await
                .map(|lease| Box::new(lease) as Box<dyn PortConnection>)
                .map_err(PortError::Acquisition)
        })
    }

    fn current_task(&self) -> Option<TaskId> {
        // tokio shows a task id's number only through its display.
        task::try_id()
            .and_then(|id| id.to_string().parse().ok())
            .map(TaskId::new)
    }

    fn wait(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.0.wait(duration))
    }

    fn close(&self) {
        self.0.close();
    }
}

impl Drop for PostgresRuntime {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[cfg(test)]
mod tests;
