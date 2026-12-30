//! The private pool of one route: bounded checkout, one release path, and an
//! upkeep task that retires connections and keeps the minimum open.

use std::error::Error;
use std::fmt;
use std::future::{Future, poll_fn};
use std::io;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::task::Poll;
use std::time::Duration;

use parallax_core::{
    AccessMode, CleanupCode, CleanupIssue, ConnectionAcquisitionError, ConnectionAcquisitionReason,
    ConnectionReleaseOutcome, ConnectionReleaseSettlement, CredentialResolutionError, Credentials,
    DatabaseError, EndedTransaction, EndingFuture, IsolationLevel, LruCache, NativeFailure,
    OrderedWriteTransport, PendingConnectionRelease, PoolMetrics, PortConnection, PortError,
    PortFuture, ResourceReportSink, ResultSet, RouteFailure, Statement, TransactionEnd,
    TransactionMode, TransactionOpening,
};
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, SemaphorePermit, TryAcquireError};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{Instant, MissedTickBehavior, sleep_until, timeout_at};
use tokio_postgres::Client;
use tokio_postgres::error::{DbError, Severity};

use crate::DIALECT;
use crate::codec::database_error;
use crate::endpoint::PoolOptions;
use crate::readiness::ReaderProof;
use crate::tls::{Socketed, Transport, refused_by_tls};

mod ordered_write_transport;
mod statements;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `future` answers by `deadline`. An answer already waiting when a late
/// poll finds it is no answer, though `timeout_at` alone would take it.
async fn answered_by<F: Future>(deadline: Instant, future: F) -> Option<F::Output> {
    let answered = timeout_at(deadline, future).await.ok();
    answered.filter(|_| Instant::now() < deadline)
}

/// The statements a connection keeps prepared on the server, by canonical
/// text. Evicting one drops it, which closes it on the server.
type PreparedStatements = LruCache<Arc<str>, tokio_postgres::Statement>;

/// One physical connection, the statements prepared on it, and when it was
/// established.
///
/// Dropping it closes the session once the driver has finished the work
/// already sent; [`Physical::dispose`] closes the socket at once.
struct Physical {
    client: Client,
    prepared: PreparedStatements,
    /// Polled by a spawned task, and dropped, which closes the socket and
    /// fails what the client still sends, when the session ends or the pool
    /// takes it away.
    socket: Arc<Mutex<Option<Socketed>>>,
    driver: AbortHandle,
    established: Instant,
}

impl Physical {
    fn new(client: Client, socketed: Socketed, prepared_statements: NonZeroUsize) -> Self {
        let socket = Arc::new(Mutex::new(Some(socketed)));
        let polled = Arc::clone(&socket);
        let driver = tokio::spawn(poll_fn(move |context| {
            let mut slot = lock(&polled);
            let progress = slot.as_mut().map_or(Poll::Ready(()), |socketed| {
                socketed.as_mut().poll(context).map(drop)
            });
            if progress.is_ready() {
                slot.take();
            }
            progress
        }));
        Self {
            client,
            prepared: LruCache::new(prepared_statements),
            socket,
            driver: driver.abort_handle(),
            established: Instant::now(),
        }
    }

    fn reusable(&self, max_lifetime: Duration) -> bool {
        !self.client.is_closed() && self.established.elapsed() < max_lifetime
    }

    /// Closes the socket before returning, whatever the driver still awaits.
    fn dispose(self) {
        drop(lock(&self.socket).take());
        self.driver.abort();
    }
}

/// A connection waiting in the pool, and since when.
struct Idle {
    physical: Physical,
    since: Instant,
}

/// What an attempt to establish a connection met.
#[derive(Clone)]
struct DialFailure {
    reason: ConnectionAcquisitionReason,
    cause: Arc<dyn Error + Send + Sync>,
}

impl From<DialFailure> for ConnectionAcquisitionError {
    fn from(failure: DialFailure) -> Self {
        Self::new(failure.reason, Some(failure.cause))
    }
}

impl DialFailure {
    fn credentials(error: CredentialResolutionError) -> Self {
        Self {
            reason: ConnectionAcquisitionReason::CredentialsRefused,
            cause: Arc::new(error),
        }
    }

    /// The driver's refusal, with the reason its SQLSTATE gives, or, where
    /// the server sent none, whether a server was reached. An address that
    /// accepts a connection and closes it unanswered has no server behind it,
    /// and one that TLS refused has.
    fn refused(error: &tokio_postgres::Error) -> Self {
        let sqlstate = error.as_db_error().map(|db| db.code().code());
        let unreached = error.is_closed()
            || (error.source().is_some_and(<dyn Error>::is::<io::Error>) && !refused_by_tls(error));
        Self {
            reason: refusal_reason(sqlstate, unreached),
            cause: Arc::new(DriverReport::of(error)),
        }
    }

    /// TLS's refusal of the server at one address.
    fn unverified(error: &io::Error) -> Self {
        Self {
            reason: ConnectionAcquisitionReason::PreparationFailed,
            cause: Arc::new(DriverReport::of(error)),
        }
    }
}

