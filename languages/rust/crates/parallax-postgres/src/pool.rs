//! The private pool of one route: bounded checkout, one release path, and an
//! upkeep task that retires connections and keeps the minimum open.

use std::error::Error;
use std::fmt;
use std::future::{Future, poll_fn};
use std::io;
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::Poll;
use std::time::Duration;

use parallax_core::{
    AccessMode, AcquisitionError, AcquisitionReason, CredentialError, Credentials, DatabaseError,
    Invalidation, IsolationLevel, LruCache, NativeFailure, PortConnection, PortError, PortFuture,
    Release, ResultSet, Statement, TransactionEnd, TxnMode,
};
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{Instant, MissedTickBehavior, timeout_at};
use tokio_postgres::tls::NoTlsStream;
use tokio_postgres::types::ToSql;
use tokio_postgres::{Client, Config, Connection, NoTls, Socket};

use crate::DIALECT;
use crate::codec::{Parameter, Rows, database_error, driver_sql};
use crate::endpoint::PoolOptions;

/// The driver's half of a connection, which owns the socket.
type Socketed = Connection<Socket, NoTlsStream>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
                Pin::new(socketed).poll(context).map(drop)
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
    reason: AcquisitionReason,
    cause: Arc<dyn Error + Send + Sync>,
}

impl From<DialFailure> for AcquisitionError {
    fn from(failure: DialFailure) -> Self {
        Self::new(failure.reason, Some(failure.cause))
    }
}

impl DialFailure {
    fn credentials(error: CredentialError) -> Self {
        Self {
            reason: AcquisitionReason::CredentialsRefused,
            cause: Arc::new(error),
        }
    }

    /// The driver's refusal, with the reason its SQLSTATE gives, or, where
    /// the server sent none, whether a socket was reached.
    fn refused(error: &tokio_postgres::Error) -> Self {
        let sqlstate = error.as_db_error().map(|db| db.code().code());
        let unreached = error.source().is_some_and(<dyn Error>::is::<io::Error>);
        Self {
            reason: refusal_reason(sqlstate, unreached),
            cause: Arc::new(DriverReport::of(error)),
        }
    }
}

/// Why an attempt to connect was refused: by the server's state, by
/// authentication, or, failing either, by preparing the session.
pub(crate) fn refusal_reason(sqlstate: Option<&str>, unreached: bool) -> AcquisitionReason {
    match sqlstate {
        Some(code) if code.starts_with("08") || code == "57P03" || code == "53300" => {
            AcquisitionReason::Unavailable
        }
        Some(code) if code.starts_with("28") => AcquisitionReason::AuthenticationRefused,
        None if unreached => AcquisitionReason::Unavailable,
        Some(_) | None => AcquisitionReason::PreparationFailed,
    }
}

/// The driver's account of a refusal, as text: the driver's error itself
/// never crosses the port.
#[derive(Debug)]
struct DriverReport(String);

