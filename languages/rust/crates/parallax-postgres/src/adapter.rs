use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use parallax_core::{
    AcquisitionError, AcquisitionReason, AuthorizationError, Bind, CellError, ConfigurationError,
    ConnectionSource, DatabaseAdapter, DatabaseAuthorization, DatabasePort, DeclaredRoutes,
    Dialect, IsolationLevel, NeutralType, PortConnection, PortError, PortFuture, ResultSet, Route,
    RouteCapabilities, RouteFailure, StartupError, StartupPhase, Statement, TaskId, Value,
};
use tokio::task;
use tokio::time::{Instant, timeout_at};

use crate::DIALECT;
use crate::connection_source::PostgresConnectionSource;
use crate::endpoint::PostgresEndpoint;
use crate::pool::{Lease, Pool};
use crate::role::PostgresRole;

/// The Postgres adapter's configuration: a writer endpoint, a reader endpoint
/// where reads have one of their own, and the budget of one acquisition.
/// Building it opens nothing.
#[derive(Debug, Clone)]
pub struct PostgresAdapter {
    writer: PostgresEndpoint,
    reader: Option<PostgresEndpoint>,
    acquire_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct PostgresAdapterBuilder {
    writer: PostgresEndpoint,
    reader: Option<PostgresEndpoint>,
    acquire_timeout: Duration,
}

impl PostgresAdapter {
    #[must_use]
    pub fn builder(writer: PostgresEndpoint) -> PostgresAdapterBuilder {
        PostgresAdapterBuilder {
            writer,
            reader: None,
            acquire_timeout: Duration::from_secs(15),
        }
    }
}

impl PostgresAdapterBuilder {
    /// The endpoint reads run on unless their
    /// [`ReadPolicy`](parallax_core::ReadPolicy) says otherwise, with a pool
    /// and credentials of its own. It authenticates the writer's login, and
    /// the adapter does not open while it cannot be reached.
    #[must_use]
    pub fn reader(self, reader: PostgresEndpoint) -> Self {
        Self {
            reader: Some(reader),
            ..self
        }
    }

    /// The one budget an acquisition spends on waiting, on the credential, on
    /// connecting, on taking its principal's role and on beginning its
    /// transaction, and that readiness spends when the adapter opens; 15
    /// seconds by default. Under
    /// [`ReaderPreferred`](parallax_core::ReadPolicy::ReaderPreferred) the
    /// reader has its first half. It bounds the reset of that role too,
    /// measured afresh as the connection is released, which no result waits
    /// on.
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
            reader: self.reader,
            acquire_timeout: self.acquire_timeout,
        }
    }
}

/// The value readiness reads back through the first connection.
const PROBE: i64 = 1;

const MISMATCH: &str = "the readiness probe read a different value back";
const FOREIGN_LOGIN: &str = "the reader authenticates another login than the writer";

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

/// Acquires a connection of `pool`, probes it and releases it, all by
/// `deadline`, answering the login the probe read, which is `expected` where
/// that states one. A probe that answers after the deadline proves nothing.
async fn readiness(
    pool: &Arc<Pool>,
    deadline: Instant,
    expected: Option<&str>,
) -> Result<Arc<str>, (StartupPhase, RouteFailure)> {
    let lease = pool
        .acquire_first(deadline)
        .await
        .map_err(|failure| (StartupPhase::Acquire, failure))?;
    let spent = PortError::Acquisition(AcquisitionError::new(AcquisitionReason::Timeout, None));
    let proved = timeout_at(deadline, probe(&lease))
        .await
        .ok()
        .filter(|_| Instant::now() < deadline)
        .unwrap_or(Err(spent))
        .and_then(|login| match expected {
            Some(expected) if *expected != *login => Err(PortError::Cell(CellError::new(
                1,
                NeutralType::String,
                FOREIGN_LOGIN,
            ))),
            _ => Ok(login),
        });
    let release = Some(Box::new(lease).release().await);
    proved.map_err(|error| {
        let failure = RouteFailure {
            error,
            release,
            lost_unused: false,
        };
        (StartupPhase::Probe, failure)
    })
}