/// Why an attempt to connect was refused: by the server's state, by
/// authentication, or, failing either, by preparing the session.
pub(crate) fn refusal_reason(
    sqlstate: Option<&str>,
    unreached: bool,
) -> ConnectionAcquisitionReason {
    match sqlstate {
        Some(code) if code.starts_with("08") || code == "57P03" || code == "53300" => {
            ConnectionAcquisitionReason::Unavailable
        }
        Some(code) if code.starts_with("28") => ConnectionAcquisitionReason::AuthenticationRefused,
        None if unreached => ConnectionAcquisitionReason::Unavailable,
        Some(_) | None => ConnectionAcquisitionReason::PreparationFailed,
    }
}

/// The driver's account of a refusal, as text: the driver's error itself
/// never crosses the port.
#[derive(Debug)]
struct DriverReport(String);

impl DriverReport {
    /// The driver's error and each cause beneath it, as one line.
    fn of(error: &(dyn Error + 'static)) -> Self {
        let causes: Vec<String> = std::iter::successors(Some(error), |cause| (*cause).source())
            .map(ToString::to_string)
            .collect();
        Self(causes.join(": "))
    }
}

impl fmt::Display for DriverReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Error for DriverReport {}

#[derive(Default)]
struct State {
    /// Longest idle first.
    idle: Vec<Idle>,
    /// Every connection the pool holds, leased, idle or being established.
    managed: usize,
    /// The latest establishment failure, cleared by the next connection
    /// handed over.
    last_dial: Option<DialFailure>,
    closed: bool,
}

pub(crate) struct Pool {
    /// The runtime the pool opened on, which carries a cancellation however a
    /// connection is released.
    runtime: Handle,
    transport: Transport,
    credentials: Credentials,
    options: PoolOptions,
    acquire_timeout: Duration,
    prepared_statements: NonZeroUsize,
    sink: ResourceReportSink,
    /// One permit per connection a caller may hold or establish.
    permits: Arc<Semaphore>,
    waiting: AtomicUsize,
    /// The one place to try the pool in an outage while others move on.
    probing: Semaphore,
    state: Mutex<State>,
}

fn closed() -> ConnectionAcquisitionError {
    ConnectionAcquisitionError::new(ConnectionAcquisitionReason::Closed, None)
}

fn timed_out() -> ConnectionAcquisitionError {
    ConnectionAcquisitionError::new(ConnectionAcquisitionReason::Timeout, None)
}

/// The pause after the first refused connection while a pool is proved.
const FIRST_RETRY_PAUSE: Duration = Duration::from_millis(50);
/// The longest pause, which each doubling stops at.
const MAX_RETRY_PAUSE: Duration = Duration::from_secs(1);

/// Whether `error` refused a connection for its credential or its preparation,
/// which a later attempt may be granted.
fn refused(error: &PortError) -> bool {
    matches!(error, PortError::Acquisition(acquisition) if matches!(
        acquisition.reason(),
        ConnectionAcquisitionReason::CredentialsRefused
            | ConnectionAcquisitionReason::AuthenticationRefused
            | ConnectionAcquisitionReason::PreparationFailed
    ))
}

impl Pool {
    pub(crate) fn new(
        transport: Transport,
        credentials: Credentials,
        options: PoolOptions,
        acquire_timeout: Duration,
        prepared_statements: NonZeroUsize,
        sink: ResourceReportSink,
    ) -> Self {
        Self {
            runtime: Handle::current(),
            transport,
            credentials,
            options,
            acquire_timeout,
            prepared_statements,
            sink,
            permits: Arc::new(Semaphore::new(options.max_size)),
            waiting: AtomicUsize::new(0),
            probing: Semaphore::new(1),
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub(crate) fn sink(&self) -> &ResourceReportSink {
        &self.sink
    }

    /// The pool's bookkeeping as it stands, or none once it has closed.
    pub(crate) fn metrics(&self) -> Option<PoolMetrics> {
        let state = self.state();
        (!state.closed).then(|| PoolMetrics {
            min_size: self.options.min_size,
            max_size: self.options.max_size,
            managed: state.managed,
            idle: state.idle.len(),
            waiting: self.waiting.load(Ordering::SeqCst),
        })
    }

    pub(crate) fn acquire_timeout(&self) -> Duration {
        self.acquire_timeout
    }

    pub(crate) fn deadline(&self) -> Instant {
        Instant::now() + self.acquire_timeout
    }

    /// An idle connection or a new one, by `deadline`, whatever thread polls
    /// the acquisition.
    pub(crate) async fn acquire(
        self: &Arc<Self>,
        deadline: Instant,
    ) -> Result<PostgresConnection, RouteFailure> {
        self.on_runtime(async {
            let permit = self.permit(deadline).await?;
            let physical = match self.take_idle_or_reserve() {
                Ok(physical) => physical,
                Err(reservation) => self.establish(reservation, deadline).await?,
            };
            self.admit(physical, permit, deadline)
        })
        .await
    }

    /// The first connection of a pool nothing has yet proved, by `deadline`,
    /// which its every statement must also answer by. A pool that keeps a
    /// minimum open retries a refused connection until then, as its upkeep
    /// would, and reports the last refusal. One that connects only on demand
    /// reports the first.
    pub(crate) async fn acquire_first(
        self: &Arc<Self>,
        deadline: Instant,
    ) -> Result<PostgresConnection, RouteFailure> {
        let mut pause = FIRST_RETRY_PAUSE;
        loop {
            if Instant::now() >= deadline {
                return Err(self.expired().into());
            }
            match self.acquire_until(deadline).await {
                Err(failure) if self.options.min_size > 0 && refused(&failure.error) => {}
                acquired => return acquired,
            }
            sleep_until(deadline.min(Instant::now() + pause)).await;
            pause = (pause * 2).min(MAX_RETRY_PAUSE);
        }
    }

    /// A connection by `deadline` whose every statement must also answer by
    /// it.
    async fn acquire_until(
        self: &Arc<Self>,
        deadline: Instant,
    ) -> Result<PostgresConnection, RouteFailure> {
        let mut connection = self.acquire(deadline).await?;
        connection.deadline = Some(deadline);
        Ok(connection)
    }

    /// Whether a connection in hand may serve: not once the pool has closed,
    /// nor past `deadline`, whatever the pool's latest dial met. The clock is
    /// read under the state's lock, so that a close before the deadline is
    /// never reported as a timeout.
    fn admission(&self, deadline: Instant) -> Result<(), ConnectionAcquisitionError> {
        let state = self.state();
        if state.closed {
            Err(closed())
        } else if Instant::now() >= deadline {
            Err(timed_out())
        } else {
            Ok(())
        }
    }

    /// Leave to try a pool whose latest dial reached no server and that holds
    /// no idle connection to serve with regardless: a permit for one caller at
    /// a time, and that outage for every other. A pool in no such outage asks
    /// for no permit, and a closed one refuses every caller as closed.
    pub(crate) fn probe_outage(
        &self,
    ) -> Result<Option<SemaphorePermit<'_>>, ConnectionAcquisitionError> {
        self.outage()?
            .map(|outage| self.probing.try_acquire().map_err(|_| outage.into()))
            .transpose()
    }

    fn outage(&self) -> Result<Option<DialFailure>, ConnectionAcquisitionError> {
        let state = self.state();
        if state.closed {
            return Err(closed());
        }
        let max_lifetime = self.options.max_lifetime;
        Ok(state
            .last_dial
            .as_ref()
            .filter(|failure| failure.reason == ConnectionAcquisitionReason::Unavailable)
            .filter(|_| {
                !state
                    .idle
                    .iter()
                    .any(|idle| idle.physical.reusable(max_lifetime))
            })
            .cloned())
    }

    /// A connection set up by `deadline`, which bounds no statement after:
    /// having run the `proof` its reader still owes where there is one, then
    /// under the role `set_role` takes where it is given, then inside a
    /// transaction in `transaction`'s mode where one is asked for. A role or a
    /// transaction that took effect too late is disposed of with its
    /// connection.
    pub(crate) async fn acquire_set_up(
        self: &Arc<Self>,
        deadline: Instant,
        proof: Option<ReaderProof<'_>>,
        set_role: Option<&str>,
        transaction: Option<TransactionOpening<'_>>,
    ) -> Result<PostgresConnection, RouteFailure> {
        let mut connection = self.acquire_until(deadline).await?;
        let set_up = connection.set_up(deadline, proof, set_role, transaction);
        match set_up.await {
            Ok(()) => {
                connection.deadline = None;
                Ok(connection)
            }
            Err(failure) => Err(RouteFailure {
                release: Some(connection.release_at_once()),
                ..failure
            }),
        }
    }

    /// A connection whose every statement, the session setup included, answers
    /// by `deadline`: acquired by it, and with the time left before it,
    /// rounded up, as the session's statement timeout, so the server never
    /// cancels a statement before the deadline. A close during the setup
    /// refuses the connection.
    pub(crate) async fn acquire_bounded(
        self: &Arc<Self>,
        deadline: Instant,
    ) -> Result<PostgresConnection, PortError> {
        let connection = self
            .acquire_until(deadline)
            .await
            .map_err(|failure| failure.error)?;
        let left = deadline.saturating_duration_since(Instant::now());
        let milliseconds = left.as_micros().div_ceil(1000).max(1);
        connection
            .command(&format!("set statement_timeout = {milliseconds}"))
            .await?;
        self.admission(deadline).map_err(PortError::Acquisition)?;
        Ok(connection)
    }

    /// `future`, polled inside the pool's runtime, so that the timers,
    /// sockets and tasks it starts belong to that runtime and not to
    /// whatever polls it.
    async fn on_runtime<F: Future>(&self, future: F) -> F::Output {
        let mut future = pin!(future);
        poll_fn(|context| {
            let _entered = self.runtime.enter();
            future.as_mut().poll(context)
        })
        .await
    }

    /// Leases `physical` unless the pool has closed or `deadline` has passed
    /// meanwhile, handing it back otherwise.
    fn admit(
        self: &Arc<Self>,
        physical: Physical,
        permit: OwnedSemaphorePermit,
        deadline: Instant,
    ) -> Result<PostgresConnection, RouteFailure> {
        match self.admission(deadline) {
            Ok(()) => Ok(PostgresConnection::new(Checkout {
                pool: Arc::clone(self),
                physical: Some(physical),
                _permit: permit,
            })),
            Err(refusal) => {
                self.give_back(physical);
                Err(RouteFailure {
                    release: Some(ConnectionReleaseOutcome::returned()),
                    ..refusal.into()
                })
            }
        }
    }

    async fn permit(
        &self,
        deadline: Instant,
    ) -> Result<OwnedSemaphorePermit, ConnectionAcquisitionError> {
        match Arc::clone(&self.permits).try_acquire_owned() {
            Ok(permit) => return Ok(permit),
            Err(TryAcquireError::Closed) => return Err(closed()),
            Err(TryAcquireError::NoPermits) => {}
        }
        let _waiter = Waiter::enter(self)?;
        match timeout_at(deadline, Arc::clone(&self.permits).acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_)) => Err(closed()),
            Err(_) => Err(self.expired()),
        }
    }

