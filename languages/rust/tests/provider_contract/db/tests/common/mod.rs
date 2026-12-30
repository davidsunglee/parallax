#![allow(
    dead_code,
    reason = "each test binary uses its own share of these helpers"
)]

use std::error::Error;
use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use parallax_core::NeutralType;
use parallax_core::{
    Bind, CleanupCode, CleanupOccasion, ConfigurationError, ConnectionAcquisitionReason,
    ConnectionReleaseDisposition, ConnectionReleaseOutcome, ConnectionSource, CredentialSource,
    DatabaseAdapter, DatabasePort, EndedTransaction, FallbackReason, Password,
    PendingConnectionRelease, PoolMetrics, PoolPurpose, PoolSample, PortConnection, PortError,
    PortFuture, ReadPolicy, ResourceReport, ResourceReportSink, ResultSet, Route, RouteReadiness,
    RouteSelection, RoutedConnection, RoutedConnectionFailure, Statement, TransactionEnd,
    TransactionMode, Value,
};
use parallax_fixture_db::{PINNED_POSTGRES, TcpRelay, TestDatabase, provisioner};
use parallax_postgres::{PostgresAdapter, PostgresAdapterBuilder, PostgresEndpoint, ReaderStartup};
use tokio::time::{Instant, sleep, timeout};

/// How a client's request for TLS begins, which a relay stalls at to leave the
/// dial unanswered.
pub const TLS_REQUESTED: &str = "\0\0\0\u{8}";

pub async fn database() -> TestDatabase {
    provisioner().provision(&PINNED_POSTGRES).await
}

pub async fn open(endpoint: PostgresEndpoint) -> Result<Box<dyn DatabasePort>, PortError> {
    open_within(endpoint, Duration::from_secs(10)).await
}

pub async fn open_within(
    endpoint: PostgresEndpoint,
    acquire_timeout: Duration,
) -> Result<Box<dyn DatabasePort>, PortError> {
    open_adapter(PostgresAdapter::builder(endpoint), acquire_timeout).await
}

/// A runtime that declares a reader at `reader` beside its writer, and opens
/// only once both are ready.
pub async fn open_routes(
    writer: PostgresEndpoint,
    reader: PostgresEndpoint,
) -> Result<Box<dyn DatabasePort>, PortError> {
    open_routes_within(writer, reader, Duration::from_secs(10)).await
}

pub async fn open_routes_within(
    writer: PostgresEndpoint,
    reader: PostgresEndpoint,
    acquire_timeout: Duration,
) -> Result<Box<dyn DatabasePort>, PortError> {
    let adapter = PostgresAdapter::builder(writer)
        .reader(reader)
        .reader_startup(ReaderStartup::Required);
    open_adapter(adapter, acquire_timeout).await
}

/// A runtime that opens without its reader where the reader is unavailable.
pub async fn open_deferring(
    writer: PostgresEndpoint,
    reader: PostgresEndpoint,
    acquire_timeout: Duration,
) -> Result<Box<dyn DatabasePort>, PortError> {
    let adapter = PostgresAdapter::builder(writer)
        .reader(reader)
        .reader_startup(ReaderStartup::Deferrable);
    open_adapter(adapter, acquire_timeout).await
}

pub async fn open_adapter(
    adapter: PostgresAdapterBuilder,
    acquire_timeout: Duration,
) -> Result<Box<dyn DatabasePort>, PortError> {
    open_reporting(adapter, acquire_timeout, ResourceReportSink::inert()).await
}

pub async fn open_reporting(
    adapter: PostgresAdapterBuilder,
    acquire_timeout: Duration,
    sink: ResourceReportSink,
) -> Result<Box<dyn DatabasePort>, PortError> {
    adapter
        .acquire_timeout(acquire_timeout)
        .build()
        .open(NonZeroUsize::new(16).unwrap(), sink)
        .await
}

/// What a runtime reported, in order.
#[derive(Clone, Default)]
pub struct Reports(Arc<Mutex<Vec<ResourceReport>>>);

impl Reports {
    pub fn sink(&self) -> ResourceReportSink {
        let reports = Arc::clone(&self.0);
        ResourceReportSink::new(move |report| reports.lock().unwrap().push(*report))
    }

    pub fn made(&self) -> Vec<ResourceReport> {
        self.0.lock().unwrap().clone()
    }

    /// Each readiness of a route, and nothing a release met.
    pub fn reached(&self) -> Vec<(Route, RouteReadiness)> {
        let readiness = |report| match report {
            ResourceReport::Readiness { route, readiness } => Some((route, readiness)),
            ResourceReport::Cleanup { .. } => None,
        };
        self.made().into_iter().filter_map(readiness).collect()
    }
}

pub const fn met(occasion: CleanupOccasion, code: CleanupCode) -> ResourceReport {
    ResourceReport::Cleanup { occasion, code }
}

/// That the runtime opened with its reader's proof pending.
pub const DEFERRED: ResourceReport = ResourceReport::Readiness {
    route: Route::Reader,
    readiness: RouteReadiness::Pending,
};