/// What a hot standby begins; it refuses Serializable.
const READER: RouteCapabilities = RouteCapabilities {
    read_only_isolation: &[
        IsolationLevel::ReadCommitted,
        IsolationLevel::RepeatableRead,
    ],
};

impl PostgresAdapter {
    /// The pool of each endpoint, and the pool of one that key reservations
    /// run on, which dials the writer's endpoint under the same login.
    fn pools(&self, prepared_statements: NonZeroUsize) -> Result<Pools, ConfigurationError> {
        (!self.acquire_timeout.is_zero())
            .then_some(())
            .ok_or(ConfigurationError::new("acquire_timeout must be positive"))?;
        let pool = |endpoint: &PostgresEndpoint, options| {
            Ok(Arc::new(Pool::new(
                endpoint.driver_config()?,
                endpoint.credentials().clone(),
                options,
                self.acquire_timeout,
                prepared_statements,
            )))
        };
        let writer = self.writer.pool().validated()?;
        Ok(Pools {
            writer: pool(&self.writer, writer)?,
            reservations: pool(&self.writer, writer.for_reservations())?,
            reader: self
                .reader
                .as_ref()
                .map(|reader| pool(reader, reader.pool().validated()?))
                .transpose()?,
        })
    }

    /// A runtime published only once readiness held on every route; the
    /// reservation pool opens no connection until a reservation needs one.
    /// Pools that never became ready are closed before the failure is
    /// reported.
    async fn open_runtime(
        &self,
        prepared_statements: NonZeroUsize,
    ) -> Result<Box<dyn DatabasePort>, PortError> {
        let pools = self
            .pools(prepared_statements)
            .map_err(PortError::Configuration)?;
        match pools.prove().await {
            Ok(login_identity) => {
                pools.each(Pool::start_upkeep);
                Ok(Box::new(PostgresRuntime {
                    pools: Arc::new(pools),
                    login_identity,
                }))
            }
            Err(unready) => {
                pools.each(|pool| pool.close());
                Err(PortError::Startup(unready))
            }
        }
    }
}

/// The pools one runtime holds: one for each route it declares, and the pool of
/// one its key reservations run on.
pub(crate) struct Pools {
    writer: Arc<Pool>,
    reservations: Arc<Pool>,
    reader: Option<Arc<Pool>>,
}

impl Pools {
    fn each(&self, act: impl Fn(&Arc<Pool>)) {
        [&self.writer, &self.reservations]
            .into_iter()
            .chain(&self.reader)
            .for_each(act);
    }

    /// The budget of one acquisition, which every pool shares.
    pub(crate) fn acquire_timeout(&self) -> Duration {
        self.writer.acquire_timeout()
    }

    /// The pool that serves `route`, which the runtime declares.
    pub(crate) fn serving(&self, route: Route) -> &Arc<Pool> {
        match route {
            Route::Writer => &self.writer,
            Route::Reader => self.reader.as_ref().unwrap_or_else(|| unreachable!()),
        }
    }

    /// Proves the writer and then the reader, within one budget, answering the
    /// login both authenticate.
    async fn prove(&self) -> Result<Arc<str>, StartupError> {
        let deadline = self.writer.deadline();
        let unready = |route| move |(phase, failure)| StartupError::new(route, phase, failure);
        let login = readiness(&self.writer, deadline, None)
            .await
            .map_err(unready(Route::Writer))?;
        if let Some(reader) = &self.reader {
            readiness(reader, deadline, Some(&login))
                .await
                .map_err(unready(Route::Reader))?;
        }
        Ok(login)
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
    pools: Arc<Pools>,
    /// The login the writer's readiness read back.
    login_identity: Arc<str>,
}

impl PostgresRuntime {
    fn source(&self, role: Option<&PostgresRole>) -> Arc<dyn ConnectionSource> {
        Arc::new(PostgresConnectionSource::new(Arc::clone(&self.pools), role))
    }
}

impl DatabasePort for PostgresRuntime {
    fn dialect(&self) -> &'static Dialect {
        &DIALECT
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        DeclaredRoutes {
            reader: self.pools.reader.as_ref().map(|_| READER),
        }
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