    /// A spent budget reports a pool that closed meanwhile, then the latest
    /// establishment failure still on record, and a timeout when there is
    /// neither.
    fn expired(&self) -> ConnectionAcquisitionError {
        let state = self.state();
        if state.closed {
            return closed();
        }
        state
            .last_dial
            .clone()
            .map_or_else(timed_out, ConnectionAcquisitionError::from)
    }

    /// The most recently returned idle connection that can still be reused,
    /// closing the newer ones that cannot, or, when there is none, a
    /// reservation for a new one, counted under the same lock so that upkeep
    /// cannot count the same room. One that can be reused takes the latest
    /// dial failure off the record.
    fn take_idle_or_reserve(&self) -> Result<Physical, Reservation<'_>> {
        let mut state = self.state();
        let max_lifetime = self.options.max_lifetime;
        let reusable = state
            .idle
            .iter()
            .rposition(|idle| idle.physical.reusable(max_lifetime));
        let discarded = state.idle.split_off(reusable.map_or(0, |index| index + 1));
        state.managed -= discarded.len();
        if let Some(idle) = reusable.and(state.idle.pop()) {
            state.last_dial = None;
            Ok(idle.physical)
        } else {
            state.managed += 1;
            Err(Reservation {
                pool: self,
                kept: false,
            })
        }
    }

    async fn establish(
        &self,
        reservation: Reservation<'_>,
        deadline: Instant,
    ) -> Result<Physical, ConnectionAcquisitionError> {
        match timeout_at(deadline, self.dial()).await {
            Ok(Ok(physical)) => {
                reservation.keep();
                Ok(physical)
            }
            Ok(Err(failure)) => Err(failure.into()),
            Err(_) => Err(self.expired()),
        }
    }

    /// One attempt to establish a connection, asking for the credential
    /// first, and recording what it met.
    async fn dial(&self) -> Result<Physical, DialFailure> {
        let outcome = self.connect().await;
        self.state().last_dial = outcome.as_ref().err().cloned();
        outcome
    }

    /// A connection from the first address that serves. Where none does, an
    /// address that TLS refused outweighs a later one that is out of reach. It
    /// goes on record as it is met, for the later one may use up the budget.
    async fn connect(&self) -> Result<Physical, DialFailure> {
        let password = self
            .credentials
            .resolve()
            .await
            .map_err(DialFailure::credentials)?;
        let unverified = OnceLock::new();
        let on_refusal = |error: &io::Error| {
            let refusal = unverified.get_or_init(|| DialFailure::unverified(error));
            self.state().last_dial = Some(refusal.clone());
        };
        let connected = self.transport.connect(password.as_ref(), &on_refusal).await;
        let (client, socketed) = connected.map_err(|error| {
            let last = DialFailure::refused(&error);
            match unverified.get() {
                Some(refusal) if last.reason == ConnectionAcquisitionReason::Unavailable => {
                    refusal.clone()
                }
                _ => last,
            }
        })?;
        Ok(Physical::new(client, socketed, self.prepared_statements))
    }

    /// Keeps a reusable connection idle; one past its lifetime, or returned
    /// to a closed pool, is closed instead.
    fn give_back(&self, physical: Physical) {
        let mut state = self.state();
        if state.closed || !physical.reusable(self.options.max_lifetime) {
            state.managed -= 1;
        } else {
            state.idle.push(Idle {
                physical,
                since: Instant::now(),
            });
        }
    }

    fn dispose(&self, physical: Physical) {
        physical.dispose();
        self.state().managed -= 1;
    }

    /// Completes once `duration` has passed on the pool's runtime, whatever
    /// polls it. Dropping it stops the timer.
    pub(crate) fn wait(&self, duration: Duration) -> impl Future<Output = ()> + Send + 'static {
        let runtime = self.runtime.clone();
        async move {
            let mut timer =
                Stopping(runtime.spawn(async move { tokio::time::sleep(duration).await }));
            drop((&mut timer.0).await);
        }
    }

    /// Asks the server to stop a statement nobody awaits any more, so that it
    /// holds no locks while it runs on past its socket's closing.
    fn cancel_abandoned(&self, client: &Client) {
        self.runtime.spawn(self.transport.cancel(client));
    }

    pub(crate) fn close(&self) {
        let idle = {
            let mut state = self.state();
            state.closed = true;
            state.managed -= state.idle.len();
            std::mem::take(&mut state.idle)
        };
        self.permits.close();
        drop(idle);
    }

    /// Runs upkeep until the pool closes or is dropped.
    pub(crate) fn start_upkeep(self: &Arc<Self>) {
        let period = self.options.upkeep_period();
        let pool = Arc::downgrade(self);
        tokio::spawn(upkeep(pool, period));
    }

    /// Closes idle connections past their lifetime, and those idle past the
    /// idle timeout while the pool holds more than its minimum.
    fn prune(&self) {
        let mut state = self.state();
        let options = self.options;
        let (reusable, retired): (Vec<Idle>, Vec<Idle>) = std::mem::take(&mut state.idle)
            .into_iter()
            .partition(|idle| idle.physical.reusable(options.max_lifetime));
        state.managed -= retired.len();
        let surplus = state.managed.saturating_sub(options.min_size);
        let overstayed = reusable
            .iter()
            .take_while(|idle| idle.since.elapsed() >= options.idle_timeout)
            .count()
            .min(surplus);
        state.managed -= overstayed;
        state.idle = reusable.into_iter().skip(overstayed).collect();
    }

    /// Establishes idle connections until the pool holds its minimum, stopping
    /// at the first failure, which stays on record.
    async fn replenish(&self) {
        while let Some((_permit, reservation)) = self.below_minimum() {
            let Ok(physical) = self.dial().await else {
                break;
            };
            reservation.keep();
            self.give_back(physical);
        }
    }

    fn below_minimum(&self) -> Option<(OwnedSemaphorePermit, Reservation<'_>)> {
        let permit = Arc::clone(&self.permits).try_acquire_owned().ok()?;
        let mut state = self.state();
        (!state.closed && state.managed < self.options.min_size).then(|| {
            state.managed += 1;
            (
                permit,
                Reservation {
                    pool: self,
                    kept: false,
                },
            )
        })
    }
}

