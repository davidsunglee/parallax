use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use parallax_core::{
    AuthorizationError, CleanupOccasion, ConfigurationError, ConnectionAcquisitionReason,
    ConnectionSource, DatabaseAdapter, DatabaseAuthorization, DatabasePort, DatabaseStartupError,
    DatabaseStartupPhase, DeclaredRoutes, Dialect, IsolationLevel, PoolMetricsSource, PoolPurpose,
    PoolSample, PortConnection, PortError, PortFuture, ResourceReportSink, Route,
    RouteCapabilities, RouteFailure, RouteReadiness, TaskId,
};
use tokio::task;
use tokio::time::Instant;

use crate::DIALECT;
use crate::connection_source::PostgresConnectionSource;
use crate::endpoint::PostgresEndpoint;
use crate::pool::{Pool, PostgresConnection};
use crate::pool_metrics::PooledSource;
use crate::readiness::{ReaderProof, ReaderRoute, prove};
use crate::role::PostgresRole;

/// What opening the adapter does when its reader is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ReaderStartup {
    /// Fails, naming the reader.
    Required,
    /// Opens with the reader's proof pending, and each connection the reader
    /// gives runs it before serving until one holds. One that finds another
    /// login than the writer's refuses the reader for good. A
    /// [`ResourceReport::Readiness`](parallax_core::ResourceReport::Readiness)
    /// says that the proof is pending, and another how it ended. A reader that
    /// is reached as the adapter opens, and refuses the credential, lacks the
    /// database, authenticates another login or cannot be verified by its root
    /// certificates, still fails the open.
    #[default]
    Deferrable,
}

/// The Postgres adapter's configuration: a writer endpoint, a reader endpoint
/// where reads have one of their own, and the budget of one acquisition.
/// Building it opens nothing.
#[derive(Debug, Clone)]
pub struct PostgresAdapter {
    writer: PostgresEndpoint,
    reader: Option<PostgresEndpoint>,
    reader_startup: Option<ReaderStartup>,
    acquire_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct PostgresAdapterBuilder {
    writer: PostgresEndpoint,
    reader: Option<PostgresEndpoint>,
    reader_startup: Option<ReaderStartup>,
    acquire_timeout: Duration,
}

impl PostgresAdapter {
    #[must_use]
    pub fn builder(writer: PostgresEndpoint) -> PostgresAdapterBuilder {
        PostgresAdapterBuilder {
            writer,
            reader: None,
            reader_startup: None,
            acquire_timeout: Duration::from_secs(15),
        }
    }
}

impl PostgresAdapterBuilder {
    /// The endpoint reads run on unless their
    /// [`ReadPolicy`](parallax_core::ReadPolicy) says otherwise, with a pool
    /// and credentials of its own. It authenticates the writer's login. The
    /// adapter opens while it cannot be reached unless
    /// [`Self::reader_startup`] requires it.
    #[must_use]
    pub fn reader(self, reader: PostgresEndpoint) -> Self {
        Self {
            reader: Some(reader),
            ..self
        }
    }

    /// Whether the adapter opens while its reader is unavailable;
    /// [`ReaderStartup::Deferrable`] by default. Without a
    /// [reader](Self::reader), stating either refuses the adapter as it opens.
    #[must_use]
    pub fn reader_startup(self, reader_startup: ReaderStartup) -> Self {
        Self {
            reader_startup: Some(reader_startup),
            ..self
        }
    }

    /// The one budget an acquisition spends on waiting, on the credential, on
    /// connecting, on a deferred reader's proof, on taking its principal's role
    /// and on beginning its transaction, and that readiness spends when the adapter opens; 15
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
            reader_startup: self.reader_startup,
            acquire_timeout: self.acquire_timeout,
        }
    }
}

/// A connection a route is proved on as its runtime opens. What its release
/// meets is reported as the startup's, a proof that is dropped included, but
/// for a failed proof's, which the failure carries.
struct Proving<'p> {
    pool: &'p Arc<Pool>,
    lease: Option<PostgresConnection>,
}

impl Proving<'_> {
    async fn run(mut self, expected: Option<&str>) -> Result<Arc<str>, RouteFailure> {
        let lease = self.lease.as_ref().unwrap_or_else(|| unreachable!());
        let proved = prove(lease, expected).await;
        proved.map_err(|error| RouteFailure {
            error,
            release: self.lease.take().map(PostgresConnection::release_at_once),
            lost_unused: false,
        })
    }
}

