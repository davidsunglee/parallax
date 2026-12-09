//! The private pool of one route: bounded checkout, one release path, and an
//! upkeep task that retires connections and keeps the minimum open.

use std::error::Error;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use parallax_core::{
    AcquisitionError, AcquisitionReason, CredentialError, Credentials, Invalidation,
    PortConnection, PortError, PortFuture, Release, ResultSet, Statement,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, MissedTickBehavior, timeout_at};
use tokio_postgres::types::ToSql;
use tokio_postgres::{Client, Config, NoTls};

use crate::codec::{Parameter, Rows, database_error, driver_sql};
use crate::endpoint::PoolOptions;

/// One physical connection and when it was established.
struct Physical {
    client: Client,
    established: Instant,
}

impl Physical {
    fn reusable(&self, max_lifetime: Duration) -> bool {
        !self.client.is_closed() && self.established.elapsed() < max_lifetime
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
    config: Config,
    credentials: Credentials,
    options: PoolOptions,
    acquire_timeout: Duration,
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
    ) -> Self {
        Self {
            config,
            credentials,
            options,
            acquire_timeout,
            permits: Arc::new(Semaphore::new(options.max_size)),
            waiting: AtomicUsize::new(0),
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn deadline(&self) -> Instant {
        Instant::now() + self.acquire_timeout
    }

    /// A lease on an idle connection or a new one, by `deadline`.
    pub(crate) async fn acquire(
        self: &Arc<Self>,
        deadline: Instant,
    ) -> Result<Lease, AcquisitionError> {
        let permit = self.permit(deadline).await?;
        let physical = match self.take_idle() {
            Some(physical) => physical,
            None => self.establish(deadline).await?,
        };
        let admitted = !self.state().closed;
        if admitted {
            Ok(Lease::new(Arc::clone(self), physical, permit))
        } else {
            self.dispose(physical);
            Err(closed())
        }
    }

    async fn permit(&self, deadline: Instant) -> Result<OwnedSemaphorePermit, AcquisitionError> {
        if let Ok(permit) = Arc::clone(&self.permits).try_acquire_owned() {
            return Ok(permit);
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
    /// disposing of the newer ones that cannot.
    fn take_idle(&self) -> Option<Physical> {
        let mut state = self.state();
        let max_lifetime = self.options.max_lifetime;
        let reusable = state
            .idle
            .iter()
            .rposition(|idle| idle.physical.reusable(max_lifetime));
        let discarded = state.idle.split_off(reusable.map_or(0, |index| index + 1));
        state.managed -= discarded.len();
        reusable.and(state.idle.pop()).map(|idle| idle.physical)
    }

    async fn establish(&self, deadline: Instant) -> Result<Physical, AcquisitionError> {
        let reservation = Reservation::count(self);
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
        let (client, connection) = config
            .connect(NoTls)
            .await
            .map_err(|error| DialFailure::refused(&error))?;
        tokio::spawn(connection);
        Ok(Physical {
            client,
            established: Instant::now(),
        })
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
                    cancel_abandoned(&physical.client);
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
        drop(physical);
        self.state().managed -= 1;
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

/// Asks the server to stop a statement nobody awaits any more, so that it
/// holds no locks past its session's disposal. Without a runtime to send it
/// on, the server ends the statement when it next notices the closed socket.
fn cancel_abandoned(client: &Client) {
    let token = client.cancel_token();
    let cancel = async move { token.cancel_query(NoTls).await };
    drop(tokio::runtime::Handle::try_current().map(|runtime| runtime.spawn(cancel)));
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

impl<'p> Reservation<'p> {
    fn count(pool: &'p Pool) -> Self {
        pool.state().managed += 1;
        Self { pool, kept: false }
    }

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
    _permit: OwnedSemaphorePermit,
}

impl Lease {
    fn new(pool: Arc<Pool>, physical: Physical, permit: OwnedSemaphorePermit) -> Self {
        Self {
            pool,
            physical: Some(physical),
            abandoned: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            _permit: permit,
        }
    }

    /// The leased connection, which only release takes away.
    fn client(&self) -> &Client {
        self.physical
            .as_ref()
            .map_or_else(|| unreachable!(), |held| &held.client)
    }

    /// Why the connection cannot be reused, if it cannot.
    fn invalidation(&self, physical: &Physical) -> Option<Invalidation> {
        if self.ended.load(Ordering::SeqCst) || physical.client.is_closed() {
            Some(Invalidation::Closed)
        } else {
            self.abandoned
                .load(Ordering::SeqCst)
                .then_some(Invalidation::Suspect)
        }
    }

    fn finish(&mut self) -> Option<Release> {
        self.physical.take().map(|physical| {
            let invalidation = self.invalidation(&physical);
            self.pool.release(physical, invalidation)
        })
    }
}

/// A statement in the driver's form, with its binds.
struct Submission<'s> {
    sql: String,
    parameters: Vec<Parameter<'s>>,
}

impl<'s> Submission<'s> {
    fn of(statement: &'s Statement) -> Self {
        Self {
            sql: driver_sql(statement.sql()),
            parameters: statement.binds().iter().map(Parameter::of).collect(),
        }
    }

    fn parameters(&self) -> Vec<&(dyn ToSql + Sync)> {
        self.parameters
            .iter()
            .map(|parameter| parameter as &(dyn ToSql + Sync))
            .collect()
    }
}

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

impl PortConnection for Lease {
    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        Box::pin(async move {
            let submission = Submission::of(statement);
            let running = Running::on(self);
            let outcome = self
                .client()
                .query(&submission.sql, &submission.parameters())
                .await;
            running
                .answered(outcome)
                .map(|rows| Box::new(Rows::from(rows)) as Box<dyn ResultSet>)
        })
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        Box::pin(async move {
            let submission = Submission::of(statement);
            let running = Running::on(self);
            let outcome = self
                .client()
                .execute(&submission.sql, &submission.parameters())
                .await;
            running.answered(outcome)
        })
    }

    fn release(mut self: Box<Self>) -> Release {
        self.finish().unwrap_or(Release::Returned)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests;