async fn upkeep(pool: Weak<Pool>, period: Duration) {
    let mut rounds = tokio::time::interval(period);
    rounds.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        rounds.tick().await;
        let Some(pool) = pool.upgrade().filter(|pool| !pool.state().closed) else {
            break;
        };
        pool.prune();
        pool.replenish().await;
    }
}

/// A caller counted in the waiting queue for as long as it waits.
struct Waiter<'p>(&'p AtomicUsize);

impl<'p> Waiter<'p> {
    fn enter(pool: &'p Pool) -> Result<Self, ConnectionAcquisitionError> {
        let waiter = Self(&pool.waiting);
        let waiting = pool.waiting.fetch_add(1, Ordering::SeqCst) + 1;
        match pool.options.max_waiting {
            Some(max_waiting) if waiting > max_waiting => Err(ConnectionAcquisitionError::new(
                ConnectionAcquisitionReason::QueueRejected,
                None,
            )),
            _ => Ok(waiter),
        }
    }
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A connection counted as managed while it is established, uncounted again
/// unless it is kept.
struct Reservation<'p> {
    pool: &'p Pool,
    kept: bool,
}

impl Reservation<'_> {
    fn keep(mut self) {
        self.kept = true;
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if !self.kept {
            self.pool.state().managed -= 1;
        }
    }
}