impl DriverReport {
    /// The driver's error and each cause beneath it, as one line.
    fn of(error: &tokio_postgres::Error) -> Self {
        let causes: Vec<String> =
            std::iter::successors(Some(error as &dyn Error), |cause| (*cause).source())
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
    /// The latest establishment failure, cleared by the next success.
    last_dial: Option<DialFailure>,
    closed: bool,
}

pub(crate) struct Pool {
    /// The runtime the pool opened on, which carries a cancellation however
    /// a lease is released.
    runtime: Handle,
    config: Config,
    credentials: Credentials,
    options: PoolOptions,
    acquire_timeout: Duration,
    prepared_statements: NonZeroUsize,
    /// One permit per connection a caller may hold or establish.
    permits: Arc<Semaphore>,
    waiting: AtomicUsize,
    state: Mutex<State>,
}

fn closed() -> AcquisitionError {
    AcquisitionError::new(AcquisitionReason::Closed, None)
}

impl Pool {
    pub(crate) fn new(
        config: Config,
        credentials: Credentials,
        options: PoolOptions,
        acquire_timeout: Duration,
        prepared_statements: NonZeroUsize,
    ) -> Self {
        Self {
            runtime: Handle::current(),
            config,
            credentials,
            options,
            acquire_timeout,
            prepared_statements,
            permits: Arc::new(Semaphore::new(options.max_size)),
            waiting: AtomicUsize::new(0),
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub(crate) fn deadline(&self) -> Instant {
        Instant::now() + self.acquire_timeout
    }

    /// A lease on an idle connection or a new one, by `deadline`, whatever
    /// thread polls the acquisition.
    pub(crate) async fn acquire(
        self: &Arc<Self>,
        deadline: Instant,
    ) -> Result<Lease, AcquisitionError> {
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

    /// A lease by `deadline` whose every statement must also answer by it.
    async fn acquire_until(self: &Arc<Self>, deadline: Instant) -> Result<Lease, PortError> {
        let mut lease = self
            .acquire(deadline)
            .await
            .map_err(PortError::Acquisition)?;
        lease.deadline = Some(deadline);
        Ok(lease)
    }

    /// `lease`, whose setup ran after its admission, unless the pool closed
    /// meanwhile, which releases it.
    fn admit_set_up(&self, lease: Lease) -> Result<Lease, PortError> {
        if self.state().closed {
            Err(PortError::Acquisition(closed()))
        } else {
            Ok(lease)
        }
    }

    /// A lease with a transaction in `mode` open on it by `deadline`, which
    /// bounds no statement after. A transaction that opened too late, or on
    /// a pool closed meanwhile, is disposed of with its connection.
    pub(crate) async fn acquire_in_transaction(
        self: &Arc<Self>,
        deadline: Instant,
        mode: TxnMode,
    ) -> Result<Lease, PortError> {
        let mut lease = self.acquire_until(deadline).await?;
        lease.begin(mode).await?;
        lease.deadline = None;
        self.admit_set_up(lease)
    }

    /// A lease whose every statement, the session setup included, answers by
    /// `deadline`: acquired by it, and with the time left before it, rounded
    /// up, as the session's statement timeout, so the server never cancels a
    /// statement before the deadline. A close during the setup refuses the
    /// lease.
    pub(crate) async fn acquire_bounded(
        self: &Arc<Self>,
        deadline: Instant,
    ) -> Result<Lease, PortError> {
        let lease = self.acquire_until(deadline).await?;
        let left = deadline.saturating_duration_since(Instant::now());
        let milliseconds = left.as_micros().div_ceil(1000).max(1);
        lease
            .command(&format!("set statement_timeout = {milliseconds}"))
            .await?;
        self.admit_set_up(lease)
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
    ) -> Result<Lease, AcquisitionError> {
        let refusal = if self.state().closed {
            Some(closed())
        } else {
            (Instant::now() >= deadline).then(|| self.expired())
        };
        match refusal {
            None => Ok(Lease::new(Arc::clone(self), physical, permit)),
            Some(refusal) => {
                self.give_back(physical);
                Err(refusal)
            }
        }
    }

    async fn permit(&self, deadline: Instant) -> Result<OwnedSemaphorePermit, AcquisitionError> {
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

    /// A spent budget reports the latest establishment failure still on
    /// record, and a timeout when there is none.
    fn expired(&self) -> AcquisitionError {
        self.state().last_dial.clone().map_or_else(
            || AcquisitionError::new(AcquisitionReason::Timeout, None),
            AcquisitionError::from,
        )
    }

    /// The most recently returned idle connection that can still be reused,
    /// closing the newer ones that cannot, or, when there is none, a
    /// reservation for a new one, counted under the same lock so that upkeep
    /// cannot count the same room.
    fn take_idle_or_reserve(&self) -> Result<Physical, Reservation<'_>> {
        let mut state = self.state();
        let max_lifetime = self.options.max_lifetime;
        let reusable = state
            .idle
            .iter()
            .rposition(|idle| idle.physical.reusable(max_lifetime));
        let discarded = state.idle.split_off(reusable.map_or(0, |index| index + 1));
        state.managed -= discarded.len();
        reusable
            .and(state.idle.pop())
            .map(|idle| idle.physical)
            .ok_or_else(|| {
                state.managed += 1;
                Reservation {
                    pool: self,
                    kept: false,
                }
            })
    }

    async fn establish(
        &self,
        reservation: Reservation<'_>,
        deadline: Instant,
    ) -> Result<Physical, AcquisitionError> {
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

    async fn connect(&self) -> Result<Physical, DialFailure> {
        let password = self
            .credentials
            .resolve()
            .await
            .map_err(DialFailure::credentials)?;
        let config = password.map_or_else(
            || self.config.clone(),
            |password| {
                let mut config = self.config.clone();
                config.password(password.expose());
                config
            },
        );
        let (client, socketed) = config
            .connect(NoTls)
            .await
            .map_err(|error| DialFailure::refused(&error))?;
        Ok(Physical::new(client, socketed, self.prepared_statements))
    }

    /// The one release path: inspect, then dispose of the connection unless
    /// it can be reused, then hand it back.
    fn release(&self, physical: Physical, invalidation: Option<Invalidation>) -> Release {
        match invalidation {
            None => {
                self.give_back(physical);
                Release::Returned
            }
            Some(invalidation) => {
                if invalidation == Invalidation::Suspect {
                    self.cancel_abandoned(&physical.client);
                }
                self.dispose(physical);
                Release::Invalidated(invalidation)
            }
        }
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
        let token = client.cancel_token();
        self.runtime
            .spawn(async move { token.cancel_query(NoTls).await });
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
    fn enter(pool: &'p Pool) -> Result<Self, AcquisitionError> {
        let waiter = Self(&pool.waiting);
        let waiting = pool.waiting.fetch_add(1, Ordering::SeqCst) + 1;
        match pool.options.max_waiting {
            Some(max_waiting) if waiting > max_waiting => Err(AcquisitionError::new(
                AcquisitionReason::QueueRejected,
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

/// One lease: execution access to a connection until it is released or
/// dropped, which take the same path.
pub(crate) struct Lease {
    pool: Arc<Pool>,
    physical: Option<Physical>,
    /// Set when a statement was abandoned before the server answered, which
    /// leaves the session in a state nothing may reuse.
    abandoned: AtomicBool,
    /// Set when the server reported that it ended the session.
    ended: AtomicBool,
    /// Set while a transaction this lease began is open.
    in_transaction: AtomicBool,
    /// When every statement of a bounded lease must have answered by.
    deadline: Option<Instant>,
    _permit: OwnedSemaphorePermit,
}

impl Lease {
    fn new(pool: Arc<Pool>, physical: Physical, permit: OwnedSemaphorePermit) -> Self {
        Self {
            pool,
            physical: Some(physical),
            abandoned: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            in_transaction: AtomicBool::new(false),
            deadline: None,
            _permit: permit,
        }
    }

    /// The leased connection, which only release takes away.
    fn physical(&self) -> &Physical {
        self.physical.as_ref().unwrap_or_else(|| unreachable!())
    }

    fn client(&self) -> &Client {
        &self.physical().client
    }

    /// The server-side statement for `sql`, prepared on the first use of its
    /// text on this connection.
    async fn prepared(
        &self,
        sql: &Arc<str>,
    ) -> Result<Arc<tokio_postgres::Statement>, tokio_postgres::Error> {
        let prepared = &self.physical().prepared;
        if let Some(statement) = prepared.get(sql) {
            return Ok(statement);
        }
        let statement = self.client().prepare(&driver_sql(sql)).await?;
        Ok(prepared.insert(Arc::clone(sql), statement))
    }

    /// Why the connection cannot be reused, if it cannot.
    fn invalidation(&self, physical: &Physical) -> Option<Invalidation> {
        if self.ended.load(Ordering::SeqCst) || physical.client.is_closed() {
            Some(Invalidation::Closed)
        } else {
            (self.abandoned.load(Ordering::SeqCst) || self.in_transaction.load(Ordering::SeqCst))
                .then_some(Invalidation::Suspect)
        }
    }

    /// Hands the connection back through the pool's one release path.
    fn hand_back(&mut self) -> Option<Release> {
        self.physical.take().map(|physical| {
            let invalidation = self.invalidation(&physical);
            self.pool.release(physical, invalidation)
        })
    }
}

/// A statement's binds in the driver's form.
struct Parameters<'s>(Vec<Parameter<'s>>);

impl<'s> Parameters<'s> {
    fn of(statement: &'s Statement) -> Self {
        Self(statement.binds().iter().map(Parameter::of).collect())
    }

    fn as_driver(&self) -> Vec<&(dyn ToSql + Sync)> {
        self.0
            .iter()
            .map(|parameter| parameter as &(dyn ToSql + Sync))
            .collect()
    }
}

/// A task stopped when its handle is dropped.
struct Stopping(JoinHandle<()>);

impl Drop for Stopping {
    fn drop(&mut self) {
        self.0.abort();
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

/// Whether a failure ended the session it was reported on.
fn ends_session(error: &tokio_postgres::Error) -> bool {
    error.is_closed()
        || error
            .as_db_error()
            .is_some_and(|db| matches!(db.severity(), "FATAL" | "PANIC"))
}

/// A statement in flight on a lease, which marks the lease abandoned if it
/// is dropped before the server answers.
struct Running<'l>(&'l Lease, bool);

impl<'l> Running<'l> {
    fn on(lease: &'l Lease) -> Self {
        Self(lease, false)
    }

    /// The server's answer, as the port reports it.
    fn answered<T>(mut self, outcome: Result<T, tokio_postgres::Error>) -> Result<T, PortError> {
        self.1 = true;
        outcome.map_err(|error| {
            if ends_session(&error) {
                self.0.ended.store(true, Ordering::SeqCst);
            }
            PortError::Database(database_error(&error))
        })
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if !self.1 {
            self.0.abandoned.store(true, Ordering::SeqCst);
        }
    }
}

impl Lease {
    /// Runs `sql` in a simple query, outside the prepared statements.
    async fn command(&self, sql: &str) -> Result<(), PortError> {
        self.bounded(self.submit(sql)).await
    }

    async fn submit(&self, sql: &str) -> Result<(), PortError> {
        let running = Running::on(self);
        let outcome = self.client().batch_execute(sql).await;
        running.answered(outcome)
    }

    /// Opens a transaction in `mode`. One the server opened is on record even
    /// where its answer came past the lease's deadline.
    async fn begin(&self, mode: TxnMode) -> Result<(), PortError> {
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
    }

    /// What `execution` answers, which on a bounded lease must answer by
    /// its deadline: one that cannot is abandoned, and one answering past
    /// it fails as a spent budget too. The session's statement timeout
    /// cannot fire before the deadline, so a cancellation answered earlier
    /// is reported as the server's.
    async fn bounded<T>(
        &self,
        execution: impl Future<Output = Result<T, PortError>>,
    ) -> Result<T, PortError> {
        let Some(deadline) = self.deadline else {
            return execution.await;
        };
        let timed = async { timeout_at(deadline, execution).await };
        let answered = self.pool.on_runtime(timed).await.ok();
        answered
            .filter(|_| Instant::now() < deadline)
            .unwrap_or_else(|| {
                Err(PortError::Acquisition(AcquisitionError::new(
                    AcquisitionReason::Timeout,
                    None,
                )))
            })
    }

    /// Ends the open transaction as `end` asks and releases the connection.
    async fn end(mut self: Box<Self>, end: TransactionEnd) -> Result<Release, PortError> {
        if self.abandoned.load(Ordering::SeqCst) || self.ended.load(Ordering::SeqCst) {
            let release = self.hand_back().unwrap_or(Release::Returned);
            return match end {
                TransactionEnd::Commit => Err(unreported(ABANDONED_COMMIT)),
                TransactionEnd::Rollback => Ok(release),
            };
        }
        let outcome = self
            .command(match end {
                TransactionEnd::Commit => "commit",
                TransactionEnd::Rollback => "rollback",
            })
            .await;
        if outcome.is_ok() {
            self.in_transaction.store(false, Ordering::SeqCst);
        }
        let release = self.hand_back().unwrap_or(Release::Returned);
        outcome.map(|()| release)
    }
}

impl PortConnection for Lease {
    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        Box::pin(self.bounded(async move {
            let parameters = Parameters::of(statement);
            let running = Running::on(self);
            let outcome = match self.prepared(statement.sql()).await {
                Ok(prepared) => {
                    self.client()
                        .query(&*prepared, &parameters.as_driver())
                        .await
                }
                Err(error) => Err(error),
            };
            running
                .answered(outcome)
                .map(|rows| Box::new(Rows::from(rows)) as Box<dyn ResultSet>)
        }))
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        Box::pin(self.bounded(async move {
            let parameters = Parameters::of(statement);
            let running = Running::on(self);
            let outcome = match self.prepared(statement.sql()).await {
                Ok(prepared) => {
                    self.client()
                        .execute(&*prepared, &parameters.as_driver())
                        .await
                }
                Err(error) => Err(error),
            };
            running.answered(outcome)
        }))
    }

    fn release(mut self: Box<Self>) -> Release {
        self.hand_back().unwrap_or(Release::Returned)
    }

    fn finish(self: Box<Self>, end: TransactionEnd) -> PortFuture<'static, Release> {
        let runtime = self.pool.runtime.clone();
        let ending = runtime.spawn(self.end(end));
        Box::pin(async move {
            ending
                .await
                .unwrap_or_else(|stopped| Err(unreported(&stopped.to_string())))
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.hand_back();
    }
}

#[cfg(test)]
mod tests;