/// What `runtime`'s pool of `route` for `purpose` measures, and the readiness of
/// its route, or nothing where its source is detached.
pub fn sampled(
    runtime: &dyn DatabasePort,
    route: Route,
    purpose: PoolPurpose,
) -> Option<(PoolMetrics, RouteReadiness)> {
    let sources = runtime.pool_metrics_sources();
    let mut serving = sources
        .iter()
        .filter(|source| (source.route(), source.purpose()) == (route, purpose));
    let sample = serving.next().unwrap().sample();
    assert!(serving.next().is_none(), "each pool has one source");
    match sample {
        PoolSample::Available {
            measurements: metrics,
            readiness,
        } => Some((metrics, readiness)),
        PoolSample::Detached => None,
        PoolSample::Unavailable(error) => panic!("the pool can be read: {error}"),
    }
}

/// What a release established: its disposition, and the one condition it met,
/// where it met one.
pub type Established = (ConnectionReleaseDisposition, Option<CleanupCode>);

pub const RETURNED: Established = (ConnectionReleaseDisposition::Returned, None);

pub const fn invalidated(code: CleanupCode) -> Established {
    (ConnectionReleaseDisposition::Invalidated, Some(code))
}

pub fn established(outcome: &ConnectionReleaseOutcome) -> Established {
    let code = match outcome.issues() {
        [] => None,
        [issue] => Some(issue.code()),
        issues => panic!("a release of the pool meets one condition, not {issues:?}"),
    };
    (outcome.disposition(), code)
}

pub async fn released(release: PendingConnectionRelease) -> Established {
    established(&release.await)
}

/// What releasing `lease` established, its transaction ended as `end` asks.
pub async fn finished(lease: Box<dyn PortConnection>, end: TransactionEnd) -> Established {
    let EndedTransaction { result, release } = lease.finish(end).await;
    result.unwrap();
    released(release).await
}

/// Why `lease`'s transaction could not end as `end` asks, and what releasing
/// it established all the same.
pub async fn refused_end(
    lease: Box<dyn PortConnection>,
    end: TransactionEnd,
) -> (PortError, Established) {
    let EndedTransaction { result, release } = lease.finish(end).await;
    (result.unwrap_err(), released(release).await)
}

/// The policy that requests `route` and no other.
pub fn only(route: Route) -> ReadPolicy {
    match route {
        Route::Writer => ReadPolicy::WriterOnly,
        Route::Reader => ReadPolicy::ReaderOnly,
    }
}

/// A login lease on `route`.
pub async fn lease_on(
    runtime: &dyn DatabasePort,
    route: Route,
) -> Result<Box<dyn PortConnection>, RoutedConnectionFailure> {
    let routed = runtime.login_source().acquire(only(route), None).await?;
    assert_eq!(routed.selection.route, route);
    Ok(routed.connection)
}

/// What `lease`'s session names itself, and the role it runs as.
pub async fn session(lease: &dyn PortConnection) -> (String, String) {
    let identity = "select current_setting('application_name'), cast(current_user as text)";
    let rows = lease.execute_rows(&statement(identity, [])).await.unwrap();
    let text = |cell| match rows.row(0).value(cell, NeutralType::String) {
        Ok(Value::String(text)) => text,
        other => panic!("a session's name is text, not {other:?}"),
    };
    (text(0), text(1))
}

/// Where an acquisition failed, why, and what became of its connection.
pub fn ended(
    failed: &RoutedConnectionFailure,
) -> (
    Route,
    Option<ConnectionAcquisitionReason>,
    Option<Established>,
) {
    (
        failed.selection.route,
        acquisition_reason(&failed.failure.error),
        failed.failure.release.as_ref().map(established),
    )
}

/// A selection of the reader an acquisition did not leave.
pub const ON_THE_READER: RouteSelection = RouteSelection {
    route: Route::Reader,
    fallback: None,
};

pub fn moved_for(reason: FallbackReason) -> RouteSelection {
    RouteSelection {
        route: Route::Writer,
        fallback: Some(reason),
    }
}

pub type Acquired = Result<RoutedConnection, RoutedConnectionFailure>;

/// Where `acquired` was served, and the session and role it runs as.
pub async fn served(acquired: Acquired) -> (RouteSelection, (String, String)) {
    let RoutedConnection {
        connection,
        selection,
    } = acquired.unwrap();
    (selection, session(connection.as_ref()).await)
}

/// How a preferred acquisition ended that the reader failed for good.
pub fn ended_on_the_reader(acquired: Acquired) -> Option<ConnectionAcquisitionReason> {
    let failed = acquired.err().unwrap();
    assert_eq!(failed.selection, ON_THE_READER);
    acquisition_reason(&failed.failure.error)
}

/// Ends the reader's sessions at the command `relay` stalled at, and carries
/// that command on to where they were.
pub async fn lose_stalled_reader(database: &TestDatabase, relay: &TcpRelay) {
    relay.stalled().await;
    database.terminate_sessions_on(Route::Reader).await;
    eventually("the reader's sessions ending", || async {
        database.sessions_on(Route::Reader).await == 0
    })
    .await;
    relay.resume();
}