/// A connection taken from the pool, and the permit it is held under. One
/// dropped before it is handed back is disposed of.
struct Checkout {
    pool: Arc<Pool>,
    physical: Option<Physical>,
    _permit: OwnedSemaphorePermit,
}

impl Checkout {
    /// The connection, which only handing it back takes away.
    fn physical(&self) -> &Physical {
        self.physical.as_ref().unwrap_or_else(|| unreachable!())
    }

    /// Gives the connection back to the pool, or disposes of it first where
    /// `issue` says why it cannot be reused.
    fn hand_back(mut self, issue: Option<CleanupIssue>) -> ConnectionReleaseOutcome {
        let physical = self.physical.take().unwrap_or_else(|| unreachable!());
        match issue {
            None => {
                self.pool.give_back(physical);
                ConnectionReleaseOutcome::returned()
            }
            Some(issue) => {
                self.pool.dispose(physical);
                ConnectionReleaseOutcome::invalidated(issue)
            }
        }
    }

    /// Resets the session's role by `deadline` and hands the connection back,
    /// disposing of one whose role was not seen to reset. The reset holds no
    /// lock and waits on none, so one left unanswered is not cancelled.
    async fn reset_role(self, deadline: Instant) -> ConnectionReleaseOutcome {
        let reset = self.physical().client.batch_execute("reset role");
        let answered = answered_by(deadline, reset).await;
        let unrestored = || CleanupIssue::from(CleanupCode::AuthorizationRestoreFailed);
        self.hand_back(match answered {
            Some(Ok(())) => None,
            Some(Err(error)) => Some(unrestored().caused_by(Arc::new(database_error(&error)))),
            None => Some(unrestored()),
        })
    }

