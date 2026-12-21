use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use parallax_core::{
    AcquisitionError, AcquisitionReason, AuthorizationError, Bind, CellError, ConfigurationError,
    ConnectionSource, DatabaseAdapter, DatabaseAuthorization, DatabasePort, Dialect, NeutralType,
    PortConnection, PortError, PortFuture, ReleaseOutcome, ResultSet, StartupError, StartupPhase,
    Statement, TaskId, Value,
};
use tokio::task;
use tokio::time::{Instant, timeout_at};

use crate::DIALECT;
use crate::connection_source::PostgresConnectionSource;
use crate::endpoint::PostgresEndpoint;
use crate::pool::{Lease, Pool};
use crate::role::PostgresRole;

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
    /// The one budget an acquisition spends on waiting, on the credential, on
    /// connecting, on taking its principal's role and on beginning its
    /// transaction, and that readiness spends when the adapter opens; 15
    /// seconds by default. It bounds the reset of that role too, measured
    /// afresh as the connection is released, which no result waits on.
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

/// Proves that a statement and its bind reach the server and that its cells
/// decode, through the connection readiness acquired, and answers the login
/// the server authenticated it as.
async fn probe(lease: &Lease) -> Result<Arc<str>, PortError> {
    let statement = Statement::new(
        "select cast(? as bigint), cast(session_user as text)",
        vec![Bind::Scalar(Value::Int64(PROBE))],
    );
    let rows = lease.execute_rows(&statement).await?;
    probed_login(rows.as_ref())
}

/// The login `rows` answers beside the probe's own value.
fn probed_login(rows: &dyn ResultSet) -> Result<Arc<str>, PortError> {
    let read = (rows.len() == 1)
        .then(|| {
            let row = rows.row(0);
            Ok((
                row.value(0, NeutralType::Int64)?,
                row.value(1, NeutralType::String)?,
            ))
        })
        .transpose()
        .map_err(PortError::Cell)?;
    match read {
        Some((Value::Int64(PROBE), Value::String(login))) => Ok(login.into()),
        _ => Err(PortError::Cell(CellError::new(
            0,
            NeutralType::Int64,
            MISMATCH,
        ))),
    }
}

/// Where readiness stopped, what stopped it, and what releasing the probed
/// connection established, if one was acquired.
type Unready = (StartupPhase, PortError, Option<ReleaseOutcome>);

/// Acquires a connection, probes it and releases it, all within the budget
/// of one acquisition, answering the login the probe read; a probe that
/// answers after the budget is spent proves nothing.
async fn readiness(pool: &Arc<Pool>) -> Result<Arc<str>, Unready> {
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
    let release = Box::new(lease).release().await;
    proved.map_err(|cause| (StartupPhase::Probe, cause, Some(release)))
}

impl PostgresAdapter {
    /// The writer's pool, and the pool of one its key reservations run on,
    /// which dials the same endpoint under the same login.
    fn pools(&self, prepared_statements: NonZeroUsize) -> Result<Pools, ConfigurationError> {
        (!self.acquire_timeout.is_zero())
            .then_some(())
            .ok_or(ConfigurationError::new("acquire_timeout must be positive"))?;
        let config = self.writer.driver_config()?;
        let options = self.writer.pool().validated()?;
        let pool = |options| {
            Arc::new(Pool::new(
                config.clone(),
                self.writer.credentials().clone(),
                options,
                self.acquire_timeout,
                prepared_statements,
            ))
        };
        Ok(Pools {
            writer: pool(options),
            reservations: pool(options.for_reservations()),
        })
    }

    /// A runtime published only once readiness held on the writer's pool;
    /// the reservation pool opens no connection until a reservation needs
    /// one. Pools that never became ready are closed before the failure is
    /// reported.
    async fn open_runtime(
        &self,
        prepared_statements: NonZeroUsize,
    ) -> Result<Box<dyn DatabasePort>, PortError> {
        let pools = self
            .pools(prepared_statements)
            .map_err(PortError::Configuration)?;
        match readiness(&pools.writer).await {
            Ok(login_identity) => {
                pools.each(Pool::start_upkeep);
                Ok(Box::new(PostgresRuntime {
                    pools,
                    login_identity,
                }))
            }
            Err((phase, cause, release)) => {
                pools.each(|pool| pool.close());
                Err(PortError::Startup(StartupError::new(phase, cause, release)))
            }
        }
    }
}

/// The pools one runtime holds: the writer's, and the pool of one its key
/// reservations run on.
struct Pools {
    writer: Arc<Pool>,
    reservations: Arc<Pool>,
}

impl Pools {
    fn each(&self, act: impl Fn(&Arc<Pool>)) {
        act(&self.writer);
        act(&self.reservations);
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

/// An open runtime over its pools. Dropping it closes them.
struct PostgresRuntime {
    pools: Pools,
    /// The login the writer's readiness read back.
    login_identity: Arc<str>,
}

impl PostgresRuntime {
    fn source(&self, role: Option<&PostgresRole>) -> Arc<dyn ConnectionSource> {
        let writer = Arc::clone(&self.pools.writer);
        Arc::new(PostgresConnectionSource::new(writer, role))
    }
}

impl DatabasePort for PostgresRuntime {
    fn dialect(&self) -> &'static Dialect {
        &DIALECT
    }

    fn login_identity(&self) -> Arc<str> {
        Arc::clone(&self.login_identity)
    }

    fn login_source(&self) -> Arc<dyn ConnectionSource> {
        self.source(None)
    }

    fn principal_source(
        &self,
        authorization: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError> {
        authorization
            .downcast::<PostgresRole>()
            .map(|role| self.source(Some(&role)))
            .map_err(|_| {
                PortError::Authorization(AuthorizationError::new("Postgres takes a `PostgresRole`"))
            })
    }

    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        let reservations = &self.pools.reservations;
        Box::pin(async move {
            reservations
                .acquire_bounded(reservations.deadline())
                .await
                .map(|lease| Box::new(lease) as Box<dyn PortConnection>)
        })
    }

    fn current_task(&self) -> Option<TaskId> {
        // tokio shows a task id's number only through its display.
        task::try_id()
            .and_then(|id| id.to_string().parse().ok())
            .map(TaskId::new)
    }

    fn wait(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.pools.writer.wait(duration))
    }

    fn close(&self) {
        self.pools.each(|pool| pool.close());
    }
}

impl Drop for PostgresRuntime {
    fn drop(&mut self) {
        self.pools.each(|pool| pool.close());
    }
}

#[cfg(test)]
mod tests;