/// Leases from a source's writer, for a test that no route concerns.
pub trait WriterLeases {
    fn lease(
        &self,
        transaction: Option<TransactionMode>,
    ) -> PortFuture<'_, Box<dyn PortConnection>>;
}

impl WriterLeases for dyn ConnectionSource {
    fn lease(
        &self,
        transaction: Option<TransactionMode>,
    ) -> PortFuture<'_, Box<dyn PortConnection>> {
        Box::pin(async move {
            self.acquire(ReadPolicy::WriterOnly, transaction.map(Into::into))
                .await
                .map(|routed| routed.connection)
                .map_err(|refused| refused.failure.error)
        })
    }
}

pub fn statement(sql: &str, binds: impl IntoIterator<Item = Value>) -> Statement {
    Statement::new(sql, binds.into_iter().map(Bind::Scalar).collect())
}

/// The first column of each row `sql` answers, read as `neutral_type`.
pub async fn column(
    lease: &dyn PortConnection,
    sql: &str,
    binds: impl IntoIterator<Item = Value>,
    neutral_type: NeutralType,
) -> Result<Vec<Value>, PortError> {
    let rows = lease.execute_rows(&statement(sql, binds)).await?;
    cells(rows.as_ref(), neutral_type)
}

/// The first cell of each of `rows`, read as `neutral_type`.
pub fn cells(rows: &dyn ResultSet, neutral_type: NeutralType) -> Result<Vec<Value>, PortError> {
    (0..rows.len())
        .map(|row| {
            rows.row(row)
                .value(0, neutral_type)
                .map_err(PortError::Cell)
        })
        .collect()
}

pub async fn backend(lease: &dyn PortConnection) -> Value {
    column(lease, "select pg_backend_pid()", [], NeutralType::Int32)
        .await
        .unwrap()
        .remove(0)
}

/// Each line of a failure's own text and of every cause beneath it.
pub fn told(error: &(dyn Error + 'static)) -> String {
    std::iter::successors(Some(error), |error| (*error).source())
        .map(|error| format!("{error} {error:?}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn acquisition_reason(error: &PortError) -> Option<ConnectionAcquisitionReason> {
    match error {
        PortError::Acquisition(error) => Some(error.reason()),
        _ => None,
    }
}

/// How `waiting` was refused, which must be once it has spent `budget` and no
/// later. The caller stops the clock first, so that nothing but the wait spends
/// it.
pub async fn refused_after<T>(
    budget: Duration,
    waiting: impl Future<Output = Result<T, PortError>>,
) -> PortError {
    let asked = Instant::now();
    let refused = timeout(budget * 2, waiting).await.unwrap().err().unwrap();
    let waited = asked.elapsed();
    // A timer fires on the first millisecond at or past its deadline.
    let rounding = Duration::from_millis(2);
    assert!((budget..=budget + rounding).contains(&waited), "{waited:?}");
    refused
}

pub fn configuration(error: Option<&PortError>) -> Option<ConfigurationError> {
    match error {
        Some(PortError::Configuration(error)) => Some(*error),
        _ => None,
    }
}

/// Waits until `condition` holds, failing the test after ten seconds.
pub async fn eventually<F: Future<Output = bool>>(what: &str, mut condition: impl FnMut() -> F) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition().await {
        assert!(Instant::now() < deadline, "{what} never happened");
        sleep(Duration::from_millis(50)).await;
    }
}

/// A credential source that counts how often it is asked, and whose password
/// a test rotates or withholds.
#[derive(Clone)]
pub struct Counted {
    password: Arc<Mutex<Option<Password>>>,
    asked: Arc<AtomicUsize>,
}

#[derive(Debug)]
pub struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the vault refused")
    }
}

impl Error for Refused {}

impl Counted {
    pub fn new(password: Password) -> Self {
        Self {
            password: Arc::new(Mutex::new(Some(password))),
            asked: Arc::default(),
        }
    }

    pub fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    pub fn refuse(&self) {
        *self.password.lock().unwrap() = None;
    }

    pub fn offer(&self, password: Password) {
        *self.password.lock().unwrap() = Some(password);
    }
}

/// A credential source that takes `delay` to produce its password.
#[derive(Clone)]
pub struct Delayed {
    password: Password,
    delay: Duration,
}

impl Delayed {
    pub fn new(password: Password, delay: Duration) -> Self {
        Self { password, delay }
    }
}

impl CredentialSource for Delayed {
    fn password(
        &self,
    ) -> impl Future<Output = Result<Password, Box<dyn Error + Send + Sync>>> + Send {
        let (password, delay) = (self.password.clone(), self.delay);
        async move {
            sleep(delay).await;
            Ok(password)
        }
    }
}

impl CredentialSource for Counted {
    fn password(
        &self,
    ) -> impl Future<Output = Result<Password, Box<dyn Error + Send + Sync>>> + Send {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let offered = self.password.lock().unwrap().clone();
        let answer = offered.ok_or_else(|| Box::new(Refused).into());
        async move { answer }
    }
}