    /// Resets the role on the pool's runtime and settles `settlement` with
    /// what that and the handoff established, holding the connection's permit
    /// until the acquisition budget is spent at the latest.
    fn reset_in_background(self, settlement: ConnectionReleaseSettlement) {
        let runtime = self.pool.runtime.clone();
        let deadline = self.pool.deadline();
        runtime.spawn(async move {
            let outcome = self.reset_role(deadline).await;
            settlement.settle(outcome);
        });
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        if let Some(physical) = self.physical.take() {
            self.pool.dispose(physical);
        }
    }
}

/// The role a connection's session runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionRole {
    /// The one it connected with.
    Login,
    /// One nothing may reuse the session under: the server has not confirmed
    /// the principal's, or a proof has not confirmed the login.
    Unconfirmed,
    /// The principal's, which releasing the connection resets.
    Principal,
}

/// Execution access to a pooled connection until it is released or dropped,
/// which take the same path.
pub(crate) struct PostgresConnection {
    checkout: Option<Checkout>,
    role: SessionRole,
    /// Set when a statement was abandoned before the server answered, or left
    /// unconfirmed, which leaves the session in a state nothing may reuse.
    abandoned: AtomicBool,
    /// Set when the server reported that it ended the session.
    ended: AtomicBool,
    /// Set while a transaction begun through this checkout is open.
    in_transaction: AtomicBool,
    /// Set when the command to end that transaction failed, which leaves the
    /// session in a state nothing established.
    end_failed: bool,
    /// Where the release of a connection whose transaction is ending settles.
    ending: Option<ConnectionReleaseSettlement>,
    /// When every statement must have answered by, where they are bounded.
    deadline: Option<Instant>,
}

impl PostgresConnection {
    fn new(checkout: Checkout) -> Self {
        Self {
            checkout: Some(checkout),
            role: SessionRole::Login,
            abandoned: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            in_transaction: AtomicBool::new(false),
            end_failed: false,
            ending: None,
            deadline: None,
        }
    }

    /// The checkout this holds, which only release takes away.
    fn checkout(&self) -> &Checkout {
        self.checkout.as_ref().unwrap_or_else(|| unreachable!())
    }

    fn client(&self) -> &Client {
        &self.checkout().physical().client
    }

    /// Takes the checkout away, to release it.
    fn take_checkout(&mut self) -> Checkout {
        self.checkout.take().unwrap_or_else(|| unreachable!())
    }

    /// Why the connection cannot be reused, if it cannot, asking the server to
    /// stop a statement abandoned on a session that is still open. What
    /// execution left behind outranks a transaction still open.
    fn inspect(&self, checkout: &Checkout) -> Option<CleanupCode> {
        let client = &checkout.physical().client;
        if self.ended.load(Ordering::SeqCst) || client.is_closed() {
            return Some(CleanupCode::StateUnreadable);
        }
        let abandoned = self.abandoned.load(Ordering::SeqCst);
        if abandoned {
            checkout.pool.cancel_abandoned(client);
        }
        if abandoned || self.end_failed || self.role == SessionRole::Unconfirmed {
            Some(CleanupCode::Suspect)
        } else if self.in_transaction.load(Ordering::SeqCst) {
            Some(CleanupCode::NotIdle)
        } else {
            None
        }
    }

    /// The release path of a connection that was handed out: inspect, reset a
    /// principal's role on a session that can still be reused, then hand the
    /// connection back. Only the reset waits on the server, so only it is left
    /// to do once this returns.
    fn hand_back(&self, checkout: Checkout) -> HandBack {
        match self.inspect(&checkout) {
            None if self.role == SessionRole::Principal => HandBack::OwesReset(checkout),
            code => HandBack::Done(checkout.hand_back(code.map(CleanupIssue::from))),
        }
    }

    fn release_checkout(&self, checkout: Checkout) -> PendingConnectionRelease {
        let sink = checkout.pool.sink.clone();
        match self.hand_back(checkout) {
            HandBack::Done(outcome) => PendingConnectionRelease::settled(outcome, &sink),
            HandBack::OwesReset(checkout) => {
                let (settlement, release) = PendingConnectionRelease::running(&sink);
                checkout.reset_in_background(settlement);
                release
            }
        }
    }

    /// Releases the connection of a transaction that has ended, whose ending
    /// already holds the release `settlement` settles.
    fn settle_ending(&self, checkout: Checkout, settlement: ConnectionReleaseSettlement) {
        match self.hand_back(checkout) {
            HandBack::Done(outcome) => settlement.settle(outcome),
            HandBack::OwesReset(checkout) => checkout.reset_in_background(settlement),
        }
    }
}

/// How far a release got without waiting on the server.
#[expect(
    clippy::large_enum_variant,
    reason = "each is matched as soon as it is made, and none is kept"
)]
enum HandBack {
    Done(ConnectionReleaseOutcome),
    /// The session still runs under a principal's role.
    OwesReset(Checkout),
}

/// A task stopped when its handle is dropped.
struct Stopping(JoinHandle<()>);