impl Drop for Proving<'_> {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            let release = lease.release_at_once();
            let sink = self.pool.sink();
            sink.report_cleanup(CleanupOccasion::Startup, &release);
        }
    }
}

/// Acquires a connection of `pool`, proves it and releases it, all by
/// `deadline`, answering the login it proved, which is `expected` where that
/// states one. A proof that answers after the deadline proves nothing.
async fn readiness(
    pool: &Arc<Pool>,
    deadline: Instant,
    expected: Option<&str>,
) -> Result<Arc<str>, (DatabaseStartupPhase, RouteFailure)> {
    let lease = pool
        .acquire_first(deadline)
        .await
        .map_err(|failure| (DatabaseStartupPhase::Acquire, failure))?;
    let proving = Proving {
        pool,
        lease: Some(lease),
    };
    proving
        .run(expected)
        .await
        .map_err(|failure| (DatabaseStartupPhase::Probe, failure))
}

/// Whether a route failed its readiness only because no connection of it
/// served in time, with no refusal on record.
fn outage(error: &PortError) -> bool {
    matches!(error, PortError::Acquisition(acquisition) if matches!(
        acquisition.reason(),
        ConnectionAcquisitionReason::Unavailable | ConnectionAcquisitionReason::Timeout
    ))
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
    fn pools(
        &self,
        prepared_statements: NonZeroUsize,
        sink: &ResourceReportSink,
    ) -> Result<Pools, ConfigurationError> {
        (!self.acquire_timeout.is_zero())
            .then_some(())
            .ok_or(ConfigurationError::new("acquire_timeout must be positive"))?;
        (self.reader.is_some() || self.reader_startup.is_none())
            .then_some(())
            .ok_or(ConfigurationError::new(
                "reader_startup states how a reader starts, and the adapter has none",
            ))?;
        let pool = |endpoint: &PostgresEndpoint, options| {
            Ok(Arc::new(Pool::new(
                endpoint.transport()?,
                endpoint.credentials().clone(),
                options,
                self.acquire_timeout,
                prepared_statements,
                sink.clone(),
            )))
        };
        let writer = self.writer.pool().validated()?;
        Ok(Pools {
            writer: pool(&self.writer, writer)?,
            reservations: pool(&self.writer, writer.for_reservations())?,
            reader: self
                .reader
                .as_ref()
                .map(|reader| pool(reader, reader.pool().validated()?).map(ReaderRoute::pending))
                .transpose()?,
        })
    }

    /// A runtime published only once readiness held on every route but a
    /// reader whose proof was deferred; the reservation pool opens no
    /// connection until a reservation needs one. Pools that never became ready
    /// are closed before the failure is reported.
    async fn open_runtime(
        &self,
        prepared_statements: NonZeroUsize,
        sink: &ResourceReportSink,
    ) -> Result<Box<dyn DatabasePort>, PortError> {
        let pools = self
            .pools(prepared_statements, sink)
            .map_err(PortError::Configuration)?;
        match pools.prove(self.reader_startup.unwrap_or_default()).await {
            Ok(login_identity) => {
                pools.each(Pool::start_upkeep);
                let pools = Arc::new(pools);
                Ok(Box::new(PostgresPort {
                    metrics: Pools::metrics_sources(&pools),
                    pools,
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
    reader: Option<ReaderRoute>,
}

impl Pools {
    fn each(&self, act: impl Fn(&Arc<Pool>)) {
        [&self.writer, &self.reservations]
            .into_iter()
            .chain(self.reader.as_ref().map(ReaderRoute::pool))
            .for_each(act);
    }

    /// The source of each pool: each route's, then the reservations'.
    fn metrics_sources(pools: &Arc<Self>) -> Vec<Arc<dyn PoolMetricsSource>> {
        let application = |route| (route, PoolPurpose::Application);
        let reader = pools.reader.as_ref().map(|_| application(Route::Reader));
        [application(Route::Writer)]
            .into_iter()
            .chain(reader)
            .chain([(Route::Writer, PoolPurpose::Reservation)])
            .map(|(route, purpose)| {
                let pools = Arc::downgrade(pools);
                Arc::new(PooledSource {
                    pools,
                    route,
                    purpose,
                }) as Arc<dyn PoolMetricsSource>
            })
            .collect()
    }

    /// What the pool of `route` for `purpose`, which the runtime keeps, reads
    /// now. The writer's proof stands for its reservations, which dial the same
    /// endpoint under the same login.
    pub(crate) fn sample(&self, route: Route, purpose: PoolPurpose) -> PoolSample {
        let (pool, readiness) = match (route, purpose) {
            (Route::Writer, PoolPurpose::Application) => (&self.writer, RouteReadiness::Verified),
            (Route::Writer, PoolPurpose::Reservation) => {
                (&self.reservations, RouteReadiness::Verified)
            }
            (Route::Reader, _) => {
                let reader = self.declared_reader();
                (reader.pool(), reader.readiness())
            }
        };
        pool.metrics()
            .map_or(PoolSample::Detached, |metrics| PoolSample::Available {
                measurements: metrics,
                readiness,
            })
    }

    /// The reader of a runtime that declares one.
    fn declared_reader(&self) -> &ReaderRoute {
        self.reader.as_ref().unwrap_or_else(|| unreachable!())
    }

    /// The budget of one acquisition, which every pool shares.
    pub(crate) fn acquire_timeout(&self) -> Duration {
        self.writer.acquire_timeout()
    }

    /// Where every pool reports.
    pub(crate) fn sink(&self) -> &ResourceReportSink {
        self.writer.sink()
    }

    /// The pool that serves `route`, which the runtime declares, and, for the
    /// reader, the proof that it authenticates `login`.
    pub(crate) fn serving<'p>(
        &'p self,
        route: Route,
        login: &'p str,
    ) -> (&'p Arc<Pool>, Option<ReaderProof<'p>>) {
        match route {
            Route::Writer => (&self.writer, None),
            Route::Reader => {
                let reader = self.declared_reader();
                (reader.pool(), Some(reader.proof(login)))
            }
        }
    }

    /// Proves the writer and then the reader, within one budget, answering the
    /// login both authenticate. A reader in an outage keeps its proof pending
    /// where `reader_startup` defers it, and that is reported, after what its
    /// release met, since no failure is left to carry it.
    async fn prove(&self, reader_startup: ReaderStartup) -> Result<Arc<str>, DatabaseStartupError> {
        let deadline = self.writer.deadline();
        let unready =
            |route| move |(phase, failure)| DatabaseStartupError::new(route, phase, failure);
        let login = readiness(&self.writer, deadline, None)
            .await
            .map_err(unready(Route::Writer))?;
        if let Some(reader) = &self.reader {
            match readiness(reader.pool(), deadline, Some(&login)).await {
                Ok(_) => reader.verified(),
                Err((_, failure))
                    if reader_startup == ReaderStartup::Deferrable && outage(&failure.error) =>
                {
                    if let Some(release) = &failure.release {
                        self.sink()
                            .report_cleanup(CleanupOccasion::Startup, release);
                    }
                    reader.report_readiness();
                }
                Err(failure) => return Err(unready(Route::Reader)(failure)),
            }
        }
        Ok(login)
    }
}

impl DatabaseAdapter for PostgresAdapter {
    fn dialect(&self) -> &'static Dialect {
        &DIALECT
    }

    fn open(
        &self,
        prepared_statements: NonZeroUsize,
        sink: ResourceReportSink,
    ) -> PortFuture<'_, Box<dyn DatabasePort>> {
        Box::pin(async move { self.open_runtime(prepared_statements, &sink).await })
    }
}

/// An open port over its pools. Dropping it closes them.
struct PostgresPort {
    pools: Arc<Pools>,
    metrics: Vec<Arc<dyn PoolMetricsSource>>,
    /// The login the writer's readiness read back.
    login_identity: Arc<str>,
}

impl PostgresPort {
    fn source(&self, role: Option<&PostgresRole>) -> Arc<dyn ConnectionSource> {
        Arc::new(PostgresConnectionSource::new(
            Arc::clone(&self.pools),
            self.login_identity(),
            role,
        ))
    }
}

impl DatabasePort for PostgresPort {
    fn dialect(&self) -> &'static Dialect {
        &DIALECT
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        DeclaredRoutes {
            reader: self.pools.reader.as_ref().map(|_| READER),
        }
    }

    fn pool_metrics_sources(&self) -> Vec<Arc<dyn PoolMetricsSource>> {
        self.metrics.clone()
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

impl Drop for PostgresPort {
    fn drop(&mut self) {
        self.pools.each(|pool| pool.close());
    }
}

#[cfg(test)]
mod tests;