impl Drop for Stopping {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A set-up command that failed with `error`, which is the `first` the
/// connection sent or a later one.
fn failed_command(error: PortError, first: bool) -> RouteFailure {
    let lost = matches!(
        &error,
        PortError::Acquisition(refused) if refused.reason() == ConnectionAcquisitionReason::Unavailable
    );
    RouteFailure {
        error,
        release: None,
        lost_unused: first && lost,
    }
}

/// A failure the server did not report: the port's own refusal, classified
/// like any message without a code.
fn unreported(message: &str) -> PortError {
    PortError::Database(DatabaseError::classify(
        &DIALECT,
        NativeFailure {
            code: None,
            message,
            constraint: None,
            schema: None,
            table: None,
        },
    ))
}

const ABANDONED_COMMIT: &str =
    "a statement of this transaction was abandoned, so it was not committed";

/// Whether a failure ended the session it was reported on, in whatever
/// language the server reports it.
fn ends_session(error: &tokio_postgres::Error) -> bool {
    error.is_closed()
        || error
            .as_db_error()
            .and_then(DbError::parsed_severity)
            .is_some_and(|severity| matches!(severity, Severity::Fatal | Severity::Panic))
}

/// Work in flight on a connection, which marks the connection abandoned if it
/// is dropped before the work completes.
struct InFlight<'c> {
    connection: &'c PostgresConnection,
    armed: bool,
}

impl InFlight<'_> {
    fn completed(mut self) {
        self.armed = false;
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.connection.abandoned.store(true, Ordering::SeqCst);
        }
    }
}

impl PostgresConnection {
    /// Runs `sql` in a simple query, outside the prepared statements.
    async fn command(&self, sql: &str) -> Result<(), PortError> {
        self.bounded(self.submit(sql)).await
    }

    async fn submit(&self, sql: &str) -> Result<(), PortError> {
        let outcome = self.in_flight(self.client().batch_execute(sql)).await;
        self.reported(outcome)
    }

    /// What `work` answers, or, where this is dropped first, a connection
    /// marked abandoned.
    async fn in_flight<T>(&self, work: impl Future<Output = T>) -> T {
        let running = InFlight {
            connection: self,
            armed: true,
        };
        let answered = work.await;
        running.completed();
        answered
    }

    /// The driver's `outcome`, as the port reports it.
    fn reported<T>(&self, outcome: Result<T, tokio_postgres::Error>) -> Result<T, PortError> {
        outcome.map_err(|error| self.failure(&error))
    }

    /// The driver's `error`, as the port reports it, recording one that ended
    /// the session.
    fn failure(&self, error: &tokio_postgres::Error) -> PortError {
        if ends_session(error) {
            self.ended.store(true, Ordering::SeqCst);
        }
        PortError::Database(database_error(error))
    }

    /// Runs the `proof` the reader owes, unless another connection settled it
    /// while this one was awaited, then puts the session under the role
    /// `set_role` takes, where it is given, then inside a transaction in
    /// `transaction`'s mode, where one is asked for, refusing one whose pool
    /// closed or whose `deadline` passed meanwhile. The failure states no
    /// release, since the connection still holds its checkout.
    async fn set_up(
        &mut self,
        deadline: Instant,
        proof: Option<ReaderProof<'_>>,
        set_role: Option<&str>,
        transaction: Option<TransactionOpening<'_>>,
    ) -> Result<(), RouteFailure> {
        let proof = proof.map(ReaderProof::owed).transpose()?.flatten();
        if let Some(proof) = proof {
            self.role = SessionRole::Unconfirmed;
            let proved = proof.run(self).await;
            proved.map_err(|error| failed_command(error, true))?;
            self.role = SessionRole::Login;
        }
        if let Some(set_role) = set_role {
            let taken = self.set_role(set_role).await;
            taken.map_err(|error| failed_command(error, proof.is_none()))?;
        }
        if let Some(opening) = transaction {
            let first = proof.is_none() && set_role.is_none();
            (opening.checked_out)();
            let opened = self.begin(opening.mode).await;
            opened.map_err(|error| failed_command(error, first))?;
        }
        Ok(self.checkout().pool.admission(deadline)?)
    }

    /// Releases a connection that served no work, completing before this
    /// returns. A session already under the principal's role is disposed of,
    /// because resetting it would wait on the server.
    pub(crate) fn release_at_once(mut self) -> ConnectionReleaseOutcome {
        let checkout = self.take_checkout();
        let code = self
            .inspect(&checkout)
            .or((self.role == SessionRole::Principal).then_some(CleanupCode::Suspect));
        checkout.hand_back(code.map(CleanupIssue::from))
    }

    /// Runs `set_role`, which puts the session under the principal's role
    /// until the connection is released. What the server answers names the
    /// role it refused, so the failure reports a reason alone.
    async fn set_role(&mut self, set_role: &str) -> Result<(), PortError> {
        self.role = SessionRole::Unconfirmed;
        match self.command(set_role).await {
            Ok(()) => {
                self.role = SessionRole::Principal;
                Ok(())
            }
            Err(PortError::Database(_)) => {
                let reason = if self.ended.load(Ordering::SeqCst) {
                    ConnectionAcquisitionReason::Unavailable
                } else {
                    ConnectionAcquisitionReason::AuthorizationFailed
                };
                Err(PortError::Acquisition(ConnectionAcquisitionError::new(
                    reason, None,
                )))
            }
            Err(spent) => Err(spent),
        }
    }

    /// Opens a transaction in `mode`. One the server opened is on record even
    /// where its answer came past the connection's deadline. A session lost
    /// instead leaves the acquisition without a connection.
    async fn begin(&self, mode: TransactionMode) -> Result<(), PortError> {
        let isolation = match mode.isolation {
            IsolationLevel::ReadCommitted => "read committed",
            IsolationLevel::RepeatableRead => "repeatable read",
            IsolationLevel::Serializable => "serializable",
        };
        let access = match mode.access {
            AccessMode::ReadOnly => "read only",
            AccessMode::ReadWrite => "read write",
        };
        let sql = format!("start transaction isolation level {isolation} {access}");
        self.bounded(async {
            self.submit(&sql).await?;
            self.in_transaction.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await
        .map_err(|error| self.unavailable_if_ended(error))
    }

    /// `error`, or, where the server's report ended the session, the
    /// acquisition's loss of its connection, caused by it.
    pub(crate) fn unavailable_if_ended(&self, error: PortError) -> PortError {
        match error {
            PortError::Database(lost) if self.ended.load(Ordering::SeqCst) => {
                let reason = ConnectionAcquisitionReason::Unavailable;
                PortError::Acquisition(ConnectionAcquisitionError::new(
                    reason,
                    Some(Arc::new(lost)),
                ))
            }
            other => other,
        }
    }

    /// What `execution` answers, which on a bounded connection must answer by
    /// its deadline: one that cannot is abandoned, and one answering past it
    /// fails as a spent budget too. The session's statement timeout cannot
    /// fire before the deadline, so a cancellation answered earlier is
    /// reported as the server's.
    async fn bounded<T>(
        &self,
        execution: impl Future<Output = Result<T, PortError>>,
    ) -> Result<T, PortError> {
        let Some(deadline) = self.deadline else {
            return execution.await;
        };
        let answered = answered_by(deadline, execution);
        let answered = self.checkout().pool.on_runtime(answered).await;
        answered.unwrap_or_else(|| Err(PortError::Acquisition(timed_out())))
    }

    /// Ends the open transaction as `end` asks. Dropping the connection as
    /// this returns starts its release.
    async fn end(mut self: Box<Self>, end: TransactionEnd) -> Result<(), PortError> {
        if self.abandoned.load(Ordering::SeqCst) || self.ended.load(Ordering::SeqCst) {
            return match end {
                TransactionEnd::Commit => Err(unreported(ABANDONED_COMMIT)),
                TransactionEnd::Rollback => Ok(()),
            };
        }
        let outcome = self
            .command(match end {
                TransactionEnd::Commit => "commit",
                TransactionEnd::Rollback => "rollback",
            })
            .await;
        self.end_failed = outcome.is_err();
        if outcome.is_ok() {
            self.in_transaction.store(false, Ordering::SeqCst);
        }
        outcome
    }
}

impl PortConnection for PostgresConnection {
    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        Box::pin(self.bounded(self.execute_statement(statement)))
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        Box::pin(self.bounded(self.execute_statement(statement)))
    }

    fn execute_rows_pipeline<'a>(
        &'a self,
        statements: &'a [Statement],
    ) -> PortFuture<'a, Vec<Box<dyn ResultSet>>> {
        Box::pin(self.bounded(self.execute_statements(statements)))
    }

    /// Held exactly where the connection was acquired inside a transaction,
    /// whose failure keeps every later statement from running. Outside one
    /// each statement commits by itself.
    fn ordered_write_transport(&self) -> Option<&dyn OrderedWriteTransport> {
        self.in_transaction
            .load(Ordering::SeqCst)
            .then_some(self as &dyn OrderedWriteTransport)
    }

    fn release(mut self: Box<Self>) -> PendingConnectionRelease {
        let checkout = self.take_checkout();
        self.release_checkout(checkout)
    }

    /// The release is made before the transaction ends, and the connection
    /// carries its settlement, so that one whose ending the runtime stopped
    /// still says what became of it.
    fn finish(mut self: Box<Self>, end: TransactionEnd) -> EndingFuture {
        let pool = Arc::clone(&self.checkout().pool);
        let (settlement, release) = PendingConnectionRelease::running(&pool.sink);
        self.ending = Some(settlement);
        let ending = pool.runtime.spawn(self.end(end));
        Box::pin(async move {
            let result = ending
                .await
                .unwrap_or_else(|stopped| Err(unreported(&stopped.to_string())));
            EndedTransaction { result, release }
        })
    }
}

impl Drop for PostgresConnection {
    fn drop(&mut self) {
        let Some(checkout) = self.checkout.take() else {
            return;
        };
        match self.ending.take() {
            Some(settlement) => self.settle_ending(checkout, settlement),
            None => drop(self.release_checkout(checkout)),
        }
    }
}

#[cfg(test)]
mod tests;
